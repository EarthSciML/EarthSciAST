//! Conformance harness adapter: the axes of `_var` (Rust binding).
//!
//! Drives `tests/conformance/placeholder_axes/manifest.json` (esm-spec §6.4,
//! "Axes of `_var`" and "Another operator model's intermediate";
//! CONFORMANCE_SPEC §5.64).

use crate::common;
use earthsci_ast::{
    EsmFile, FlattenedSystem, capture_coupling_diagnostics, flatten, load_path, validate,
};
use serde_json::{Value, json};

const CATEGORY: &str = "placeholder_axes";

fn entries<'m>(manifest: &'m Value, key: &str) -> &'m Vec<Value> {
    let entries = manifest[key].as_array().expect("an array");
    assert!(!entries.is_empty(), "`{key}` is empty");
    entries
}

fn text<'m>(entry: &'m Value, key: &str) -> &'m str {
    entry[key].as_str().expect("a string")
}

fn load(entry: &Value) -> Result<EsmFile, String> {
    let path = common::category_dir(CATEGORY).join(text(entry, "path"));
    load_path(path.to_str().expect("fixture path is UTF-8")).map_err(|e| e.to_string())
}

fn flatten_reporting(file: &EsmFile) -> (Result<FlattenedSystem, String>, Vec<String>) {
    let (flat, mut warnings) = capture_coupling_diagnostics(|| flatten(file));
    warnings.retain(|w| w.starts_with("operator_compose_"));
    (flat.map_err(|e| e.to_string()), warnings)
}

#[test]
fn names_shapes_and_warnings() {
    let manifest = common::tier_manifest(CATEGORY);
    assert!(entries(&manifest, "bindings_required").contains(&json!("rust")));
    for case in entries(&manifest, "cases") {
        let id = text(case, "id");
        let file = load(case).unwrap_or_else(|e| panic!("{id}: {e}"));
        let report = validate(&file);
        assert!(report.is_valid, "{id}: {:?}", report.structural_errors);
        let (flat, warnings) = flatten_reporting(&file);
        let flat = flat.unwrap_or_else(|e| panic!("{id}: {e}"));

        let observed: Vec<&String> = flat.observed_variables.keys().collect();
        let mut states: Vec<&String> = flat.state_variables.keys().collect();
        states.retain(|name| !flat.observed_variables.contains_key(*name));
        assert_eq!(json!(states), case["state_variables"], "{id}");
        assert_eq!(json!(observed), case["observed_variables"], "{id}");
        for (name, shape) in case["shapes"].as_object().expect("shapes") {
            let variable = (flat.observed_variables.get(name))
                .or_else(|| flat.state_variables.get(name))
                .unwrap_or_else(|| panic!("{id}: no variable {name}"));
            assert_eq!(&json!(variable.shape), shape, "{id}: {name}");
        }
        let warned: Vec<&str> = warnings
            .iter()
            .filter_map(|w| w.split(':').next())
            .collect();
        assert_eq!(
            warned,
            Vec::from_iter(case["warning"].as_str()),
            "{id}: {warnings:?}"
        );
    }
}

/// A definition is lifted once and referenced: no equation holds the expansion of
/// one, and states with the same axes reference the same definitions.
#[test]
fn references_are_kept() {
    fn walk(e: &Value, ops: &mut Vec<String>, names: &mut Vec<String>) {
        if let Some(op) = e["op"].as_str() {
            ops.push(op.to_string());
            if op == "apply_operator" {
                names.push(text(e, "name").to_string());
            }
        }
        match e {
            Value::Array(items) => items.iter().for_each(|x| walk(x, ops, names)),
            Value::Object(node) => node.values().for_each(|x| walk(x, ops, names)),
            _ => {}
        }
    }
    let read = |e: Value| {
        let (mut ops, mut names) = (Vec::new(), Vec::new());
        walk(&e, &mut ops, &mut names);
        (ops, names)
    };
    let manifest = common::tier_manifest(CATEGORY);
    let mut checked = 0;
    for case in entries(&manifest, "cases") {
        let Some(expected) = case.get("references") else {
            continue;
        };
        checked += 1;
        let id = text(case, "id");
        let flat = flatten_reporting(&load(case).expect(id)).0.expect(id);
        let (held, _) = read(json!(flat.template_registry));
        for op in entries(expected, "only_in_definitions") {
            let op = op.as_str().expect("an operator").to_string();
            assert!(held.contains(&op), "{id}: no definition holds {op}");
            for eq in &flat.equations {
                let (ops, _) = read(json!([eq.lhs, eq.rhs]));
                assert!(!ops.contains(&op), "{id}: {op} in {}", json!(eq));
            }
        }
        let referenced = |name: &Value| {
            let name = name.as_str().expect("a name");
            let eq = flat.equations.iter().find(|eq| {
                let lhs = json!(eq.lhs);
                lhs == name || lhs["args"][0] == name || lhs["expr"]["args"][0]["args"][0] == name
            });
            let eq = eq.unwrap_or_else(|| panic!("{id}: no equation for {name}"));
            read(json!(eq.rhs)).1
        };
        for group in entries(expected, "same_definitions") {
            let group = group.as_array().expect("names");
            let first = referenced(&group[0]);
            assert!(!first.is_empty(), "{id}: no reference for {}", group[0]);
            for other in &group[1..] {
                assert_eq!(referenced(other), first, "{id}: {other}");
            }
        }
    }
    assert!(checked > 0);
}

#[test]
#[cfg(feature = "solve")]
fn values() {
    for case in entries(&common::tier_manifest(CATEGORY), "cases") {
        let id = text(case, "id");
        let file = load(case).unwrap_or_else(|e| panic!("{id}: {e}"));
        let results = earthsci_ast::run_inline_tests(&file, None, &Default::default());
        assert!(!results.is_empty(), "{id}: no result");
        if let Some(r) = results.iter().find(|r| !r.passed) {
            let (index, name) = (r.assertion_idx, &r.variable);
            panic!(
                "{id}: assertion {index} on {name}: {:?} {}",
                r.actual, r.message
            );
        }
    }
}

/// Each column of a copy is what a state with that column alone gets, whatever
/// a reference passes and whatever its definition binds.
#[test]
#[cfg(feature = "solve")]
fn a_lifted_definition_reads_the_column() {
    let op = |op: &str, args: Value| json!({"op": op, "args": args});
    let index = |v: Value, s: Value| json!({"op": "index", "args": [v, s]});
    let over = |l: &str, e: Value| json!({"op": "faq", "args": [], "output_idx": [l], "ranges": {l: {"from": "x"}}, "expr": e});
    let sum = |l: &str, e: Value| json!({"op": "faq", "args": [], "output_idx": [], "ranges": {l: {"from": "x"}}, "expr": e});
    let call = |name: &str, bindings: Value| json!({"op": "apply_operator", "args": [], "name": name, "bindings": bindings});
    let define = |params: Value, body: Value| json!({"params": params, "body": body});
    let operators = json!({
        "tot": define(json!(["f"]), sum("k", index(json!("f"), json!("k")))),
        // Its argument may name its loop, `i`, which is then this one.
        "weighted": define(json!(["f", "s"]),
            sum("i", op("*", json!(["s", index(json!("f"), json!("i"))])))),
        "reversed": define(json!(["f"]),
            over("i", index(json!("f"), op("-", json!([4, "i"]))))),
        "along": define(json!(["f", "axis"]), json!({
            "op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "axis"}},
            "expr": op("*", json!([3.0, index(json!("f"), json!("i"))])),
        })),
        "outer": define(json!(["a"]), op("*", json!([
            "a", call("tot", json!({"f": op("*", json!(["a", 2.0]))}))]))),
        "last": define(json!(["f"]), op("*", json!([7.0, index(json!("f"), json!(3))]))),
    });
    let var_at = |l: &str| index(json!("_var"), json!(l));
    let rules = [
        (
            "an argument that names a loop of the body",
            over(
                "i",
                call("weighted", json!({"f": "_var", "s": var_at("i")})),
            ),
        ),
        (
            "an element of a reference",
            over(
                "i",
                index(call("reversed", json!({"f": "_var"})), json!("i")),
            ),
        ),
        (
            "an index set as an argument",
            call("along", json!({"f": "_var", "axis": "x"})),
        ),
        (
            "a definition that references another",
            call("outer", json!({"a": "_var"})),
        ),
        (
            "a computed array that reads a loop",
            over(
                "i",
                call(
                    "tot",
                    json!({"f": over("j", op("*", json!([var_at("j"), "i"])))}),
                ),
            ),
        ),
        (
            "a reference as a region",
            json!({"op": "makearray", "args": [], "regions": [[[1, 1]], [[2, 3]]],
                "values": [call("last", json!({"f": "_var"})),
                           json!({"op": "faq", "args": [], "output_idx": ["i"],
                                  "ranges": {"i": [2, 3]}, "expr": var_at("i")})]}),
        ),
    ];
    let path = common::category_dir(CATEGORY).join("fixtures/keeps_references.esm");
    let source = std::fs::read_to_string(path).expect("a fixture");
    let source: Value = serde_json::from_str(&source).expect("JSON");
    for (what, rhs) in rules {
        let mut doc = source.clone();
        let adv = &mut doc["models"]["Adv"];
        adv["operators"] = operators.clone();
        adv["variables"] = json!({"q": {"type": "unknown", "units": "1", "shape": ["x"]}});
        adv["equations"] = json!([
            {"lhs": {"op": "D", "args": ["_var"], "wrt": "t"}, "rhs": "q"},
            {"lhs": "q", "rhs": rhs},
        ]);
        // The first column of `n` is `g`.
        let rows = (1..=3).flat_map(|x| {
            ["g", "n"].map(|state| {
                let mut coords = json!({"x": x});
                if state == "n" {
                    coords["bin"] = json!(1);
                }
                json!({"variable": format!("Adv.Chem.{state}.q"), "time": 0.0,
                       "expected": 0.0, "coords": coords})
            })
        });
        doc["models"]["Chem"]["tests"][0]["assertions"] = rows.collect();
        let file = earthsci_ast::load_string(&doc.to_string()).expect(what);
        let results = earthsci_ast::run_inline_tests(&file, None, &Default::default());
        assert_eq!(results.len(), 6, "{what}");
        for pair in results.chunks(2) {
            let (alone, column) = (pair[0].actual, pair[1].actual);
            assert!(
                alone.is_some_and(f64::is_finite),
                "{what}: {}",
                pair[0].message
            );
            assert_eq!(alone, column, "{what}: {}", pair[1].message);
        }
        let flat = flatten(&file).expect(what);
        let copy = flat
            .equations
            .iter()
            .find(|eq| json!(eq.lhs) == "Adv.Chem.n.q");
        let copy = json!(copy.expect(what).rhs).to_string();
        assert!(copy.contains("apply_operator"), "{what}: {copy}");
    }
}

/// An assertion reads the one instance of an intermediate at a cell of an axis
/// that it gained, by its authored name and through a parameter it feeds.
#[test]
#[cfg(feature = "solve")]
fn an_inline_test_reads_an_added_axis() {
    let path = common::category_dir(CATEGORY).join("fixtures/gains_the_axes_of_the_state.esm");
    let text = std::fs::read_to_string(path).expect("a fixture");
    let mut doc: Value = serde_json::from_str(&text).expect("JSON");
    let chem = &mut doc["models"]["Chem"];
    for state in ["g", "p"] {
        let variables = chem["variables"].as_object_mut().expect("variables");
        variables.remove(state);
    }
    let equations = chem["equations"].as_array_mut().expect("equations");
    equations.retain(|eq| eq["lhs"]["args"][0] == "n");
    chem["tests"][0]["assertions"] = ["Adv.flux", "Adv.Chem.n.flux", "Diag.given"]
        .map(|name| {
            json!({"variable": name, "time": 0.0, "expected": 5.0,
                   "coords": {"x": 1, "bin": 2}})
        })
        .into();
    doc["models"]["Diag"] = json!({
        "variables": {
            "given": {"type": "parameter", "units": "1/s", "shape": ["x", "bin"]},
            "seen": {"type": "unknown", "units": "1/s", "shape": ["x", "bin"]},
        },
        "equations": [{"lhs": "seen", "rhs": {"op": "*", "args": [2, "given"]}}],
    });
    let entry = json!({"type": "variable_map", "from": "Adv.flux", "to": "Diag.given",
                       "transform": "identity"});
    (doc["coupling"].as_array_mut().expect("coupling")).push(entry);
    let file = earthsci_ast::load_string(&doc.to_string()).expect("loads");
    let results = earthsci_ast::run_inline_tests(&file, None, &Default::default());
    assert_eq!(results.len(), 3);
    for r in results {
        assert!(r.passed, "{}: {:?} {}", r.variable, r.actual, r.message);
    }
}

#[test]
fn refusals() {
    for refusal in entries(&common::tier_manifest(CATEGORY), "refusals") {
        let (id, code) = (text(refusal, "id"), text(refusal, "code"));
        let message = match load(refusal) {
            Err(message) => message,
            Ok(file) => {
                let found = validate(&file).structural_errors.into_iter();
                let mut found = found.filter(|e| e.code.to_string() == code);
                match found.next() {
                    Some(error) => format!("[{code}] {}", error.message),
                    None => flatten_reporting(&file).0.expect_err(id),
                }
            }
        };
        assert!(message.contains(code), "{id}: {message}");
        for name in entries(refusal, "message_names") {
            let name = name.as_str().expect("a name");
            assert!(message.contains(name), "{id}: {message}");
        }
    }
}
