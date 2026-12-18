//! Cross-language conformance: a SHAPED variable's INLINE ARRAY DATA reaches
//! the run (esm-spec §6.6.2 "Shaped values", §6.3, §11.4
//! state-free-array-observed `ic`).
//!
//! Shared fixtures + Julia-minted goldens live under
//! `tests/conformance/pde_inline_array_overrides/` (repo root); the Julia
//! runner (`conformance_pde_inline_array_overrides_test.jl`) and the Python
//! runner (`test_pde_inline_array_overrides_conformance.py`) gate the same
//! goldens.
//!
//! Before this, a shaped variable's `default` and a test's
//! `parameter_overrides` / `initial_conditions` values were `number`-only in
//! `esm-schema.json`, and an `ic` whose RHS names a state-free array observed
//! was rejected at build. A §6.6 inline test therefore could not supply a
//! SHAPED input at all — which is exactly what a column-physics test replaying
//! a Fortran kernel dump needs, its inputs being columns (θ, q_v, u, v, p, dz,
//! K profiles). Each fixture here is ONE shared component whose regimes are
//! ordinary tests of the same document.
//!
//! The Rust array runtime lowers a shaped parameter's inline column into the
//! `const` observed channel (`simulate_array::lower_inline_array_parameters`),
//! expands an array-valued `initial_conditions` entry into the per-cell `u0`
//! keys (`inline_tests::expand_array_initial_conditions`), and materializes
//! the state-free observeds an `ic` reads (`ArrayCompiled::ic_scope_defs`).
//! This suite pins all three against the reference binding.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Alg, SolveOptions, load_string};
use std::collections::HashMap;
use std::fs;

use crate::common;
use crate::common::tier::{GoldenCheck, Tier};

#[test]
fn array_overrides_match_golden() {
    Tier::open("pde_inline_array_overrides").check_all(&GoldenCheck {
        by_test_id: true,
        ..Default::default()
    });
}

/// The nesting order of §6.6.2, pinned directly rather than through the runner:
/// axis 1 of `shape` is the OUTER JSON array, so `data[i][j]` is the element at
/// `(i, j)`. The fixture's 2x3 slab has unequal extents and pairwise-distinct
/// values, so a column-major read disagrees on every off-diagonal cell instead
/// of coincidentally agreeing.
#[test]
fn rank2_inline_array_is_read_row_major() {
    let dir = common::category_dir("pde_inline_array_overrides");
    let path = dir.join("fixtures/slab_array_overrides_rank2.esm");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let file = load_string(&text).expect("fixture loads");

    let declared = file.models.as_ref().expect("models")["Slab"].variables["kprof"]
        .default
        .as_ref()
        .expect("kprof carries a default");
    let (shape, values) = declared.to_dense().expect("dense inline array");
    assert_eq!(shape, vec![2, 3]);

    let opts = SolveOptions {
        alg: Alg::Erk,
        reltol: Some(1e-12),
        abstol: Some(1e-14),
        saveat: Some(vec![0.0]),
        ..Default::default()
    };
    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .unwrap_or_else(|e| panic!("simulate failed: {e}"));

    // `state_cells` returns (1-based multi-index, row) pairs whether the single-
    // model path kept the bare name or the flattened one qualified it.
    let row_of: HashMap<Vec<i64>, usize> =
        earthsci_ast::state_cells(&sol.state_variable_names, "a", "Slab")
            .into_iter()
            .collect();
    assert_eq!(row_of.len(), 6, "the 2x3 slab must enumerate six cells");
    for i in 0..2usize {
        for j in 0..3usize {
            let cell = vec![i as i64 + 1, j as i64 + 1];
            let row = row_of
                .get(&cell)
                .unwrap_or_else(|| panic!("no state cell a{cell:?}"));
            assert_eq!(
                sol.state[*row][0],
                values[i * 3 + j],
                "cell a{cell:?} read out of row-major order"
            );
        }
    }
}

/// esm-spec §6.6.2: the array MUST match the declared shape after metaparameter
/// folding, and a mismatch is `inline_array_shape_mismatch` — never a silently
/// truncated or broadcast column. The default is edited after load, so this
/// pins the build's half of the check (CONFORMANCE_SPEC §5.28.4).
#[test]
fn inline_array_shape_mismatch_is_a_build_error() {
    let dir = common::category_dir("pde_inline_array_overrides");
    let path = dir.join("fixtures/column_array_overrides.esm");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let mut file = load_string(&text).expect("fixture loads");
    file.models.as_mut().expect("models")["Column"]
        .variables
        .get_mut("theta0")
        .expect("theta0")
        .default = Some(earthsci_ast::InlineValue::Array(vec![
        earthsci_ast::InlineValue::Scalar(1.0),
        earthsci_ast::InlineValue::Scalar(2.0),
    ]));

    let err = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .expect_err("a 2-element column for a lev=4 parameter must be rejected");
    let msg = err.to_string();
    assert_eq!(
        err.code(),
        Some("inline_array_shape_mismatch"),
        "got: {msg}"
    );
    assert!(
        msg.contains("does not match the declared shape") && msg.contains("theta0"),
        "diagnostic must name the shape mismatch and the parameter, got: {msg}"
    );
}

/// CONFORMANCE_SPEC §5.28.4, the manifest's `refusals`: inline array data on an
/// axis sized only at build. `validate()` cannot decide the mismatch and must
/// accept the document; the build must refuse it with the case's `code`, naming
/// the case's variable, and the inline-test runner must report that refusal
/// rather than an actual.
#[test]
fn refusals_are_accepted_by_validate_and_refused_by_the_build() {
    let dir = common::category_dir("pde_inline_array_overrides");
    let manifest = common::tier_manifest("pde_inline_array_overrides");
    let refusals = manifest["refusals"].as_array().expect("refusals");
    assert!(!refusals.is_empty(), "the manifest lists no refusal");
    for case in refusals {
        let id = case["id"].as_str().expect("id");
        let code = case["code"].as_str().expect("code");
        let names = case["names"].as_str().expect("names");
        let path = dir.join(case["path"].as_str().expect("path"));
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
        let file = load_string(&text).unwrap_or_else(|e| panic!("{id}: does not load: {e}"));

        assert_eq!(case["validate"].as_str(), Some("accepts"));
        let report = earthsci_ast::validate(&file);
        assert!(
            report.is_valid,
            "{id}: validate() must accept a mismatch it cannot size at load: {:?}",
            report.structural_errors
        );

        let err =
            earthsci_ast::esm_problem(&file, (0.0, 1.0), earthsci_ast::ProblemOptions::default())
                .expect_err("the build must refuse the mismatch");
        let msg = err.to_string();
        assert_eq!(err.code(), Some(code), "{id}: {msg}");
        assert!(
            msg.contains(names),
            "{id}: the refusal must name '{names}': {msg}"
        );

        let results = earthsci_ast::run_inline_tests_with_options(
            &file,
            &earthsci_ast::InlineTestOptions {
                model_name: case["model"].as_str().map(str::to_string),
                test_filter: case["test_id"].as_str().map(str::to_string),
                base_dir: Some(dir.clone()),
                ..Default::default()
            },
        );
        assert!(!results.is_empty(), "{id}: ran no assertions");
        for r in &results {
            assert!(!r.passed && r.actual.is_none(), "{id}: {r:?}");
            assert!(
                r.message.contains(code) && r.message.contains(names),
                "{id}: the runner must report the refusal: {}",
                r.message
            );
        }
    }
}
