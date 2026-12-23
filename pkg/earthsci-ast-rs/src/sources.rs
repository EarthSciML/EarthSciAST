//! Loading a document whose references are held in memory.
//!
//! A host with no filesystem (the browser build, `src/wasm.rs`) cannot let the
//! loader read the files a document references. It fetches them itself and
//! hands them over as [`Sources`]; the loader then reads through them in place
//! of the filesystem ([`crate::ref_reader`]'s in-memory mode), so a ref resolves
//! by exactly the rules a load from disk uses. The host's loop is:
//!
//! 1. [`missing_refs`] names the files the document reaches, transitively, that
//!    the sources do not hold yet;
//! 2. the host fetches them, adds them, and asks again until nothing is missing;
//! 3. [`resolve_refs`] loads the document through the sources and returns it
//!    self-contained: mounts, template imports and coupling imports resolved,
//!    so it loads, validates and builds with no file access at all.
//!
//! The round that finds nothing missing has already loaded the document; that
//! load is kept ([`LAST_LOAD`]) and handed to the `resolve_refs` call that
//! follows with the same inputs, so an edit costs one load, not two.

use crate::ref_reader::{Sources, SourcesScope, decode_document};
use crate::{EsmError, EsmFile};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

/// A load [`missing_refs`] ran that found every file, with the inputs it ran
/// on, for [`resolve_refs`] to take instead of loading again.
struct LastLoad {
    doc_text: String,
    doc_path: String,
    sources: Sources,
    file: EsmFile,
}

impl LastLoad {
    fn matches(&self, doc_text: &str, doc_path: &str, sources: &Sources) -> bool {
        self.doc_path == doc_path
            && self.doc_text == doc_text
            && self.sources.same_contents(sources)
    }
}

thread_local! {
    /// The one load kept between a [`missing_refs`] round and the
    /// [`resolve_refs`] call after it. Keyed by the document, its path and
    /// the sources' files and variables (not the process environment, which
    /// a host with in-memory sources does not use for `${VAR}`).
    static LAST_LOAD: RefCell<Option<LastLoad>> = const { RefCell::new(None) };
}

/// The files `doc_text` (the document at `doc_path`) reaches by reference,
/// directly or through files it reaches, that `sources` does not hold, in
/// [`Sources::key`] form and sorted. Empty when the document is ready for
/// [`resolve_refs`].
///
/// Two passes. A scan of every `ref` string in the document and the held files
/// it reaches names, in one round, every file a host can fetch in parallel. The
/// scan finds every ref the format has (each lives under a `ref` key), but a
/// ref is only *read* when a load gets to it, so when the scan finds nothing
/// missing, a load through the sources settles it: any file it asked for and
/// did not find is reported. A ref whose `${VAR}` is unset, a standard-library
/// ref and a document that does not decode name nothing here; [`resolve_refs`]
/// reports them.
pub fn missing_refs(doc_text: &str, doc_path: &str, sources: &Sources) -> Vec<String> {
    if LAST_LOAD.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|l| l.matches(doc_text, doc_path, sources))
    }) {
        return Vec::new();
    }
    let root_key = Sources::key(doc_path);
    let Ok(root) = decode_document(doc_text, Path::new(&root_key)) else {
        return Vec::new();
    };
    let original = sources;
    let sources = Rc::new(sources.clone());
    let _scope = SourcesScope::on(sources.clone());

    let mut missing = BTreeSet::new();
    let mut seen = BTreeSet::from([root_key.clone()]);
    let mut queue = vec![(root, parent_of(&root_key))];
    while let Some((doc, dir)) = queue.pop() {
        let mut refs = Vec::new();
        collect_refs(&doc, &mut refs);
        for r in refs {
            let expanded = crate::ref_reader::expand(&r);
            if crate::stdlib::is_std_ref(&expanded) || expanded.contains("${") {
                continue;
            }
            let key = Sources::join(Path::new(&dir), &expanded);
            if !seen.insert(key.clone()) {
                continue;
            }
            match sources.get(&key) {
                Some(text) => {
                    if let Ok(child) = decode_document(text, Path::new(&key)) {
                        queue.push((child, parent_of(&key)));
                    }
                }
                None => {
                    missing.insert(key);
                }
            }
        }
    }
    if missing.is_empty() {
        let loaded = load(doc_text, doc_path, &BTreeMap::new());
        missing.extend(sources.missing());
        let kept = match loaded {
            Ok(file) if missing.is_empty() => Some(LastLoad {
                doc_text: doc_text.to_string(),
                doc_path: doc_path.to_string(),
                sources: original.clone(),
                file,
            }),
            _ => None,
        };
        LAST_LOAD.with(|c| *c.borrow_mut() = kept);
    }
    missing.into_iter().collect()
}

/// Load `doc_text` (the document at `doc_path`) reading every reference from
/// `sources`, and return it self-contained: subsystem mounts and template
/// imports are resolved by the load, and coupling imports, which a load leaves
/// for `flatten`, are expanded too. `metaparameters` binds the root's open
/// metaparameters, as [`crate::load_path_with_options`] does (esm-spec §9.7.6
/// binding site 4); pass an empty map for the documents' defaults. The result serializes ([`crate::to_json`])
/// to a document that needs no other file.
///
/// # Errors
///
/// Whatever the load refuses, a file the sources do not hold among it (the
/// ordinary unresolved-ref diagnostic, naming the path); a coupling import that
/// does not expand, as [`EsmError::SchemaDiagnostic`].
pub fn resolve_refs(
    doc_text: &str,
    doc_path: &str,
    sources: &Sources,
    metaparameters: &BTreeMap<String, i64>,
) -> Result<EsmFile, EsmError> {
    // The load the last `missing_refs` round ran on these same inputs, if
    // any: it bound no metaparameters, so it serves only a call binding none.
    let kept = LAST_LOAD.with(|c| {
        let mut c = c.borrow_mut();
        if metaparameters.is_empty()
            && c.as_ref()
                .is_some_and(|l| l.matches(doc_text, doc_path, sources))
        {
            c.take().map(|l| l.file)
        } else {
            None
        }
    });
    let _scope = SourcesScope::on(Rc::new(sources.clone()));
    let mut file = match kept {
        Some(file) => file,
        None => load(doc_text, doc_path, metaparameters)?,
    };
    if crate::coupling_imports::has_coupling_import(&file) {
        let expanded = crate::coupling_imports::expand_coupling_imports(&file, &Default::default())
            .map_err(EsmError::schema)?;
        file.coupling = expanded;
    }
    // Every ref is resolved now, so the base the document was read against no
    // longer means anything; leaving a virtual path in it would only mislead.
    file.coupling_import_base = None;
    Ok(file)
}

/// The load a path load runs, over text in hand: decode by the path's
/// extension, then resolve against the path's directory.
fn load(
    doc_text: &str,
    doc_path: &str,
    metaparameters: &BTreeMap<String, i64>,
) -> Result<EsmFile, EsmError> {
    let key = Sources::key(doc_path);
    let value = decode_document(doc_text, Path::new(&key))?;
    let options = crate::parse::LoadOptions {
        base_path: Some(parent_of(&key).into()),
        metaparameters: metaparameters.clone(),
        ..Default::default()
    };
    crate::parse::load_document_owned(value, &options)
}

/// The directory of a key: everything before its last `/`.
fn parent_of(key: &str) -> String {
    match key.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => key[..i].to_string(),
    }
}

/// Every string under a `ref` key, anywhere in `v`. Every reference the
/// format has is spelled that way (a subsystem mount, a template import, a
/// coupling import), which `ref_loading::absolutize_nested_refs` relies on too.
fn collect_refs(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("ref") {
                out.push(r.clone());
            }
            map.values().for_each(|c| collect_refs(c, out));
        }
        Value::Array(items) => items.iter().for_each(|c| collect_refs(c, out)),
        _ => {}
    }
}
