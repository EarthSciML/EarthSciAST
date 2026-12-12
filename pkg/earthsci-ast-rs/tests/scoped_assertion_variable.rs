//! An assertion's `variable` may be a SCOPED reference (issue #263).
//!
//! The schema documents `Assertion.variable` as "the local name (e.g. `"O3"`)
//! or a scoped reference relative to this component (e.g. `"subsystem.X"`)",
//! and the same string already resolves as an equation operand. The runner
//! looked the name up in the asserting component's own `variables` only, so a
//! `coords` or `reduce` assertion on a mounted leaf's field errored with
//! `variable 'Leaf.key' is not declared in model 'Host'`, and with two
//! components answering to `Leaf` a pointwise one read the wrong one.
//!
//! The fixtures are shared with the Julia and Python bindings
//! (`tests/conformance/scoped_assertion_variable/`), which pin the same rule.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{AssertionResult, load_path};
use earthsci_ast::{InlineTestOptions, run_inline_tests_with_options};

use crate::common;

fn run(name: &str) -> Vec<AssertionResult> {
    let path = common::repo_fixture("conformance/scoped_assertion_variable/fixtures").join(name);
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    run_inline_tests_with_options(
        &file,
        &InlineTestOptions {
            base_dir: path.parent().map(|p| p.to_path_buf()),
            ..Default::default()
        },
    )
}

/// Every assertion passes, and its actual value is `expected` to `rel`.
fn assert_actuals(results: &[AssertionResult], expected: &[f64]) {
    assert_eq!(results.len(), expected.len(), "{results:?}");
    for (r, want) in results.iter().zip(expected) {
        assert!(
            r.passed,
            "{} (assertion {}): {}",
            r.variable, r.assertion_idx, r.message
        );
        let got = r
            .actual
            .expect("a passing assertion carries its actual value");
        assert!(
            (got - want).abs() <= 1e-4 * want.abs(),
            "{}: {got} vs {want}",
            r.variable
        );
    }
}

#[test]
fn the_leaf_alone_passes() {
    let results = run("leaf.esm");
    assert_actuals(&results, &[(-1.0f64).exp(), 9.0]);
}

/// Both mount forms: a sibling top-level `{ref}` (document-absolute) and the
/// asserting model's own `subsystems` mount (component-relative).
#[test]
fn a_mounted_leaf_is_assertable_by_scoped_name() {
    let e = (-1.0f64).exp();
    for name in ["top_level_mount.esm", "nested_mount.esm"] {
        let results = run(name);
        assert_eq!(
            results
                .iter()
                .map(|r| r.variable.as_str())
                .collect::<Vec<_>>(),
            ["w", "Leaf.u", "Leaf.v", "Leaf.key", "Leaf.key"],
            "{name}: {results:?}"
        );
        assert!(
            results.iter().all(|r| r.model == "Host"),
            "{name}: {results:?}"
        );
        assert_actuals(&results, &[3.0 * e, e, 2.0 * e, 7.0, 9.0]);
    }
}

/// The equation binder reads `Leaf.u` in `Host` as `Host`'s own subsystem when
/// it has one; an assertion must read the same component.
#[test]
fn a_subsystem_shadows_a_top_level_component_of_the_same_name() {
    let results = run("shadowed_mount.esm");
    assert_actuals(&results, &[6.0, 2.0, 1.0, 3.0]);
}

/// THREE levels: the owner path runs two mounts below the root, which a runner
/// that strips only one level of it off the spelling the build keyed the row by
/// cannot address.
#[test]
fn a_leaf_two_mounts_down_is_assertable_by_scoped_name() {
    let e = (-1.0f64).exp();
    let results = run("deep_mount.esm");
    assert_eq!(
        results
            .iter()
            .map(|r| r.variable.as_str())
            .collect::<Vec<_>>(),
        [
            "w",
            "Mid.Leaf.u",
            "Mid.Leaf.v",
            "Mid.Leaf.key",
            "Mid.Leaf.key"
        ],
        "{results:?}"
    );
    assert_actuals(&results, &[3.0 * e, e, 2.0 * e, 7.0, 9.0]);
}

/// Only the WRONG component's field is a build product, so a runner that
/// answers a scoped name from the closest materialized field reports the
/// top-level leaf's `[7, 9, 4]` where the subsystem owns `[5, 10, 15]`.
#[test]
fn a_scoped_field_is_never_read_from_another_component() {
    let results = run("shadowed_dynamic_field.esm");
    assert_actuals(&results, &[15.0, 15.0, 5.0]);
}

#[test]
fn an_array_state_two_mounts_down_keeps_its_derivative() {
    use earthsci_ast::{Compiler, ProblemOptions, Rhs, esm_problem};
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root.esm");
    let mid = dir.path().join("mid.esm");
    let leaf = dir.path().join("leaf.esm");
    let write = |path: &std::path::Path, document: serde_json::Value| {
        std::fs::write(path, document.to_string()).unwrap();
    };
    write(
        &root,
        json!({
            "esm": "2.6.0",
            "metadata": {"name": "Root"},
            "models": {"Host": {"variables": {}, "equations": [],
                "subsystems": {"Mid": {"ref": "./mid.esm"}}}}
        }),
    );
    write(
        &mid,
        json!({
            "esm": "2.6.0",
            "metadata": {"name": "Middle"},
            "models": {"Middle": {"variables": {}, "equations": [],
                "subsystems": {"Deep": {"ref": "./leaf.esm"}}}}
        }),
    );

    let derivative = |arg| json!({"op": "D", "args": [arg], "wrt": "t"});
    let faq = |expr| {
        json!({"op": "faq", "args": [], "output_idx": ["i"],
        "ranges": {"i": {"from": "level"}}, "expr": expr})
    };
    let index = json!({"op": "index", "args": ["u", "i"]});
    for (lhs, rhs) in [
        (derivative(json!("u")), json!("u")),
        (faq(derivative(index.clone())), faq(index)),
    ] {
        write(
            &leaf,
            json!({
                "esm": "2.6.0",
                "metadata": {"name": "Leaf"},
                "index_sets": {"level": {"kind": "interval", "size": 2}},
                "models": {"Leaf": {
                    "variables": {"u": {"type": "unknown", "shape": ["level"], "units": "1", "default": 1.0}},
                    "equations": [{"lhs": lhs, "rhs": rhs}]
                }}
            }),
        );

        for compiler in [Compiler::Native, Compiler::Interpreter] {
            let prob = esm_problem(
                root.as_path(),
                (0.0, 0.5),
                ProblemOptions {
                    compiler: Some(compiler),
                    rhs: Rhs::Always,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(
                prob.state_variable_names(),
                ["Host.Mid.Deep.u[1]", "Host.Mid.Deep.u[2]"],
            );
            let mut rhs = prob.debug_solve_rhs().expect("an array right-hand side");
            assert_eq!(rhs.eval(&[2.0, 3.0], 0.0), &[2.0, 3.0], "{compiler}");
        }
    }
}
