//! Cross-language conformance: esm-spec §6.6.5 inline `reference` scope — the
//! field's DIMENSION NAMES are free variables of the reference (category
//! `pde_inline_reference_dimension_names`).
//!
//! The shared fixture, the declared assertions and the Julia-minted goldens
//! live under `tests/conformance/pde_inline_reference_dimension_names/` (repo
//! root); the Julia runner
//! (`conformance_pde_inline_reference_dimension_names_test.jl`) and the Python
//! runner (`test_pde_inline_reference_dimension_names_conformance.py`) gate the
//! same manifest.
//!
//! The defect it closes: §6.6.5 says an inline `reference` is "an Expression
//! whose free variables are the domain dimension names", but every binding
//! evaluated the reference as ONE build-time array expression and sampled it
//! per cell, so a dimension name mentioned free was unbound
//! (`E_TREEWALK_UNBOUND_NAME: 'x'` here) and authors had to spell every
//! reference as an explicit `aggregate(i from x; …)` gather. For a field shaped
//! over index sets the dimension names are the asserted variable's `shape`
//! entries, bound per cell to the 1-based position along the axis (the index
//! space `coords` reads). The fixture spells one exact decay field through the
//! free-name analytic form, a table lookup by the dimension name, the explicit
//! gather, and a gather that rebinds the dimension name as its own loop symbol
//! (which must NOT be wrapped a second time), plus a reference-free `mean`.

#![cfg(not(target_arch = "wasm32"))]

use crate::common::tier::{Closeness, Declared, GoldenCheck, Tier};

#[test]
fn reference_dimension_names_are_bound_per_cell() {
    Tier::open("pde_inline_reference_dimension_names").check_all(&GoldenCheck {
        golden_variable: true,
        closeness: Closeness::SumBound,
        declared: Declared::SameAssertion,
        ..Default::default()
    });
}

/// CONFORMANCE_SPEC §5.30, the manifest's `refusals`: one fixture per kind of
/// build-time array the clash scope lists (normative). In each, `lev` is both
/// the asserted field's dimension and a build-time array the inline `reference`
/// `index(lev, lev)` mentions free, so the assertion must be refused — it does
/// not pass and has no actual — with an error naming `lev`. A case's `inject`
/// fields reach the run through the runner's caller-supplied overrides, the
/// `p` channel of `esm_problem` that carries a field the caller injects.
#[test]
fn a_reference_dimension_clashing_with_each_build_array_kind_is_refused() {
    let dir = crate::common::category_dir("pde_inline_reference_dimension_names");
    let manifest = crate::common::tier_manifest("pde_inline_reference_dimension_names");
    let refusals = manifest["refusals"].as_array().expect("refusals");
    assert_eq!(refusals.len(), 4, "one refusal per array kind");
    for case in refusals {
        let id = case["id"].as_str().expect("id");
        let names = case["names"].as_str().expect("names");
        let idx = case["assertion_idx"].as_u64().expect("assertion_idx") as usize;
        let path = dir.join(case["path"].as_str().expect("path"));
        let file = earthsci_ast::load_path(&path).unwrap_or_else(|e| panic!("{id}: {e}"));
        let parameter_overrides = case["inject"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                let value = serde_json::from_value(v.clone()).expect("inline value");
                (k.clone(), value)
            })
            .collect();
        let results = earthsci_ast::run_inline_tests_with_options(
            &file,
            &earthsci_ast::InlineTestOptions {
                model_name: case["model"].as_str().map(str::to_string),
                test_filter: case["test_id"].as_str().map(str::to_string),
                base_dir: Some(dir.clone()),
                parameter_overrides,
                ..Default::default()
            },
        );
        let r = results
            .iter()
            .find(|r| r.assertion_idx == idx)
            .unwrap_or_else(|| panic!("{id}: no assertion #{idx} in {results:?}"));
        assert!(
            !r.passed && r.actual.is_none(),
            "{id} ({}): the clash must be refused, got {r:?}",
            case["kind"]
        );
        assert!(
            r.message.contains(&format!("'{names}'")) && r.message.contains("already binds"),
            "{id}: the refusal must be the clash, naming '{names}': {}",
            r.message
        );
    }
}
