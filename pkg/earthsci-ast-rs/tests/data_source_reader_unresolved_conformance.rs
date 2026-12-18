//! Manifest-driven adapter for `tests/conformance/data_source_reader_unresolved`.
//!
//! `providers_from_document` refuses a data source it builds that declares no
//! `metadata.esio_format` and whose location's extension names no reader
//! (esm-spec §8.1.1, §9.6.6), and never skips it. No case reads a file.

#![cfg(feature = "esio")]

use std::collections::HashMap;

use earthsci_ast::esio_provider::{providers_from_document, reader_format};

use crate::common;

const CATEGORY: &str = "data_source_reader_unresolved";

#[test]
fn the_code_is_registered() {
    let code = common::tier_manifest(CATEGORY)["code"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        earthsci_ast::error_code_names().contains(&code.as_str()),
        "{code} is not registered"
    );
}

#[test]
fn each_case_refuses_or_builds_what_it_lists() {
    let m = common::tier_manifest(CATEGORY);
    let code = m["code"].as_str().unwrap();
    for case in m["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let path = common::category_dir(CATEGORY).join(case["path"].as_str().unwrap());
        let doc = if case["load"].as_bool().unwrap_or(false) {
            let loaded = earthsci_ast::load_path(&path).unwrap_or_else(|e| panic!("{id}: {e}"));
            serde_json::to_value(loaded).unwrap()
        } else {
            common::read_json(path)
        };
        let loaders: Option<Vec<&str>> = case["loaders"]
            .as_array()
            .map(|l| l.iter().map(|s| s.as_str().unwrap()).collect());
        let cache = tempfile::tempdir().unwrap();
        let built = providers_from_document(
            &doc,
            &cache.path().join("cache"),
            loaders.as_deref(),
            &HashMap::new(),
        );
        match case["expect"].as_str().unwrap() {
            "refuse" => {
                let text = match built {
                    Err(e) => e.to_string(),
                    Ok(p) => panic!("{id}: built {} providers instead of refusing", p.len()),
                };
                let source = case["source"].as_str().unwrap();
                assert!(text.contains(code), "{id}: refused without {code}: {text}");
                assert!(
                    text.contains(source),
                    "{id}: the refusal must name {source}: {text}"
                );
            }
            "providers" => {
                let built = built.unwrap_or_else(|e| panic!("{id}: refused: {e}"));
                let mut keys: Vec<&str> = built.iter().map(|(k, _)| k.as_str()).collect();
                keys.sort_unstable();
                let mut want: Vec<&str> = case["providers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|k| k.as_str().unwrap())
                    .collect();
                want.sort_unstable();
                assert_eq!(keys, want, "{id}");
            }
            "no_providers" => {
                let built = built.unwrap_or_else(|e| panic!("{id}: refused: {e}"));
                assert!(built.is_empty(), "{id}: built {} providers", built.len());
            }
            other => panic!("{id}: unknown expectation {other}"),
        }
    }
}

#[test]
fn the_reader_is_inferred_from_the_extension() {
    let m = common::tier_manifest(CATEGORY);
    for entry in m["inference"].as_array().unwrap() {
        let url = entry["url_template"].as_str().unwrap();
        assert_eq!(
            reader_format(entry.get("metadata"), Some(url)),
            entry["reader"].as_str(),
            "{url}"
        );
    }
}
