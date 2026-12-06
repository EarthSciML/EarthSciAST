//! One reader for every document a load reaches by reference (esm-spec §4.7
//! reference formats): a mounted leaf, a template library, a coupling library,
//! and the read-only scan that collects what a mount tree declares.
//!
//! Every reference goes through the same sequence: expand `${VAR}`, look the
//! ref up in the bundled standard library, refuse a remote URL, resolve a path
//! against the referencing document's directory, read, parse. Each caller keeps
//! its own diagnostic wording by mapping [`RefError`].
//!
//! The parse step is [`decode_document`], the esm-spec §1.2.1 read of a
//! document's text by its file extension (Markdown, Typst or JSON). Every other
//! place that reads a document from a path (the root of a load from a path, the
//! problem front door, the inline-test re-read of a source file) uses it too.
//!
//! # File identity
//!
//! A file's identity — the key of every cycle check and of the parse cache —
//! is its `canonicalize()`d path (symlinks resolved), or a bundled file's
//! `esm:std/<name>`. Two spellings of one file, through `..` or a symlink, are
//! therefore one file, so a cycle through a symlink is still a cycle.
//!
//! # Parse cache
//!
//! Within a [`ParseCacheScope`] (one per top-level load), each file is read and
//! parsed once per format. Read-only callers share the parsed document.
//! A caller that opens the document for processing takes an owned copy so its
//! transformations cannot affect other references. Outside a scope every read
//! goes to the file.
//!
//! # In-memory sources
//!
//! Within a [`SourcesScope`] the reader reads from a [`Sources`] map instead of
//! the filesystem: a host with no filesystem (the browser build, `src/wasm.rs`)
//! fetches the files itself and hands them over by path. A ref then resolves
//! lexically (no symlinks to follow), a path or URL the map does not hold is
//! [`RefError::Missing`] and is remembered, so the host can ask which files to
//! fetch next ([`Sources::missing`]), and `${VAR}` expands from the map's
//! variables before the process environment.

use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

/// A located reference: where it is, and what it is called.
pub(crate) struct Located {
    /// The file's identity (see the module docs).
    pub(crate) identity: PathBuf,
    /// The directory the file's own relative refs resolve against.
    pub(crate) dir: PathBuf,
    /// The text, when it is not read from the filesystem: a standard-library
    /// file's bundled text, or an in-memory source's ([`SourcesScope`]).
    text: Option<Text>,
    /// The format the file is read in: the extension of the path as the ref
    /// spells it (esm-spec §1.2.1), never of the target a symlink resolves
    /// to, which `identity` is.
    format: Option<crate::DocumentFormat>,
}

/// A located file's text held in memory: borrowed from the bundle, or shared
/// with the [`Sources`] map (never copied, since a located file is often only
/// probed for its identity).
enum Text {
    Bundled(&'static str),
    Shared(std::rc::Rc<str>),
}

impl std::ops::Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        match self {
            Text::Bundled(t) => t,
            Text::Shared(t) => t,
        }
    }
}

/// Why a reference could not be read.
pub(crate) enum RefError {
    /// A standard-library ref that names no bundled file.
    Bundled(String),
    /// An `http(s)://` ref; this crate does not fetch.
    Remote,
    /// The path does not resolve to an existing file. `path` is the lexically
    /// normalized join, for messages.
    Missing { path: PathBuf, err: std::io::Error },
    /// The file exists but could not be read.
    Read { path: PathBuf, err: std::io::Error },
    /// The file does not decode in the format its extension names
    /// ([`decode_document`]).
    Parse { path: PathBuf, err: DecodeError },
}

/// Why a document's text did not decode ([`decode_document`]).
#[derive(Debug)]
pub(crate) enum DecodeError {
    /// JSON text that does not parse.
    Json(serde_json::Error),
    /// A Markdown or Typst source document its reader refused: code
    /// `parse_error`, or `removed_op` for a removed operator.
    Source(crate::diagnostic::DiagnosticError),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Json(e) => write!(f, "{e}"),
            DecodeError::Source(e) => write!(f, "{e}"),
        }
    }
}

impl From<DecodeError> for crate::EsmError {
    /// The root's refusal: unparseable JSON as [`crate::EsmError::JsonParse`],
    /// a malformed source document as [`crate::EsmError::SourceParse`]
    /// (`parse_error`), and a removed operator as the same schema-stage
    /// `removed_op` refusal a JSON document carrying one gets.
    fn from(e: DecodeError) -> Self {
        match e {
            DecodeError::Json(e) => crate::EsmError::JsonParse(e),
            DecodeError::Source(d) if d.code == crate::diagnostic::codes::REMOVED_OP => {
                crate::EsmError::schema(d)
            }
            DecodeError::Source(d) => crate::EsmError::SourceParse {
                code: d.code,
                message: d.to_string(),
            },
        }
    }
}

/// The source format a document read from `location` is in (esm-spec §1.2.1):
/// a path, or a URL's path (its host, query and fragment ignored), ending in
/// `.md` is a Markdown source document, one ending in `.typ` a Typst source
/// document, and every other name JSON (`None`). The match is exact and
/// case-sensitive.
pub(crate) fn source_format(location: &Path) -> Option<crate::DocumentFormat> {
    let location = location.to_string_lossy();
    let name: &str = if is_remote(&location) {
        url_path(&location)
    } else {
        &location
    };
    if name.ends_with(".md") {
        Some(crate::DocumentFormat::Markdown)
    } else if name.ends_with(".typ") {
        Some(crate::DocumentFormat::Typst)
    } else {
        None
    }
}

/// The path of an `http(s)` URL: what follows the authority, up to the query
/// or fragment (empty when the URL has none, as in `https://host.md`).
fn url_path(url: &str) -> &str {
    let after_scheme = url.split_once("://").map_or("", |(_, rest)| rest);
    let end = after_scheme.find(['?', '#']).unwrap_or(after_scheme.len());
    let before_query = &after_scheme[..end];
    before_query
        .find('/')
        .map_or("", |start| &before_query[start..])
}

/// Decode a document's `text` in the format its `location` names
/// ([`source_format`]); the format is never guessed from the text.
pub(crate) fn decode_document(text: &str, location: &Path) -> Result<Value, DecodeError> {
    decode_as(text, source_format(location))
}

/// Decode `text` as `format` (`None` is JSON).
fn decode_as(text: &str, format: Option<crate::DocumentFormat>) -> Result<Value, DecodeError> {
    match format {
        Some(format) => crate::parse_document(text, format).map_err(DecodeError::Source),
        None => serde_json::from_str(text).map_err(DecodeError::Json),
    }
}

/// The §4.7 spelling step on a ref as authored: `${VAR}` expansion (a
/// standard-library ref is taken as written).
pub(crate) fn expand(ref_str: &str) -> String {
    crate::stdlib::expand_ref(ref_str).into_owned()
}

/// Locate an EXPANDED ref against `base`, the referencing document's
/// directory.
pub(crate) fn locate(expanded: &str, base: &Path) -> Result<Located, RefError> {
    match crate::stdlib::resolve(expanded, base) {
        Some(Ok((identity, text))) => {
            let identity = PathBuf::from(identity);
            Ok(Located {
                dir: parent_dir(&identity, base),
                format: source_format(&identity),
                identity,
                text: Some(Text::Bundled(text)),
            })
        }
        Some(Err(why)) => Err(RefError::Bundled(why)),
        None => {
            if let Some(found) =
                SOURCES.with(|s| s.borrow().as_ref().map(|s| s.locate(expanded, base)))
            {
                return found;
            }
            if is_remote(expanded) {
                return Err(RefError::Remote);
            }
            let joined = base.join(expanded);
            let identity = joined.canonicalize().map_err(|err| RefError::Missing {
                path: lexical_normalize(&joined),
                err,
            })?;
            Ok(Located {
                dir: parent_dir(&identity, base),
                format: source_format(&joined),
                identity,
                text: None,
            })
        }
    }
}

/// The identity `expanded` would locate to, for a cycle check made before the
/// read: the located identity, or the lexically normalized join when the ref
/// does not locate (the read then reports why).
pub(crate) fn identity_key(expanded: &str, base: &Path) -> PathBuf {
    match locate(expanded, base) {
        Ok(located) => located.identity,
        Err(_) => lexical_normalize(&base.join(expanded)),
    }
}

/// Read and parse a located file, through the parse cache when one is open.
/// The cache key is the identity and the format together: two refs that
/// spell one file with different extensions read it differently.
pub(crate) fn read(located: &Located) -> Result<Rc<Value>, RefError> {
    let key = (located.identity.clone(), located.format);
    if let Some(hit) = PARSE_CACHE.with(|c| c.borrow().as_ref().and_then(|m| m.get(&key).cloned()))
    {
        return Ok(hit);
    }
    let parsed = Rc::new(match &located.text {
        Some(text) => parse(text, located)?,
        None => {
            let text =
                std::fs::read_to_string(&located.identity).map_err(|err| RefError::Read {
                    path: located.identity.clone(),
                    err,
                })?;
            parse(&text, located)?
        }
    });
    PARSE_CACHE.with(|c| {
        if let Some(m) = c.borrow_mut().as_mut() {
            m.insert(key, Rc::clone(&parsed));
        }
    });
    Ok(parsed)
}

/// Why a referenced document could not be opened.
pub(crate) enum OpenError {
    /// It could not be read ([`read`]).
    Ref(RefError),
    /// The wire-boundary op checks refused it (`parse::prepare_document_ops`).
    Wire(crate::EsmError),
    /// A version gate for its kind refused it.
    Gate(crate::diagnostic::DiagnosticError),
}

impl OpenError {
    /// The refusal a ref site surfaces with its own code rather than under the
    /// site's unresolved code, exactly as the same document would be refused
    /// at the root: every refusal of the wire-boundary checks (a removed
    /// operator, the `faq` version gate, an object spelling both a field and
    /// its esm-2.4.0 name), and a removed operator a source document's reader
    /// refused (§1.2.1). The message names the file.
    pub(crate) fn kept_refusal(
        &self,
        located: &Located,
    ) -> Option<crate::diagnostic::DiagnosticError> {
        let (code, message) = match self {
            OpenError::Ref(RefError::Parse {
                err: DecodeError::Source(d),
                ..
            }) if d.code == crate::diagnostic::codes::REMOVED_OP => (d.code, &d.message),
            OpenError::Wire(crate::EsmError::SchemaDiagnostic { code, message, .. }) => {
                (*code, message)
            }
            _ => return None,
        };
        Some(crate::diagnostic::DiagnosticError {
            code,
            message: format!("{}: {message}", located.identity.display()),
        })
    }
}

/// The passes every document a load reaches by reference runs first, in
/// order, whatever its kind: read and parse ([`read`]), the wire-boundary op
/// checks (`parse::prepare_document_ops`: removed ops, the `faq` gate, the
/// deprecated-op rewrite), and the version gates its kind gets
/// ([`crate::version_gates::check_file_gates`]). Each kind's own passes follow
/// at its caller:
///
/// * a mounted leaf ([`crate::version_gates::DocKind::MountedLeaf`],
///   `ref_loading::resolve_mount_edge`): the library-target refusals, the edge
///   close, its nested mounts, the edge injection, its §9.7 machinery,
///   lowering and expansion, enum lowering, the nested merge, the edge's
///   index-set rename, its data sources;
/// * a template library (`template_imports::resolve_import_entry`): the
///   library-purity checks, schema validation, its own imports, the edge
///   bindings and `only` filter;
/// * a coupling library (`coupling_imports`): its §10.11 validation and
///   expansion.
///
/// The root document runs the same three first passes in `parse::load_value`,
/// with its version gates in three groups among its other passes.
pub(crate) fn open(
    located: &Located,
    kind: crate::version_gates::DocKind,
) -> Result<Value, OpenError> {
    let mut doc = Rc::unwrap_or_clone(read(located).map_err(OpenError::Ref)?);
    let authored = crate::parse::prepare_document_ops_scanned(&mut doc).map_err(OpenError::Wire)?;
    crate::version_gates::check_file_gates(&doc, kind, None, &authored).map_err(OpenError::Gate)?;
    Ok(doc)
}

fn parse(text: &str, located: &Located) -> Result<Value, RefError> {
    decode_as(text, located.format).map_err(|err| RefError::Parse {
        path: located.identity.clone(),
        err,
    })
}

/// Is `expanded` an `http(s)://` URL?
pub(crate) fn is_remote(expanded: &str) -> bool {
    expanded.starts_with("http://") || expanded.starts_with("https://")
}

fn parent_dir(identity: &Path, fallback: &Path) -> PathBuf {
    identity
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| fallback.to_path_buf())
}

/// A parse-cache key: a file's identity and the format it is read in.
type CacheKey = (PathBuf, Option<crate::DocumentFormat>);

thread_local! {
    static PARSE_CACHE: RefCell<Option<HashMap<CacheKey, Rc<Value>>>> = const { RefCell::new(None) };
}

/// Opens the per-load parse cache for the current thread while alive. Nested
/// scopes share the outermost one's cache; the outermost drop closes it.
pub(crate) struct ParseCacheScope {
    outermost: bool,
}

impl ParseCacheScope {
    pub(crate) fn on() -> Self {
        let outermost = PARSE_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            if c.is_none() {
                *c = Some(HashMap::new());
                true
            } else {
                false
            }
        });
        ParseCacheScope { outermost }
    }
}

impl Drop for ParseCacheScope {
    fn drop(&mut self) {
        if self.outermost {
            PARSE_CACHE.with(|c| *c.borrow_mut() = None);
        }
    }
}

/// Collapse `.` and `..` components without touching the filesystem.
///
/// `PathBuf::pop` succeeds on a trailing `..`, so a naive `if !out.pop()`
/// wrongly collapses consecutive parent segments (`../../x` → `x`). Only a real
/// (normal) tail is popped; if `out` is empty or already ends in `..`, the `..`
/// escapes the base and survives.
pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Documents held in memory, read in place of the filesystem within a
/// [`SourcesScope`] (see the module docs).
///
/// A path is a key as the host spells it, put in one form ([`Sources::key`]):
/// an `http(s)://` URL with its path's `.` and `..` segments collapsed, or an
/// absolute `/`-rooted path likewise collapsed (a relative path is taken as
/// rooted at `/`). A relative ref resolves against its document's directory in
/// that same form, so `"${ROOT}/grids/a.esm"` with `ROOT = "/esd"` and
/// `"../grids/a.esm"` read from `/esd/problems/p.esm` are both `/esd/grids/a.esm`.
#[derive(Debug, Default, Clone)]
pub struct Sources {
    files: HashMap<String, std::rc::Rc<str>>,
    vars: HashMap<String, String>,
    missing: RefCell<std::collections::BTreeSet<String>>,
}

impl Sources {
    /// No files and no variables.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add (or replace) the document at `path`.
    pub fn insert_file(&mut self, path: &str, text: impl Into<std::rc::Rc<str>>) {
        self.files.insert(Self::key(path), text.into());
    }

    /// Set the variable `name` a `${name}` token in a ref expands to. It is
    /// consulted before the process environment.
    pub fn insert_var(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.vars.insert(name.into(), value.into());
    }

    /// Whether the document at `path` is held.
    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(&Self::key(path))
    }

    /// The text of the document at `path`, if held.
    pub fn get(&self, path: &str) -> Option<&str> {
        self.files.get(&Self::key(path)).map(|t| &**t)
    }

    /// The paths a read inside a [`SourcesScope`] over these sources asked for
    /// and did not find, sorted, in key form.
    pub fn missing(&self) -> Vec<String> {
        self.missing.borrow().iter().cloned().collect()
    }

    /// The key form of `path` (see the type docs).
    pub fn key(path: &str) -> String {
        if is_remote(path) {
            let (scheme, rest) = path.split_once("://").expect("remote");
            let (authority, tail) = rest.split_once('/').unwrap_or((rest, ""));
            format!("{scheme}://{authority}{}", collapse(tail))
        } else {
            collapse(path)
        }
    }

    /// The key a ref (already `${VAR}`-expanded) read from a document whose
    /// directory is `base` names.
    pub fn join(base: &Path, expanded: &str) -> String {
        if is_remote(expanded) || expanded.starts_with('/') {
            return Self::key(expanded);
        }
        let base = base.to_string_lossy();
        Self::key(&format!("{}/{expanded}", base.trim_end_matches('/')))
    }

    /// Whether `self` and `other` hold the same files and variables (what a
    /// load through either reads; the `missing` record is not compared).
    pub(crate) fn same_contents(&self, other: &Sources) -> bool {
        self.files == other.files && self.vars == other.vars
    }

    pub(crate) fn var(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    fn locate(&self, expanded: &str, base: &Path) -> Result<Located, RefError> {
        let key = Self::join(base, expanded);
        let identity = PathBuf::from(&key);
        match self.files.get(&key) {
            Some(text) => Ok(Located {
                dir: parent_dir(&identity, base),
                format: source_format(&identity),
                identity,
                text: Some(Text::Shared(text.clone())),
            }),
            None => {
                // A ref whose `${VAR}` is unset names no file a host could
                // fetch; it fails here as unresolved, but is not reported as
                // missing (the host would fetch it, fail, and ask again).
                if !key.contains("${") {
                    self.missing.borrow_mut().insert(key);
                }
                Err(RefError::Missing {
                    path: identity,
                    err: std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "not among the in-memory sources",
                    ),
                })
            }
        }
    }
}

/// `path`'s `/`-separated segments with `.` dropped and `..` popping its
/// parent, rooted at `/` (a `..` above the root is dropped, as a URL resolver
/// does).
fn collapse(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    format!("/{}", out.join("/"))
}

thread_local! {
    static SOURCES: RefCell<Option<std::rc::Rc<Sources>>> = const { RefCell::new(None) };
}

/// Reads through `sources` instead of the filesystem on the current thread
/// while alive. Scopes do not nest: a new one replaces the outer one until it
/// drops.
pub(crate) struct SourcesScope {
    previous: Option<std::rc::Rc<Sources>>,
}

impl SourcesScope {
    /// Read through `sources` until the guard drops.
    pub(crate) fn on(sources: std::rc::Rc<Sources>) -> Self {
        let previous = SOURCES.with(|s| s.borrow_mut().replace(sources));
        SourcesScope { previous }
    }
}

impl Drop for SourcesScope {
    fn drop(&mut self) {
        let previous = self.previous.take();
        SOURCES.with(|s| *s.borrow_mut() = previous);
    }
}

/// The value of `${name}` from the in-memory sources, when a [`SourcesScope`]
/// is open and they set it.
pub(crate) fn source_var(name: &str) -> Option<String> {
    SOURCES.with(|s| {
        s.borrow()
            .as_ref()
            .and_then(|s| s.var(name).map(str::to_string))
    })
}

/// Whether a [`SourcesScope`] is open.
pub(crate) fn reading_sources() -> bool {
    SOURCES.with(|s| s.borrow().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_spellings_of_one_file_are_one_identity() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("a.esm"), "{}").unwrap();
        let direct = locate("a.esm", dir.path()).ok().unwrap().identity;
        let dotted = locate("sub/../a.esm", dir.path()).ok().unwrap().identity;
        assert_eq!(direct, dotted);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("a.esm"), dir.path().join("link.esm"))
                .unwrap();
            let linked = locate("link.esm", dir.path()).ok().unwrap().identity;
            assert_eq!(direct, linked, "a symlink is the file it points at");
        }
    }

    #[test]
    fn the_cache_serves_a_second_read_within_a_scope_only() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("a.esm");
        std::fs::write(&file, r#"{"v": 1}"#).unwrap();
        {
            let _scope = ParseCacheScope::on();
            let loc = locate("a.esm", dir.path()).ok().unwrap();
            let first = read(&loc).ok().unwrap();
            assert_eq!(first["v"], 1);
            std::fs::write(&file, r#"{"v": 2}"#).unwrap();
            let second = read(&loc).ok().unwrap();
            assert!(Rc::ptr_eq(&first, &second), "shared within the scope");
        }
        let loc = locate("a.esm", dir.path()).ok().unwrap();
        assert_eq!(read(&loc).ok().unwrap()["v"], 2, "no cache outside a scope");
    }

    /// esm-spec §1.2.1: the format is the extension of the path as the ref
    /// spells it, not of the file a symlink points at.
    #[cfg(unix)]
    #[test]
    fn a_symlink_is_read_in_the_format_its_own_name_says() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("target.typ"), r#"{"v": 1}"#).unwrap();
        std::os::unix::fs::symlink(dir.path().join("target.typ"), dir.path().join("link.esm"))
            .unwrap();
        let _scope = ParseCacheScope::on();
        let as_json = locate("link.esm", dir.path()).ok().unwrap();
        assert_eq!(
            read(&as_json).ok().unwrap()["v"],
            1,
            "link.esm reads as JSON"
        );
        let as_typst = locate("target.typ", dir.path()).ok().unwrap();
        assert_eq!(as_typst.identity, as_json.identity);
        assert!(
            matches!(read(&as_typst), Err(RefError::Parse { .. })),
            "target.typ reads as Typst, past the cached JSON read of the same file"
        );
    }

    #[test]
    fn a_urls_host_is_not_its_path() {
        let format = |s: &str| source_format(Path::new(s));
        assert_eq!(format("https://docs.example.md"), None);
        assert_eq!(format("https://host.typ?x=1"), None);
        assert_eq!(format("https://host.typ#a.md"), None);
        assert_eq!(
            format("https://host/a.md?x=1"),
            Some(crate::DocumentFormat::Markdown)
        );
        assert_eq!(
            format("http://h/lib.typ#f"),
            Some(crate::DocumentFormat::Typst)
        );
        assert_eq!(format("https://h/a.esm"), None);
    }
}
