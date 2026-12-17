//! Binding a document's `data_sources` to readers (esm-spec §8.9).
//!
//! A document whose parameters declare `update: {kind: "data", …}` reads its
//! numbers off disk. Nothing in this crate opens a file on its own: a build
//! takes its data through [`crate::problem::ProblemOptions::providers`], and a
//! host that supplies none evaluates every data-fed parameter at its `default`
//! and reports the result as the document's answer. [`bind_data_sources`] is
//! the one entry that turns a loaded document into the providers its sources
//! name, so no host has to re-derive that, or the ordering rule it carries.
//!
//! The reader is EarthSciIO, behind the opt-in `esio` feature (a dependency
//! tree no library consumer should have to build). A build without it still
//! detects a source it would read and refuses: the two builds differ in what
//! they can read, never in whether they say so.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::error::{EsmError, MessageError};
use crate::provider::{BuildProviderFactory, ProviderError};
use crate::types::EsmFile;
use serde_json::Value;

/// A document bound to its `data_sources`, as [`bind_data_sources`] returns it.
#[derive(Clone)]
pub struct BoundDocument {
    /// The document to build: re-loaded with every metaparameter a source
    /// measured closed, or the input unchanged when none did.
    pub file: EsmFile,
    /// Builds the providers for [`Self::file`]'s consumed sources, once per
    /// build; `None` when the document consumes no source.
    pub providers: Option<Arc<BuildProviderFactory<'static>>>,
}

impl std::fmt::Debug for BoundDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundDocument")
            .field("file", &self.file)
            .field("providers", &self.providers.is_some())
            .finish()
    }
}

fn bound(file: EsmFile, providers: Option<Arc<BuildProviderFactory<'static>>>) -> BoundDocument {
    BoundDocument { file, providers }
}

/// Bind `file`'s consumed `data_sources` to readers, closing every
/// metaparameter a source's `extent` binds first.
///
/// Returns the document to build, re-loaded through `reload` with the closed
/// metaparameters when a source measured one, and the provider factory for
/// it: call it once per build and put what it returns in
/// [`crate::problem::ProblemOptions::providers`] with
/// [`crate::problem::ProblemOptions::build_pipeline`] set, or hand it to the
/// inline-test runner as `InlineTestOptions::providers`. A document that
/// consumes no source comes back unchanged, with no factory and no cost.
///
/// **Pinned consumers.** The factory reads only the sources with a consumer
/// the build does not pin (the factory's argument, [`BuildProviderFactory`]).
/// A source every consumer of which is pinned is left unread, and it is not
/// refused for having no reader: the pins bind its consumers, which is how an
/// inline test that supplies its own values runs offline (CONFORMANCE_SPEC
/// §5.46).
///
/// **The ordering rule.** esm-spec §8.9.4 puts the sampling of a source that
/// measures its own extent BEFORE the document's metaparameters are closed
/// (§9.7.6 site 4). An index set declared `size: "N_REC"` is folded to an
/// integer at load, so a host that loads once has already frozen the row
/// count at the declaration's default, and every shape downstream is wrong
/// (for a count not knowable until the table is read, zero-length, so an
/// aggregate over it is a sum over no rows). `reload` is called with the
/// discovered extents, keyed by metaparameter, and must load the same document
/// with them bound, for example
/// `|mp| load_path_with_options(path, mp)`. Every source naming the same
/// metaparameter must measure the same number of records; a disagreement is
/// refused.
///
/// **Best effort sampling.** A source that cannot be constructed or sampled
/// during the extent pass, or sources that disagree on an extent, are not
/// reported here: the build that needs the data measures the extents again
/// and reports the failure, with the source named. Only a failed `reload` is
/// an error of this pass.
///
/// `cache_root` is EarthSciIO's content-addressed cache directory.
///
/// **Without the `esio` feature** there is no reader, so the factory refuses
/// a build that would read a source, naming the source, the parameters that
/// read it, and the feature: running it would evaluate every data-fed
/// parameter at its `default`.
pub fn bind_data_sources(
    file: EsmFile,
    cache_root: &Path,
    reload: impl FnOnce(&BTreeMap<String, i64>) -> Result<EsmFile, EsmError>,
) -> Result<BoundDocument, ProviderError> {
    let consumed = consumed_of(&file)?;
    if consumed.is_empty() {
        return Ok(bound(file, None));
    }
    bind_consumed(file, consumed, cache_root, reload)
}

/// The consumed sources of `file` ([`consumed_data_sources`] over its JSON).
fn consumed_of(file: &EsmFile) -> Result<BTreeMap<String, Vec<String>>, ProviderError> {
    if file.data_sources.as_ref().is_none_or(|m| m.is_empty()) {
        return Ok(BTreeMap::new());
    }
    let doc = serde_json::to_value(file)
        .map_err(|e| MessageError(format!("serializing the document for data_sources: {e}")))?;
    Ok(consumed_data_sources(&doc))
}

#[cfg(not(feature = "esio"))]
fn bind_consumed(
    file: EsmFile,
    consumed: BTreeMap<String, Vec<String>>,
    _cache_root: &Path,
    _reload: impl FnOnce(&BTreeMap<String, i64>) -> Result<EsmFile, EsmError>,
) -> Result<BoundDocument, ProviderError> {
    let make = move |pinned: &HashSet<String>| {
        let read = unpinned(&consumed, pinned);
        if read.is_empty() {
            #[cfg(not(target_arch = "wasm32"))]
            return Ok(Vec::new());
            #[cfg(target_arch = "wasm32")]
            return Ok(());
        }
        Err(format!(
            "cannot ingest data_sources: earthsci-ast was built WITHOUT the `esio` \
             feature, so it links no data reader, but the document declares {} that {} \
             read: {}. Rebuild with the `esio` feature (for the `esm` tool, \
             `cargo build --release --features esio`; see pkg/earthsci-ast-rs/Cargo.toml). \
             Running anyway would evaluate every data-fed parameter at its `default` \
             and report the result as the document's answer.",
            if read.len() == 1 {
                "a source"
            } else {
                "sources"
            },
            if read.len() == 1 {
                "it"
            } else {
                "its parameters"
            },
            consumed_summary(&read)
        ))
    };
    Ok(bound(file, Some(Arc::new(make))))
}

#[cfg(feature = "esio")]
fn bind_consumed(
    file: EsmFile,
    consumed: BTreeMap<String, Vec<String>>,
    cache_root: &Path,
    reload: impl FnOnce(&BTreeMap<String, i64>) -> Result<EsmFile, EsmError>,
) -> Result<BoundDocument, ProviderError> {
    let make = esio_factory(&file, consumed, cache_root)?;
    let mut extents: BTreeMap<String, i64> = BTreeMap::new();
    let measured = make(&HashSet::new()).ok().and_then(|mut provs| {
        crate::prepare::discover_loader_extents(&mut provs, &|_| {}, &mut extents).ok()
    });
    if measured.is_none() || extents.is_empty() {
        return Ok(bound(file, Some(make)));
    }
    let reloaded = reload(&extents).map_err(|e| {
        MessageError(format!(
            "re-loading with the discovered source extents: {e}"
        ))
    })?;
    // Rebuilt from the RELOADED document, so the providers a build ingests
    // through and the shapes it fills come from one and the same document.
    let consumed = consumed_of(&reloaded)?;
    if consumed.is_empty() {
        return Ok(bound(reloaded, None));
    }
    let make = esio_factory(&reloaded, consumed, cache_root)?;
    Ok(bound(reloaded, Some(make)))
}

/// The sources of `consumed` a build pinning the parameters `pinned` must
/// read: those with at least one consumer it does not pin.
fn unpinned(
    consumed: &BTreeMap<String, Vec<String>>,
    pinned: &HashSet<String>,
) -> BTreeMap<String, Vec<String>> {
    consumed
        .iter()
        .filter(|(_, readers)| readers.iter().any(|r| !pinned.contains(r)))
        .map(|(src, readers)| (src.clone(), readers.clone()))
        .collect()
}

/// The EarthSciIO provider factory for `file`'s `consumed` sources.
#[cfg(feature = "esio")]
fn esio_factory(
    file: &EsmFile,
    consumed: BTreeMap<String, Vec<String>>,
    cache_root: &Path,
) -> Result<Arc<BuildProviderFactory<'static>>, ProviderError> {
    let doc = serde_json::to_value(file)
        .map_err(|e| MessageError(format!("serializing the document for data_sources: {e}")))?;
    let cache_root = cache_root.to_path_buf();
    Ok(Arc::new(move |pinned: &HashSet<String>| {
        let read = unpinned(&consumed, pinned);
        if read.is_empty() {
            return Ok(Vec::new());
        }
        // NAMED: exactly the sources this build reads, each of which
        // `providers_from_document` refuses if it names no reader.
        let selected: Vec<&str> = read.keys().map(String::as_str).collect();
        crate::esio_provider::providers_from_document(
            &doc,
            &cache_root,
            Some(&selected),
            &std::collections::HashMap::new(),
        )
        .map(|provs| {
            provs
                .into_iter()
                .map(|(k, p)| (k, Box::new(p) as Box<dyn crate::provider::DataProvider>))
                .collect()
        })
        .map_err(|e| {
            format!(
                "data_sources ingest failed for {}: {}",
                consumed_summary(&read),
                e.0
            )
        })
    }))
}

/// A parameter reads through its first data rule with a `from` binding.
pub(crate) fn first_data_binding(var: &Value) -> Option<(&str, &Value)> {
    let update = var.get("update")?;
    let rules = update
        .as_array()
        .map_or(std::slice::from_ref(update), Vec::as_slice);
    rules.iter().find_map(|rule| {
        if rule.get("kind")?.as_str()? != "data" {
            return None;
        }
        let from = rule.get("from").filter(|from| from.is_object())?;
        Some((rule.get("source")?.as_str()?, from))
    })
}

/// The `data_sources` entries some parameter actually READS, mapped to the
/// flattened names of the parameters that read them.
///
/// A source no parameter consumes is inert (a document may carry sources only
/// some of its models use). Subsystems are walked because a mounted
/// component's parameters consume the document's sources exactly as a
/// top-level model's do. A binding naming a source the document does not
/// declare is a validation error, not an ingest one, and is ignored here.
fn consumed_data_sources(doc: &serde_json::Value) -> BTreeMap<String, Vec<String>> {
    fn visit(
        node: &serde_json::Value,
        prefix: &str,
        table: &str,
        out: &mut BTreeMap<String, Vec<String>>,
    ) {
        if let Some(vars) = node.get(table).and_then(|v| v.as_object()) {
            for (vname, var) in vars {
                let Some((src, _)) = first_data_binding(var) else {
                    continue;
                };
                out.entry(src.to_string())
                    .or_default()
                    .push(format!("{prefix}.{vname}"));
            }
        }
        if let Some(subs) = node.get("subsystems").and_then(|v| v.as_object()) {
            for (sname, sub) in subs {
                visit(sub, &format!("{prefix}.{sname}"), table, out);
            }
        }
    }

    let Some(declared) = doc.get("data_sources").and_then(|v| v.as_object()) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (section, table) in [("models", "variables"), ("reaction_systems", "parameters")] {
        if let Some(components) = doc.get(section).and_then(|v| v.as_object()) {
            for (name, component) in components {
                visit(component, name, table, &mut out);
            }
        }
    }
    out.retain(|src, _| declared.contains_key(src));
    out
}

/// The consumed sources and the parameters that read them, for a diagnostic:
/// a reader's own errors name the consuming parameter, which does not tell an
/// author which `data_sources` entry to look at.
fn consumed_summary(consumed: &BTreeMap<String, Vec<String>>) -> String {
    consumed
        .iter()
        .map(|(src, readers)| format!("'{src}' (read by {})", readers.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_consumed_declared_sources_are_reported() {
        let doc = json!({
            "data_sources": {"A": {}, "Unused": {}},
            "models": {"M": {
                "variables": {
                    "p": {"type": "parameter", "update": {"kind": "data", "source": "A", "from": {"file_variable": "p"}}},
                    "q": {"type": "parameter", "update": {"kind": "data", "source": "Undeclared", "from": {"file_variable": "q"}}}
                },
                "subsystems": {"S": {"variables": {
                    "r": {"type": "parameter", "update": {"kind": "data", "source": "A", "from": {"file_variable": "r"}}}
                }}}
            }}
        });
        let got = consumed_data_sources(&doc);
        assert_eq!(got.len(), 1);
        assert_eq!(got["A"], vec!["M.p".to_string(), "M.S.r".to_string()]);
    }

    #[test]
    fn a_data_handler_does_not_mask_a_later_read() {
        let doc = json!({
            "data_sources": {"Clock": {}, "Rates": {}},
            "models": {"M": {"variables": {"k": {
                "type": "parameter", "update": [
                    {"kind": "data", "source": "Clock", "handler": "tick"},
                    {"kind": "data", "source": "Rates", "from": {"file_variable": "k"}}
                ]
            }}}}
        });
        let got = consumed_data_sources(&doc);
        assert_eq!(
            got,
            BTreeMap::from([("Rates".to_string(), vec!["M.k".to_string()])])
        );
    }

    #[test]
    fn discovers_reaction_system_consumers_for_cli_binding() {
        let raw = include_str!(
            "../../../tests/conformance/data_source_reader_unresolved/fixtures/reaction_system_source_without_reader.esm"
        );
        let file = crate::load_string(raw).expect("loads");
        assert_eq!(consumed_of(&file).unwrap()["Wind"], ["Chem.k"]);
    }

    /// An inline test that pins every consumer of a source runs without
    /// reading it, even though the source names no reader; a test of the
    /// same document that leaves the consumer unpinned still needs it, and is
    /// refused naming the source (CONFORMANCE_SPEC §5.46). This is the
    /// `esm test` composition: bind, then run the inline tests through the
    /// bound factory.
    #[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
    #[test]
    fn a_source_whose_consumers_are_all_pinned_is_left_unread() {
        let mut doc: Value = serde_json::from_str(include_str!(
            "../../../tests/conformance/data_source_reader_unresolved/fixtures/reaction_system_source_without_reader.esm"
        ))
        .expect("fixture parses");
        let x_at_1 = |k: f64| {
            json!({"variable": "X", "time": 1.0, "expected": (-k).exp(),
                                     "tolerance": {"rel": 1e-4}})
        };
        doc["reaction_systems"]["Chem"]["tests"] = json!([
            {"id": "pinned", "parameter_overrides": {"k": 0.25},
             "time_span": {"start": 0.0, "end": 1.0}, "assertions": [x_at_1(0.25)]},
            {"id": "unpinned",
             "time_span": {"start": 0.0, "end": 1.0}, "assertions": [x_at_1(0.1)]},
        ]);
        let file = crate::load_string(&doc.to_string()).expect("loads");
        let cache = tempfile::tempdir().expect("tempdir");
        let bound = bind_data_sources(file, cache.path(), |_| {
            panic!("no source measures an extent")
        })
        .expect("binding defers the refusal to the build that reads the source");
        let results = crate::run_inline_tests_with_options(
            &bound.file,
            &crate::InlineTestOptions {
                providers: bound.providers,
                ..Default::default()
            },
        );
        let verdict = |id: &str| {
            results
                .iter()
                .find(|r| r.test_id == id)
                .unwrap_or_else(|| panic!("no result for {id}: {results:?}"))
        };
        assert!(verdict("pinned").passed, "{:?}", verdict("pinned"));
        let unpinned = verdict("unpinned");
        assert!(!unpinned.passed, "{unpinned:?}");
        assert!(unpinned.message.contains("Wind"), "{}", unpinned.message);
    }

    #[test]
    fn a_document_without_sources_is_returned_unbound() {
        let file = crate::load_string(
            &json!({
                "esm": crate::SCHEMA_VERSION,
                "metadata": {"name": "t"},
                "models": {"M": {
                    "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
                    "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": 0.0}]
                }}
            })
            .to_string(),
        )
        .expect("loads");
        let bound = bind_data_sources(file, Path::new("."), |_| {
            panic!("a document with no sources is not reloaded")
        })
        .expect("binds");
        assert!(bound.providers.is_none());
    }
}
