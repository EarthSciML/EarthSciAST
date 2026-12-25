//! Name-based broadcast in BARE array-level expressions (esm-spec §4.3.4;
//! issue #100).
//!
//! A whole-array equation written without index symbols — `D(dp) ~ w1`,
//! `D(dp) ~ w2 * z1` — aligns its operands by index-set NAME: an operand whose
//! declared `shape` is a SUBSET of the result's broadcasts along the axes it is
//! missing, and axis ORDER does not matter. The oracle for every case here is
//! the explicit `faq` spelling of the same maths, which names the axes
//! and has always been right; the two spellings must agree BIT for BIT, not
//! merely to a tolerance.
//!
//! Before the fix each operand was instead flattened into the result's linear
//! (column-major) layout with the short one zero-padded, which produced
//! plausible, finite, wrong numbers under a clean `validate()`.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Alg, Model, SolveOptions, load_string};
use earthsci_ast::{StructuralErrorCode, validate};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::common;

fn opts() -> SolveOptions {
    SolveOptions {
        alg: Alg::Bdf,
        reltol: Some(1e-12),
        abstol: Some(1e-14),
        ..Default::default()
    }
}

/// Integrate a document from t=0 to t=1, sampling exactly the two endpoints.
fn run(
    file: &earthsci_ast::EsmFile,
) -> Result<earthsci_ast::Solution, earthsci_ast::SimulateError> {
    let mut o = opts();
    o.saveat = Some(vec![0.0, 1.0]);
    earthsci_ast::esm_problem(
        file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            p: HashMap::new().clone(),
            u0: HashMap::new().clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &o))
}

fn read(path: &PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Run one shared fixture's inline §6.6.5 `coords` assertions.
fn run_shared_fixture(name: &str) {
    let path = common::repo_fixture("valid/array_broadcast").join(name);
    let file = load_string(&read(&path)).unwrap_or_else(|e| panic!("{name} does not load: {e}"));

    let report = validate(&file);
    assert!(
        report.is_valid,
        "{name} must validate cleanly: {:?}",
        report.structural_errors
    );

    let results = earthsci_ast::run_inline_tests_with_options(
        &file,
        &earthsci_ast::InlineTestOptions {
            solve: opts(),
            ..Default::default()
        },
    );
    assert!(!results.is_empty(), "{name}: no inline assertions ran");
    for r in &results {
        assert!(
            r.passed,
            "{name}/{}#{} ({} @ t={}): {}",
            r.test_id, r.assertion_idx, r.variable, r.time, r.message
        );
    }
}

#[test]
fn scalar_broadcast_cannot_size_an_undeclared_axis() {
    use earthsci_ast::simulate_array::ArrayCompiled;
    use serde_json::json;

    for (declaration, equations) in [
        (json!({"type": "parameter", "default": 2}), json!([])),
        (
            json!({"type": "unknown"}),
            json!([{"lhs": "value", "rhs": 2}]),
        ),
    ] {
        let mut value = declaration;
        value["shape"] = json!(["missing_cells"]);
        let document = json!({
            "esm": "2.0.0",
            "metadata": {"name": "unsized_broadcast"},
            "models": {"M": {"variables": {"value": value}, "equations": equations}}
        });
        let file = load_string(&document.to_string()).expect("loads");
        let flat = earthsci_ast::flatten(&file).expect("flattens");
        let result = ArrayCompiled::from_flattened(&flat);
        let message = result
            .err()
            .expect("build refuses the unsized grid")
            .to_string();
        assert!(
            message.contains("M.value") && message.contains("missing_cells"),
            "{message}"
        );
    }

    let document = json!({
        "esm": "2.0.0",
        "metadata": {"name": "data_sized_array"},
        "models": {"M": {
            "variables": {"value": {"type": "parameter", "shape": ["cells"], "default": [2, 3]}},
            "equations": []
        }}
    });
    let file = load_string(&document.to_string()).expect("loads with an array default");
    let flat = earthsci_ast::flatten(&file).expect("flattens with an array default");
    assert!(ArrayCompiled::from_flattened(&flat).is_ok());
}

#[test]
fn an_indexed_scalar_broadcast_requires_a_bound_array() {
    use earthsci_ast::simulate_array::ArrayCompiled;
    use serde_json::json;

    let document = json!({
        "esm": "2.0.0",
        "metadata": {"name": "unsized_indexed_broadcast"},
        "models": {"M": {
            "variables": {
                "p": {"type": "parameter", "shape": ["cells"], "default": 2},
                "y": {"type": "unknown", "default": 0}
            },
            "equations": [{
                "lhs": {"op": "D", "args": ["y"], "wrt": "t"},
                "rhs": {"op": "index", "args": ["p", 2]}
            }]
        }}
    });
    let file = load_string(&document.to_string()).expect("loads");
    let flat = earthsci_ast::flatten(&file).expect("flattens");
    let message = ArrayCompiled::from_flattened(&flat)
        .err()
        .expect("indexing the parameter cannot put an array in a scalar slot")
        .to_string();
    assert!(
        message.contains("M.p") && message.contains("cells"),
        "{message}"
    );
}

/// Case A — a rank-1 `[lat]` operand under a rank-3 `[lon,lat,lev]` result
/// replicates along `lon` and `lev`.
#[test]
fn bare_rank_lift_fixture() {
    run_shared_fixture("bare_rank_lift.esm");
}

/// Case B — `[lon,lat] * [lev]`: two operands missing DIFFERENT axes, the case
/// no positional rank-padding convention can express.
#[test]
fn bare_mixed_rank_product_fixture() {
    run_shared_fixture("bare_mixed_rank_product.esm");
}

/// Axis ORDER is immaterial: a `[lat,lon]` operand in a `[lon,lat,lev]` result
/// transposes rather than being reinterpreted.
#[test]
fn bare_axis_permuted_operand_fixture() {
    run_shared_fixture("bare_axis_permuted_operand.esm");
}

/// The same mixed-rank product written with an explicit `broadcast` node —
/// same index sets, same operands, same expected values. Only the spelling
/// differs, and it must not change a single number.
#[test]
fn broadcast_node_mixed_rank_fixture() {
    run_shared_fixture("broadcast_node_mixed_rank.esm");
}

/// An operand carrying an index set the result does not have is a HARD
/// structural error at `validate()` — both shapes are declared, so it is
/// decidable without running anything.
#[test]
fn operand_index_set_absent_from_result_is_a_structural_error() {
    let path =
        common::repo_fixture("invalid/array_broadcast").join("operand_index_set_not_in_result.esm");
    let file =
        load_string(&read(&path)).expect("fixture is schema-valid; only the shapes are wrong");
    let report = validate(&file);

    assert!(!report.is_valid, "unalignable operand must not validate");
    let err = report
        .structural_errors
        .iter()
        .find(|e| matches!(e.code, StructuralErrorCode::ArrayShapeMismatch))
        .expect("expected an array_shape_mismatch structural error");
    assert_eq!(
        err.path,
        "/models/OperandIndexSetNotInResult/equations/0/rhs"
    );
    assert_eq!(err.details["operand"], "z1");
    assert_eq!(err.details["missing_index_set"], "lev");

    // …and the build refuses it too, for a caller that skipped validation.
    let e = run(&file).expect_err("compile must reject the unalignable operand");
    assert!(
        format!("{e}").contains("array_shape_mismatch"),
        "unexpected error: {e}"
    );
}

/// Load a shared fixture with its single equation's RHS replaced.
fn fixture_with_rhs(name: &str, rhs: serde_json::Value) -> earthsci_ast::EsmFile {
    let path = common::repo_fixture("valid/array_broadcast").join(name);
    let mut doc: serde_json::Value = serde_json::from_str(&read(&path)).expect("fixture is JSON");
    let models = doc["models"].as_object_mut().expect("models");
    let model = models.values_mut().next().expect("one model");
    model["equations"][0]["rhs"] = rhs;
    load_string(&doc.to_string()).unwrap_or_else(|e| panic!("{name} (rewritten): {e}"))
}

/// Assert two documents integrate to bit-identical trajectories.
fn assert_same_trajectory(label: &str, a: &earthsci_ast::EsmFile, b: &earthsci_ast::EsmFile) {
    let sa = run(a).unwrap_or_else(|e| panic!("{label} (a): {e}"));
    let sb = run(b).unwrap_or_else(|e| panic!("{label} (b): {e}"));
    assert_eq!(sa.state_variable_names, sb.state_variable_names, "{label}");
    for (slot, name) in sa.state_variable_names.iter().enumerate() {
        for (t, va) in sa.state[slot].iter().enumerate() {
            let vb = sb.state[slot][t];
            assert_eq!(
                va.to_bits(),
                vb.to_bits(),
                "{label}: {name} at sample {t}: {va} vs {vb}"
            );
        }
    }
}

/// `broadcast(fn: F, args)` MEANS `{op: F, args}`, so the two spellings of one
/// array-level expression must align their operands identically and produce
/// bit-identical trajectories (esm-spec §4.3.4).
///
/// Treating `broadcast` as opaque made the implementation narrower than the
/// normative text: the bare form aligned by index-set name while the
/// `broadcast` form silently kept the positional flatten — `w2 * z1` over
/// `[lon,lat,lev]` returned 1100, 2400, 0 instead of 1100, 1200, 1300. That is
/// the exact divergence issue #100 exists to close, reappearing one spelling
/// over.
#[test]
fn broadcast_and_bare_spellings_are_bit_identical() {
    for (fixture, bare, broadcast) in [
        // A rank-1 `[lat]` operand lifted into a `[lon,lat,lev]` result.
        (
            "bare_rank_lift.esm",
            serde_json::json!({"op": "*", "args": ["w1", 1.0]}),
            serde_json::json!({"op": "broadcast", "fn": "*", "args": ["w1", 1.0]}),
        ),
        // Two operands missing DIFFERENT axes — the case no positional
        // convention can express.
        (
            "bare_mixed_rank_product.esm",
            serde_json::json!({"op": "*", "args": ["w2", "z1"]}),
            serde_json::json!({"op": "broadcast", "fn": "*", "args": ["w2", "z1"]}),
        ),
        // A `[lat,lon]` operand that must transpose, not be reinterpreted.
        (
            "bare_axis_permuted_operand.esm",
            serde_json::json!({"op": "*", "args": ["wT", 1.0]}),
            serde_json::json!({"op": "broadcast", "fn": "*", "args": ["wT", 1.0]}),
        ),
    ] {
        assert_same_trajectory(
            fixture,
            &fixture_with_rhs(fixture, bare),
            &fixture_with_rhs(fixture, broadcast),
        );
    }
}

/// The unalignable-operand rejection reaches through a `broadcast` too — the
/// checker and the builder must not disagree with the bare spelling about
/// whether a document is well-formed.
#[test]
fn broadcast_spelled_unalignable_operand_is_rejected() {
    let path =
        common::repo_fixture("invalid/array_broadcast").join("operand_index_set_not_in_result.esm");
    let mut doc: serde_json::Value = serde_json::from_str(&read(&path)).expect("fixture is JSON");
    let models = doc["models"].as_object_mut().expect("models");
    let model = models.values_mut().next().expect("one model");
    model["equations"][0]["rhs"] =
        serde_json::json!({"op": "broadcast", "fn": "*", "args": ["z1", 1.0]});
    let file = load_string(&doc.to_string()).expect("still schema-valid");

    let report = validate(&file);
    assert!(
        report
            .structural_errors
            .iter()
            .any(|e| matches!(e.code, StructuralErrorCode::ArrayShapeMismatch)),
        "a `broadcast`-spelled unalignable operand must be reported too: {:?}",
        report.structural_errors
    );
    let e = run(&file).expect_err("compile must reject it as well");
    assert!(
        format!("{e}").contains("array_shape_mismatch"),
        "unexpected error: {e}"
    );
}

/// The BARE spelling and the explicit `faq` spelling of the same maths
/// must agree BIT for BIT — the aggregate form is the correctness oracle,
/// because its axes are named by the author and were never inferred.
#[test]
fn bare_and_aggregate_spellings_are_bit_identical() {
    for (fixture, aggregate_rhs) in [
        // sum_{i,j,k} w1[j]
        ("bare_rank_lift.esm", r#"{"op":"index","args":["w1","j"]}"#),
        // sum_{i,j,k} w2[i,j] * z1[k]
        (
            "bare_mixed_rank_product.esm",
            r#"{"op":"*","args":[{"op":"index","args":["w2","i","j"]},
                                 {"op":"index","args":["z1","k"]}]}"#,
        ),
        // sum_{i,j,k} wT[j,i]
        (
            "bare_axis_permuted_operand.esm",
            r#"{"op":"index","args":["wT","j","i"]}"#,
        ),
    ] {
        let path = common::repo_fixture("valid/array_broadcast").join(fixture);
        let text = read(&path);
        let bare = load_string(&text).unwrap_or_else(|e| panic!("{fixture}: {e}"));

        // Rewrite the single equation's RHS into the equivalent full-map
        // `faq` over every axis — a reduction over nothing, so the two
        // documents describe the same function.
        let mut doc: serde_json::Value = serde_json::from_str(&text).expect("fixture is JSON");
        let models = doc["models"].as_object_mut().expect("models");
        let model = models.values_mut().next().expect("one model");
        model["equations"][0]["rhs"] = serde_json::json!({
            "op": "faq",
            "args": [],
            "output_idx": ["i", "j", "k"],
            "ranges": {
                "i": {"from": "lon"}, "j": {"from": "lat"}, "k": {"from": "lev"}
            },
            "expr": serde_json::from_str::<serde_json::Value>(aggregate_rhs).unwrap(),
        });
        let agg =
            load_string(&doc.to_string()).unwrap_or_else(|e| panic!("{fixture} (aggregate): {e}"));

        let a = run(&bare).unwrap_or_else(|e| panic!("{fixture} (bare): {e}"));
        let b = run(&agg).unwrap_or_else(|e| panic!("{fixture} (aggregate): {e}"));

        assert_eq!(a.state_variable_names, b.state_variable_names, "{fixture}");
        for (slot, name) in a.state_variable_names.iter().enumerate() {
            for (t, ta) in a.state[slot].iter().enumerate() {
                let tb = b.state[slot][t];
                assert_eq!(
                    ta.to_bits(),
                    tb.to_bits(),
                    "{fixture}: {name} at sample {t}: bare {ta} vs aggregate {tb}"
                );
            }
        }
    }
}

/// The ANONYMOUS-shape fallback is untouched: `broadcast(+, a, reshape(b,[1,3]))`
/// keeps the positional, trailing-singleton convention of esm-spec §4.3.4,
/// because a `reshape` result names no index sets to align by.
#[test]
fn anonymous_shapes_keep_positional_broadcast() {
    let path = common::repo_tests_dir().join("fixtures/faq/14_broadcast_elementwise.esm");
    let file = load_string(&read(&path)).expect("fixture loads");
    let ics: HashMap<String, f64> = [
        ("a[1]", 1.0),
        ("a[2]", 2.0),
        ("a[3]", 3.0),
        ("b[1]", 100.0),
        ("b[2]", 200.0),
        ("b[3]", 300.0),
        ("corner", 0.0),
        ("middle", 0.0),
        ("far", 0.0),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let mut o = opts();
    o.saveat = Some(vec![0.0, 1.0]);
    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            p: HashMap::new().clone(),
            u0: ics.clone(),
            rhs: earthsci_ast::Rhs::Always,
            // The tape has no wholesale lowering for `reshape`, so `native`
            // refuses this fixture by NAME (API_SPEC §5.8). What is pinned
            // here is the positional broadcast, and that is the reference
            // evaluator's answer to give.
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &o))
    .expect("positional broadcast still simulates");

    // result[i, j] = a[i] + b[j] with a = [1,2,3], b = [100,200,300].
    for (name, want) in [("corner", 101.0), ("middle", 302.0), ("far", 203.0)] {
        // See `Solution::index_of`: either spelling resolves.
        let slot = sol
            .index_of(name)
            .unwrap_or_else(|| panic!("no state {name} in {:?}", sol.state_variable_names));
        let got = sol.state[slot][sol.state[slot].len() - 1];
        assert!(
            (got - want).abs() < 1e-9,
            "{name}: expected {want}, got {got}"
        );
    }
}

/// A declared array-shaped OBSERVED is governed by the same rule: its body is a
/// bare array-level expression over the axes its own `shape` declares, so a
/// mixed-rank product must broadcast by name there too rather than be
/// materialized by the positional wholesale broadcast.
#[test]
fn array_shaped_observed_broadcasts_by_name() {
    let path = common::repo_fixture("valid/array_broadcast").join("bare_mixed_rank_product.esm");
    let mut doc: serde_json::Value = serde_json::from_str(&read(&path)).expect("fixture is JSON");
    let models = doc["models"].as_object_mut().expect("models");
    let model = models.values_mut().next().expect("one model");

    // Hoist `w2 * z1` into a declared [lon,lat,lev] observed and drive `dp`
    // from that instead. The trajectory must not change. From esm 1.0.0 the
    // observed is declared `unknown` and DEFINED by a bare-variable-LHS
    // equation (esm-spec §6.3.1).
    model["variables"]["p3"] = serde_json::json!({
        "type": "unknown",
        "units": "1",
        "shape": ["lon", "lat", "lev"]
    });
    model["equations"]
        .as_array_mut()
        .expect("equations")
        .push(serde_json::json!({
            "lhs": "p3",
            "rhs": {"op": "*", "args": ["w2", "z1"]}
        }));
    model["equations"][0]["rhs"] = serde_json::json!("p3");

    let hoisted = load_string(&doc.to_string()).expect("hoisted document loads");
    let direct = load_string(&read(&path)).expect("fixture loads");

    let a = run(&direct).expect("direct");
    let b = run(&hoisted).expect("hoisted through an array observed");
    for (slot, name) in a.state_variable_names.iter().enumerate() {
        for (t, ta) in a.state[slot].iter().enumerate() {
            let tb = b.state[slot][t];
            assert_eq!(
                ta.to_bits(),
                tb.to_bits(),
                "{name} at sample {t}: inline {ta} vs observed {tb}"
            );
        }
    }
}

/// Every shared fixture is a single-model document whose FIRST equation is the
/// bare array-level form the rule governs — a guard against the fixtures
/// drifting into a shape that no longer exercises it. (Its remaining equations
/// are the definitions of the observed operands, which esm 1.0.0 moved out of
/// `variables[..].expression` and into `equations`.)
#[test]
fn shared_fixtures_are_bare_array_level_equations() {
    for name in [
        "bare_rank_lift.esm",
        "bare_mixed_rank_product.esm",
        "bare_axis_permuted_operand.esm",
        "broadcast_node_mixed_rank.esm",
    ] {
        let path = common::repo_fixture("valid/array_broadcast").join(name);
        let file = load_string(&read(&path)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let models = file.models.as_ref().expect("models");
        assert_eq!(models.len(), 1, "{name}");
        let model: &Model = models.values().next().unwrap();
        assert!(!model.equations.is_empty(), "{name}");
        // A bare `D(dp)` LHS: no `index`, no `faq` — the whole array.
        let earthsci_ast::Expr::Operator(lhs) = &model.equations[0].lhs else {
            panic!("{name}: LHS is not an operator")
        };
        assert_eq!(lhs.op, "D", "{name}");
        assert!(
            matches!(lhs.args.first(), Some(earthsci_ast::Expr::Variable(v)) if v == "dp"),
            "{name}: LHS must be a bare whole-array D(dp)"
        );
    }
}

/// An undeclared result takes the UNION of its operands' index sets (esm-spec
/// §4.3.4), and an operand declared without a `shape` has the index sets its
/// definition spans — here a `faq` over `lat`, whole (`w`) or nested
/// (`v = k * faq`). A `faq` that is itself an operand of the result
/// (`zi = k * faq + c`) is placed by its index sets too, which range
/// resolution would otherwise erase. With `c` over `lon`, `w + c` spans
/// `[lat, lon]`, so its
/// cells exist for an element-name assertion, and a declared `[lat, lon]` or
/// `[lon, lat]` result places `w` and `v` on `lat` by name. The extents
/// differ, so a positional reading cannot pass by accident.
#[test]
fn undeclared_operand_and_result_span_the_union() {
    let faq = serde_json::json!({
        "op": "faq", "args": [], "output_idx": ["i"],
        "ranges": {"i": {"from": "lat"}},
        "expr": {"op": "index", "args": ["q", "i"]}
    });
    let unknown = |shape: Option<[&str; 2]>| match shape {
        Some(s) => serde_json::json!({"type": "unknown", "units": "1", "shape": s}),
        None => serde_json::json!({"type": "unknown", "units": "1"}),
    };
    let (q, c) = ([5.0, 8.0], [3.0, 10.0, 20.0]);
    let mut assertions = Vec::new();
    for i in 1..=2 {
        for j in 1..=3 {
            let (sum, scaled) = (q[i - 1] + c[j - 1], 2.0 * q[i - 1] + c[j - 1]);
            assertions.push(
                serde_json::json!({"variable": format!("zw[{i},{j}]"), "time": 0, "expected": sum}),
            );
            assertions.push(serde_json::json!({"variable": format!("zv[{i},{j}]"), "time": 0, "expected": scaled}));
            assertions.push(serde_json::json!({"variable": format!("zi[{i},{j}]"), "time": 0, "expected": scaled}));
            assertions.push(serde_json::json!({"variable": "zd", "time": 0, "expected": scaled, "coords": {"lat": i, "lon": j}}));
            assertions.push(serde_json::json!({"variable": "zt", "time": 0, "expected": sum, "coords": {"lon": j, "lat": i}}));
        }
    }
    let doc = serde_json::json!({
        "esm": "2.3.0",
        "metadata": {"name": "Union"},
        "index_sets": {"lat": {"kind": "interval", "size": 2}, "lon": {"kind": "interval", "size": 3}},
        "models": {"Union": {
            "variables": {
                "q": {"type": "parameter", "units": "1", "shape": ["lat"], "default": q},
                "c": {"type": "parameter", "units": "1", "shape": ["lon"], "default": c},
                "k": {"type": "parameter", "units": "1", "default": 2},
                "w": unknown(None), "v": unknown(None), "zw": unknown(None), "zv": unknown(None),
                "zi": unknown(None),
                "zd": unknown(Some(["lat", "lon"])), "zt": unknown(Some(["lon", "lat"]))
            },
            "equations": [
                {"lhs": "w", "rhs": faq},
                {"lhs": "v", "rhs": {"op": "*", "args": ["k", faq]}},
                {"lhs": "zw", "rhs": {"op": "+", "args": ["w", "c"]}},
                {"lhs": "zv", "rhs": {"op": "+", "args": ["v", "c"]}},
                {"lhs": "zi", "rhs": {"op": "+", "args": [{"op": "*", "args": ["k", faq]}, "c"]}},
                {"lhs": "zd", "rhs": {"op": "+", "args": ["v", "c"]}},
                {"lhs": "zt", "rhs": {"op": "+", "args": ["w", "c"]}}
            ],
            "tests": [{"id": "union", "time_span": {"start": 0, "end": 1}, "assertions": assertions}]
        }}
    });
    let file = load_string(&doc.to_string()).expect("document loads");
    for compiler in [
        earthsci_ast::Compiler::Interpreter,
        earthsci_ast::Compiler::Native,
    ] {
        let results = earthsci_ast::run_inline_tests_with_options(
            &file,
            &earthsci_ast::InlineTestOptions {
                solve: opts(),
                compiler: Some(compiler),
                ..Default::default()
            },
        );
        assert_eq!(results.len(), 30, "{compiler:?}");
        for r in &results {
            assert!(r.passed, "{compiler:?} {}: {}", r.variable, r.message);
        }
    }
}

/// An array argument in another order than its target, beside an array the
/// definition computes. Python's interpreter cannot run the form, so it is not
/// in the shared `broadcast_alignment` tier.
#[test]
fn an_argument_beside_a_definitions_own_array_is_placed_by_name() {
    use serde_json::json;

    let table = |out: [&str; 2]| {
        json!({"op": "faq", "args": [], "output_idx": out,
            "ranges": {"k": {"from": "lev"}, "s": {"from": "sp"}},
            "expr": {"op": "+", "args": [{"op": "*", "args": [10, "k"]}, "s"]}})
    };
    let assertions: Vec<_> = (1..=3)
        .flat_map(|k| (1..=2).map(move |s| (k, s)))
        .map(|(k, s)| {
            json!({"variable": format!("x[{k},{s}]"), "time": 0, "expected": 2 * (10 * k + s)})
        })
        .collect();
    let document = json!({
        "esm": "2.6.0",
        "metadata": {"name": "argument_beside_table"},
        "index_sets": {"lev": {"kind": "interval", "size": 3}, "sp": {"kind": "interval", "size": 2}},
        "models": {"M": {
            "variables": {
                "w": {"type": "unknown", "shape": ["sp", "lev"]},
                "x": {"type": "unknown", "shape": ["lev", "sp"]},
                "q": {"type": "unknown", "default": 0}
            },
            "operators": {"plus": {"params": ["v"], "body":
                {"op": "+", "args": ["v", table(["k", "s"])]}}},
            "equations": [
                {"lhs": "w", "rhs": table(["s", "k"])},
                {"lhs": "x", "rhs": {"op": "apply_operator", "args": [], "name": "plus",
                    "bindings": {"v": "w"}}},
                {"lhs": {"op": "D", "args": ["q"], "wrt": "t"}, "rhs": 0}
            ],
            "tests": [{"id": "t", "time_span": {"start": 0, "end": 1}, "assertions": assertions}]
        }}
    });
    let file = load_string(&document.to_string()).expect("loads");
    for compiler in [
        earthsci_ast::Compiler::Native,
        earthsci_ast::Compiler::Interpreter,
    ] {
        let options = earthsci_ast::InlineTestOptions {
            solve: opts(),
            compiler: Some(compiler),
            ..Default::default()
        };
        let results = earthsci_ast::run_inline_tests_with_options(&file, &options);
        assert_eq!(results.len(), 6);
        for r in &results {
            assert!(r.passed, "{compiler}: {}: {}", r.variable, r.message);
        }
    }
}

/// The refusal of a repeated output index names the variable as the document
/// writes it.
#[test]
fn a_repeated_output_index_names_the_variable() {
    let file = load_string(include_str!(
        "../../../tests/conformance/declared_shape_cover/fixtures/definition_repeated_symbol.esm"
    ))
    .expect("loads");
    let error = earthsci_ast::flatten(&file)
        .expect_err("a repeated symbol is refused")
        .to_string();
    assert!(
        error.contains("the equation of DefinitionRepeatedSymbol.h: output_idx [g, g]"),
        "{error}"
    );
}

/// A chain of definitions that each apply the next twice has `2^depth` paths
/// to its last body; flatten reads each definition once. `value` is the body of
/// the last one, `binding` what each binds to the next one's parameter.
fn doubling_chain(value: serde_json::Value, binding: serde_json::Value) -> earthsci_ast::EsmFile {
    use serde_json::json;
    const DEPTH: usize = 63;
    let apply = |k: usize, x: &serde_json::Value| json!({"op": "apply_operator", "args": [], "name": format!("s{k}"), "bindings": {"x": x}});
    let mut operators = serde_json::Map::new();
    for k in 1..DEPTH {
        let next = apply(k + 1, &binding);
        let body = json!({"op": "+", "args": [next, next]});
        operators.insert(format!("s{k}"), json!({"params": ["x"], "body": body}));
    }
    operators.insert(format!("s{DEPTH}"), json!({"params": ["x"], "body": value}));
    let doc = json!({
        "esm": "2.5.0", "metadata": {"name": "Chain"},
        "index_sets": {"i": {"kind": "interval", "size": 3}},
        "models": {"M": {
            "operators": operators,
            "variables": {"u": {"type": "unknown", "units": "1", "shape": ["i"], "default": 1.0}},
            "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": apply(1, &json!("u"))}]
        }}
    });
    load_string(&doc.to_string()).expect("loads")
}

/// `flatten` of `file` in a thread of its own, or a failure after a minute.
fn flatten_within_a_minute(file: earthsci_ast::EsmFile) -> Result<(), String> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            let _ = send.send(
                earthsci_ast::flatten(&file)
                    .map(drop)
                    .map_err(|e| e.to_string()),
            );
        })
        .expect("a thread");
    receive
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("flatten ends within a minute")
}

#[test]
fn a_doubling_chain_of_definitions_is_read_once_each() {
    use serde_json::json;
    let sum = json!({"op": "+", "args": ["x", 1.0]});
    for binding in [json!("x"), json!({"op": "*", "args": ["x", 0.5]})] {
        flatten_within_a_minute(doubling_chain(sum.clone(), binding)).expect("covers");
    }
}

/// Two elements in the last definition of the chain are still found.
#[test]
fn a_mismatch_at_the_end_of_a_doubling_chain_is_refused() {
    use serde_json::json;
    let short = json!({"op": "+", "args": ["x", {"op": "const", "args": [], "value": [1.0, 2.0]}]});
    let error = flatten_within_a_minute(doubling_chain(short, json!("x")))
        .expect_err("two elements over three");
    assert!(error.contains("array_shape_mismatch"), "{error}");
}

/// The inline tests of a model with `u` over four elements, its initial value
/// 0.5 unless `equation` gives another, on both compilers.
fn results_over_four(
    operators: serde_json::Value,
    equation: serde_json::Value,
    expected: f64,
) -> Vec<(earthsci_ast::Compiler, bool, String)> {
    use serde_json::json;
    let unknown = |default: serde_json::Value| json!({"type": "unknown", "units": "1", "shape": ["i"], "default": default});
    let tendency = |v: &str| json!({"op": "D", "args": [v], "wrt": "t"});
    let mut equations = vec![
        json!({"lhs": tendency("s"), "rhs": 0.0}),
        json!({"lhs": {"op": "ic", "args": ["s"]}, "rhs": 1.0}),
    ];
    if equation["lhs"] != tendency("u") {
        equations.push(json!({"lhs": tendency("u"), "rhs": 0.0}));
    }
    if equation["lhs"] == json!("h") {
        equations.push(json!({"lhs": {"op": "ic", "args": ["u"]}, "rhs": "h"}));
    }
    equations.push(equation);
    let doc = json!({
        "esm": "2.6.0", "metadata": {"name": "Four"},
        "index_sets": {"i": {"kind": "interval", "size": 4}},
        "models": {"M": {
            "operators": operators,
            "variables": {"u": unknown(json!(0.5)), "h": {"type": "unknown", "units": "1", "shape": ["i"]},
                "s": {"type": "unknown", "units": "1"}, "g": {"type": "parameter", "units": "1", "default": 1.0},
                "p": {"type": "parameter", "units": "1", "shape": ["i"], "default": 2.0}},
            "equations": equations,
            "tests": [{"id": "t", "time_span": {"start": 0, "end": 1}, "tolerance": {"rel": 1e-9},
                "assertions": [{"variable": "u[4]", "time": 0.0, "expected": expected}]}]
        }}
    });
    let mut doc = doc;
    if !doc.to_string().contains("\"lhs\":\"h\"") {
        let variables = doc["models"]["M"]["variables"].as_object_mut();
        variables.expect("an object").remove("h");
    }
    let file = load_string(&doc.to_string()).expect("loads");
    [
        earthsci_ast::Compiler::Interpreter,
        earthsci_ast::Compiler::Native,
    ]
    .into_iter()
    .map(|compiler| {
        let options = earthsci_ast::InlineTestOptions {
            solve: opts(),
            compiler: Some(compiler),
            ..Default::default()
        };
        let results = earthsci_ast::run_inline_tests_with_options(&file, &options);
        assert_eq!(results.len(), 1);
        (compiler, results[0].passed, results[0].message.clone())
    })
    .collect()
}

/// A literal array bound to a parameter that the definition reads as a value
/// has no index sets to say which element a cell reads (esm-spec §9.6.11).
/// It is refused wherever the application stands.
#[test]
fn a_literal_argument_read_as_a_value_is_refused_in_every_position() {
    use serde_json::json;
    let literal = |value: serde_json::Value| json!({"op": "const", "args": [], "value": value});
    let apply = |name: &str, bindings: serde_json::Value| json!({"op": "apply_operator", "args": [], "name": name, "bindings": bindings});
    let operators = json!({
        "twice": {"params": ["x"], "body": {"op": "*", "args": [2, "x"]}},
        "profile": {"params": [], "body": literal(json!([1, 2, 3, 4]))},
        "inner": {"params": [], "body": apply("twice", json!({"x": literal(json!([1, 2, 3, 4]))}))}
    });
    for applied in [
        apply("twice", json!({"x": literal(json!([7]))})),
        apply("twice", json!({"x": literal(json!([1, 2, 3, 4]))})),
        // What a definition computes is an argument like any other.
        apply("twice", json!({"x": apply("profile", json!({}))})),
        apply("inner", json!({})),
    ] {
        let of = |op: &str, v: &str| json!({"op": op, "args": [v]});
        for equation in [
            json!({"lhs": "h", "rhs": applied}),
            json!({"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": applied}),
            json!({"lhs": of("ic", "u"), "rhs": applied}),
            json!({"lhs": of("ic", "u"), "rhs": {"op": "*", "args": [of("ic", "s"), applied]}}),
        ] {
            for (compiler, _, message) in
                results_over_four(operators.clone(), equation.clone(), 8.0)
            {
                assert!(
                    message.contains("array_shape_mismatch") && message.contains("anonymous array"),
                    "{compiler}: {equation}: {message}"
                );
            }
        }
    }
}

/// An explicit initial condition that chooses between a literal array and a
/// number is evaluated once as one array, so the literal stays as written.
#[test]
fn an_initial_condition_chooses_between_a_literal_and_a_number() {
    use serde_json::json;
    let literal = json!({"op": "const", "args": [], "value": [1, 2, 3, 4]});
    for (op, expected) in [(">", 8.0), ("<", 0.0)] {
        let chosen = json!({"op": "ifelse", "args": [{"op": op, "args": ["g", 0]}, literal, 0]});
        let equation =
            json!({"lhs": {"op": "ic", "args": ["u"]}, "rhs": {"op": "*", "args": [2, chosen]}});
        for (compiler, passed, message) in results_over_four(json!({}), equation, expected) {
            assert!(passed, "{compiler}: {message}");
        }
    }
}

/// Beside an elementwise application, or in its definition's body, an array
/// without named axes still needs the result's extents or one element (esm-spec
/// §4.3.4 rule 2).
#[test]
fn a_short_operand_of_an_elementwise_application_is_refused() {
    use serde_json::json;
    let short = json!({"op": "const", "args": [], "value": [1, 2, 3]});
    let apply = |name: &str| json!({"op": "apply_operator", "args": [], "name": name, "bindings": {"x": "p"}});
    let operators = json!({
        "twice": {"params": ["x"], "body": {"op": "*", "args": [2, "x"]}},
        "scaled": {"params": ["x"], "body": {"op": "*", "args": ["x", short]}}
    });
    for rhs in [
        json!({"op": "+", "args": [apply("twice"), short]}),
        apply("scaled"),
    ] {
        for equation in [
            json!({"lhs": "h", "rhs": rhs}),
            json!({"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": rhs}),
            json!({"lhs": {"op": "ic", "args": ["u"]}, "rhs": rhs}),
        ] {
            for (compiler, _, message) in
                results_over_four(operators.clone(), equation.clone(), 0.0)
            {
                assert!(
                    message.contains("array_shape_mismatch"),
                    "{compiler}: {equation}: {message}"
                );
            }
        }
    }
}
