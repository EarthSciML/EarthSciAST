//! Pushdown-rewrite golden conformance (tests/conformance/pushdown).
//!
//! The adapter contract from the corpus README, exercised against the Rust
//! `desugar_pushdown` port: for each manifest fixture,
//!
//! 1. parse the input document (plain JSON parse — raw doc→doc transform);
//! 2. run `desugar_pushdown` (with the manifest's `model_name`);
//! 3. assert the output DEEP-EQUALS the parsed golden (numbers by value —
//!    `0 == 0.0` — key order free, lists element-wise in order);
//! 4. assert IDEMPOTENCY: desugaring the golden returns it unchanged (the
//!    provenance-record guard);
//! 5. assert INPUT PURITY: the input document is not mutated.

use std::borrow::Cow;

use serde_json::Value;

use earthsci_ast::desugar_pushdown;
use earthsci_ast::extension::pushdown_rewrite::pushdown_diagnostics;

use crate::common;

/// Deep equality with numbers compared BY VALUE (`0 == 0.0`), per the corpus
/// comparison contract. On mismatch, returns the JSON-pointer-ish path of the
/// first difference for the assertion message.
fn deep_equal(a: &Value, b: &Value, path: &str) -> Result<(), String> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (xf, yf) = (x.as_f64(), y.as_f64());
            if xf == yf && xf.is_some() {
                Ok(())
            } else {
                Err(format!("{path}: number {x} != {y}"))
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            if x.len() != y.len() {
                let xk: Vec<_> = x.keys().collect();
                let yk: Vec<_> = y.keys().collect();
                return Err(format!("{path}: object keys differ: {xk:?} vs {yk:?}"));
            }
            for (k, xv) in x {
                let Some(yv) = y.get(k) else {
                    return Err(format!("{path}: key '{k}' missing on the right"));
                };
                deep_equal(xv, yv, &format!("{path}/{k}"))?;
            }
            Ok(())
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Err(format!("{path}: array length {} != {}", x.len(), y.len()));
            }
            for (i, (xv, yv)) in x.iter().zip(y).enumerate() {
                deep_equal(xv, yv, &format!("{path}/{i}"))?;
            }
            Ok(())
        }
        (x, y) => {
            if x == y {
                Ok(())
            } else {
                Err(format!("{path}: {x} != {y}"))
            }
        }
    }
}

#[test]
fn pushdown_goldens_match_and_rewrite_is_idempotent_and_pure() {
    let dir = common::category_dir("pushdown");
    let manifest = common::read_json(dir.join("manifest.json"));
    let fixtures = manifest["fixtures"]
        .as_array()
        .expect("manifest lists fixtures");
    assert!(!fixtures.is_empty(), "manifest has no fixtures");

    for fx in fixtures {
        let id = fx["id"].as_str().unwrap();
        // Manifest paths are repo-root-tests-relative ("conformance/pushdown/…").
        let input_path = dir.join("../..").join(fx["input"].as_str().unwrap());
        let model_name = fx["model_name"].as_str();
        // A fixture either carries a rewrite `golden` (the pattern fires) or
        // declares `fires: false` and pins the residual `diagnostics` instead.
        let fires = fx.get("fires").and_then(Value::as_bool).unwrap_or(true);

        let input = common::read_json(&input_path);
        let input_snapshot = input.clone();

        if let Some(code) = fx.get("error").and_then(Value::as_str) {
            // A refusal fixture: the rewrite raises under the manifest's code
            // and names the offending array (CONFORMANCE_SPEC §5.5.7).
            let err = desugar_pushdown(&input, model_name)
                .err()
                .unwrap_or_else(|| panic!("{id}: the rewrite must refuse this document"))
                .to_string();
            assert!(err.contains(code), "{id}: refusal lacks `{code}`: {err}");
            let names = fx["names"].as_str().unwrap();
            assert!(
                err.contains(names),
                "{id}: refusal does not name `{names}`: {err}"
            );
            assert_eq!(input, input_snapshot, "{id}: the input was mutated");
            continue;
        }
        let out = desugar_pushdown(&input, model_name).unwrap_or_else(|e| panic!("{id}: {e}"));
        if fires {
            let mut golden =
                common::read_json(dir.join("../..").join(fx["golden"].as_str().unwrap()));
            // The goldens predate esm 2.4.0: read them through the wire
            // spellings, as the rewrite reads its input (esm-spec §9.6.12).
            common::read_old_spellings(&mut golden);
            // 2–3: rewrite fires and matches the golden by value.
            assert!(
                matches!(out, Cow::Owned(_)),
                "{id}: desugar_pushdown did not fire on the input document"
            );
            if let Err(diff) = deep_equal(&out, &golden, "") {
                panic!("{id}: rewritten document differs from the golden at {diff}");
            }

            // 4: idempotency — the golden (record-carrying) document is returned
            // unchanged, borrowed.
            let again =
                desugar_pushdown(&golden, model_name).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert!(
                matches!(again, Cow::Borrowed(_)),
                "{id}: desugaring the golden re-fired (idempotency guard broken)"
            );
        } else {
            // A `fires: false` fixture is NOT rewritten — and says why.
            assert!(
                matches!(out, Cow::Borrowed(_)),
                "{id}: desugar_pushdown fired on a fixture that must not be rewritten"
            );
        }

        // 4b: the residual diagnostics, when the fixture pins them.
        if let Some(dg) = fx.get("diagnostics").and_then(Value::as_str) {
            let golden_dg = common::read_json(dir.join("../..").join(dg));
            let got = Value::Array(pushdown_diagnostics(&input, model_name));
            if let Err(diff) = deep_equal(&got, &golden_dg, "") {
                panic!("{id}: diagnostics differ from the golden at {diff}");
            }
        }

        // 5: input purity — byte-level: the rewrite never mutates its input.
        assert_eq!(input, input_snapshot, "{id}: input document was mutated");
    }
}

/// The §5.5.7 canonical equation order is INDEPENDENT of the input's order.
///
/// The ordered golden comparison above would also pass if the rewrite merely
/// appended in a lucky order, because the corpus fixtures happen to list their
/// definitions sorted already. This drives the same fixture with its equations
/// REVERSED: the output must be identical either way, which is the property the
/// rule exists for — the rewrite generates member buffers and cell gathers
/// while walking a hash map, so an un-canonicalized emission varies with the
/// hash seed and could not be compared as an ordered array at all.
#[test]
fn equation_order_is_canonical_not_input_order() {
    let dir = common::category_dir("pushdown");
    let path = dir.join("fixtures/pushdown_l1.esm");
    let input = common::read_json(&path);

    let mut reversed = input.clone();
    reversed["models"]["ISRM"]["equations"]
        .as_array_mut()
        .expect("equations array")
        .reverse();

    let from_input = desugar_pushdown(&input, Some("ISRM")).expect("rewrite fires");
    let from_reversed = desugar_pushdown(&reversed, Some("ISRM")).expect("rewrite fires");
    assert_eq!(
        from_input["models"]["ISRM"]["equations"], from_reversed["models"]["ISRM"]["equations"],
        "reversing the input's equations changed the rewritten order"
    );

    // ...and that order is the two-part rule, not just *some* stable order.
    let eqs = from_input["models"]["ISRM"]["equations"]
        .as_array()
        .expect("equations array");
    let first_definition = eqs
        .iter()
        .position(|e| e["lhs"].is_string())
        .expect("the rewrite emits definitions");
    assert!(
        eqs[..first_definition]
            .iter()
            .all(|e| !e["lhs"].is_string()),
        "every non-bare-LHS equation must precede every definition"
    );
    let names: Vec<&str> = eqs[first_definition..]
        .iter()
        .map(|e| e["lhs"].as_str().expect("definitions are contiguous"))
        .collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(
        names, sorted,
        "definitions must be sorted by the defined name"
    );
}

/// The index symbols of `x`'s aggregates (`ranges` keys, `output_idx`
/// entries), outside `subsystems`.
fn index_symbols(x: &Value, out: &mut std::collections::BTreeSet<String>) {
    match x {
        Value::Object(o) => {
            for (k, v) in o {
                if k == "subsystems" {
                    continue;
                }
                if k == "ranges" {
                    out.extend(v.as_object().into_iter().flat_map(|r| r.keys().cloned()));
                }
                if k == "output_idx" {
                    out.extend(
                        v.as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(String::from),
                    );
                }
                index_symbols(v, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|v| index_symbols(v, out)),
        _ => {}
    }
}

/// `doc` with the equations of model `mname` spelling each reference to one
/// of its own variables by its scoped name (`M.v`), as a document written
/// from a flattened system does; a variable named like an index symbol of the
/// model is left as written.
pub(crate) fn scoped(doc: &Value, mname: &str) -> Value {
    fn walk(x: &mut Value, mname: &str, names: &std::collections::BTreeSet<String>) {
        match x {
            Value::String(s) if names.contains(s.as_str()) => *s = format!("{mname}.{s}"),
            Value::Object(o) => o.values_mut().for_each(|v| walk(v, mname, names)),
            Value::Array(a) => a.iter_mut().for_each(|v| walk(v, mname, names)),
            _ => {}
        }
    }
    let mut d = doc.clone();
    let m = &d["models"][mname];
    let mut symbols = std::collections::BTreeSet::new();
    index_symbols(m, &mut symbols);
    let names = m["variables"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|v| !symbols.contains(v.as_str()))
        .cloned()
        .collect();
    walk(&mut d["models"][mname]["equations"], mname, &names);
    d
}

/// A document written from a flattened system spells every reference by its
/// scoped name, on both sides of its equations: each firing fixture so
/// spelled is rewritten to its golden.
#[test]
fn pushdown_goldens_match_with_scoped_names() {
    let dir = common::category_dir("pushdown");
    let manifest = common::read_json(dir.join("manifest.json"));
    let mut any = false;
    for fx in manifest["fixtures"].as_array().unwrap() {
        if fx.get("fires").and_then(Value::as_bool) == Some(false) || fx.get("error").is_some() {
            continue;
        }
        let id = fx["id"].as_str().unwrap();
        let mut input = common::read_json(dir.join("../..").join(fx["input"].as_str().unwrap()));
        common::read_old_spellings(&mut input);
        // A fixture without `model_name` has one model.
        let mname = match fx["model_name"].as_str() {
            Some(m) => m.to_string(),
            None => {
                let models = input["models"].as_object().unwrap();
                assert_eq!(models.len(), 1, "{id}: no model_name and several models");
                models.keys().next().unwrap().clone()
            }
        };
        let mname = mname.as_str();
        let doc = scoped(&input, mname);
        any |= doc != input;
        let snapshot = doc.clone();
        let mut golden = common::read_json(dir.join("../..").join(fx["golden"].as_str().unwrap()));
        common::read_old_spellings(&mut golden);
        let out = desugar_pushdown(&doc, Some(mname)).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert!(
            matches!(out, Cow::Owned(_)),
            "{id}: did not fire with scoped names"
        );
        if let Err(diff) = deep_equal(&out, &golden, "") {
            panic!("{id}: rewritten scoped document differs from the golden at {diff}");
        }
        assert_eq!(doc, snapshot, "{id}: the input was mutated");
    }
    assert!(any, "no fixture has a reference to scope");
}

#[test]
fn scoped_pushdown_preserves_data_source_identifiers() {
    let input =
        common::read_json(common::category_dir("pushdown").join("fixtures/pushdown_l1.esm"));
    let mut doc = scoped(&input, "ISRM");
    let source = doc["models"]["ISRM"]["variables"]["SR_SOA"]["update"]["source"]
        .as_str()
        .unwrap();
    let key = "ISRM.SR_SOA";
    doc["data_sources"][key] = doc["data_sources"][source].clone();
    doc["models"]["ISRM"]["variables"]["SR_SOA"]["update"]["source"] = key.into();
    let out = desugar_pushdown(&doc, Some("ISRM")).unwrap();
    assert!(matches!(out, Cow::Owned(_)));
    assert_eq!(
        out["models"]["ISRM"]["variables"]["SR_SOA"]["update"]["source"],
        key
    );
}

#[test]
fn scoped_pushdown_declines_inline_matrices() {
    let input =
        common::read_json(common::category_dir("pushdown").join("fixtures/pushdown_l1.esm"));
    let mut doc = scoped(&input, "ISRM");
    let cells = doc["index_sets"]["src_cells"]["size"].as_u64().unwrap() as usize;
    let receptors = doc["index_sets"]["rcv_cells"]["size"].as_u64().unwrap() as usize;
    for (name, var) in doc["models"]["ISRM"]["variables"].as_object_mut().unwrap() {
        if name.starts_with("SR_") {
            var.as_object_mut().unwrap().remove("update");
            var["default"] = serde_json::json!(vec![vec![1.0; receptors]; cells]);
        }
    }
    let out = desugar_pushdown(&doc, Some("ISRM")).unwrap();
    assert!(matches!(out, Cow::Borrowed(_)));
}
