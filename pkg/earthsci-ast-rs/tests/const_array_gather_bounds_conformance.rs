//! Cross-language conformance: an out-of-range const-array gather
//! (esm-spec §4.3.3, CONFORMANCE_SPEC §5.5.5 and §5.40).
//!
//! The shared fixtures live under `tests/conformance/const_array_gather_bounds/`
//! (repo root); the Julia runner (`conformance_const_array_gather_bounds_test.jl`)
//! and the Python runner (`test_const_array_gather_bounds_conformance.py`) gate
//! the same manifest. An `index` whose base is a `const` literal written inline,
//! or an observed defined by one, must fail with `E_TREEWALK_CONSTARRAY_OOB` when
//! any index lies outside its own axis; an in-range control must pass.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::provider::{DataProvider, ProviderError};
use earthsci_ast::{Alg, Compiler, ProblemOptions, SolveOptions, esm_problem, load_string, solve};
use ndarray::{ArrayD, IxDyn};
use std::{collections::HashMap, fs};

use crate::common;

#[test]
fn const_array_gathers_out_of_range_fail_with_the_spec_code() {
    let dir = common::repo_fixture("conformance/const_array_gather_bounds");
    let text = fs::read_to_string(dir.join("manifest.json")).expect("read manifest");
    let manifest: serde_json::Value = serde_json::from_str(&text).expect("parse manifest");
    assert_eq!(
        manifest["category"].as_str(),
        Some("const_array_gather_bounds")
    );
    assert!(
        manifest["bindings_required"]
            .as_array()
            .expect("bindings_required")
            .iter()
            .any(|b| b.as_str() == Some("rust"))
    );

    let rs = &manifest["integrators"]["rust"];
    let opts = SolveOptions {
        alg: Alg::Erk,
        reltol: rs["reltol"].as_f64(),
        abstol: rs["abstol"].as_f64(),
        ..Default::default()
    };

    let fixtures = manifest["fixtures"].as_array().expect("fixtures");
    assert!(fixtures.iter().any(|f| f["outcome"] == "error"));
    assert!(fixtures.iter().any(|f| f["outcome"] == "pass"));
    for fx in fixtures {
        let id = fx["id"].as_str().expect("id");
        let path = dir.join(fx["path"].as_str().expect("path"));
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
        let file = load_string(&text).unwrap_or_else(|e| panic!("{id}: does not load: {e}"));
        // Both compilers, which must agree to the message: `native` resolves
        // the gather at build time and raises the reference evaluator's fault
        // where it raises it.
        let run = |compiler| {
            let results = earthsci_ast::run_inline_tests_with_options(
                &file,
                &earthsci_ast::InlineTestOptions {
                    model_name: fx["model"].as_str().map(str::to_string),
                    solve: opts.clone(),
                    base_dir: Some(dir.clone()),
                    compiler: Some(compiler),
                    ..Default::default()
                },
            );
            assert_eq!(results.len(), 1, "{id}: expected one assertion result");
            results.into_iter().next().expect("one result")
        };
        let r = run(earthsci_ast::Compiler::Interpreter);
        let native = run(earthsci_ast::Compiler::Native);
        assert_eq!(
            (native.passed, &native.message, native.actual),
            (r.passed, &r.message, r.actual),
            "{id}: native and the interpreter disagree"
        );
        match fx["outcome"].as_str().expect("outcome") {
            "pass" => {
                assert!(r.passed, "{id}: must pass, got {}", r.message);
                assert_eq!(
                    r.actual,
                    fx["expected"].as_f64(),
                    "{id}: wrong in-range value"
                );
            }
            "error" => {
                let code = fx["error_code"].as_str().expect("error_code");
                assert!(!r.passed, "{id}: must fail, got actual {:?}", r.actual);
                assert!(
                    r.message.contains(code),
                    "{id}: must report {code}, got actual {:?}: {}",
                    r.actual,
                    r.message
                );
            }
            other => panic!("{id}: unknown outcome {other}"),
        }
    }
}

struct FixedColumn;

impl DataProvider for FixedColumn {
    fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
        Ok(ArrayD::ones(IxDyn(&[4])))
    }
}

#[test]
fn fixed_problem_inputs_get_const_bounds() {
    let path = common::repo_fixture(
        "conformance/const_array_gather_bounds/fixtures/broadcast_parameter_1d_past_end.esm",
    );
    let text = fs::read_to_string(path).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let p = &mut doc["models"]["M"]["variables"]["p"];
    p.as_object_mut().unwrap().remove("default");
    p["update"] = serde_json::json!({
        "kind": "data", "source": "src", "from": {"file_variable": "p"}
    });
    doc["data_sources"] = serde_json::json!({
        "src": {"kind": "static", "source": {"url_template": "unused.parquet"}}
    });
    let file = load_string(&doc.to_string()).expect("fixture loads");
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        for mut opts in [
            ProblemOptions {
                const_arrays: HashMap::from([("M.p".into(), ArrayD::ones(IxDyn(&[4])))]),
                ..Default::default()
            },
            ProblemOptions {
                providers: HashMap::from([(
                    "M.p".into(),
                    Box::new(FixedColumn) as Box<dyn DataProvider>,
                )]),
                ..Default::default()
            },
        ] {
            opts.compiler = Some(compiler);
            let err = esm_problem(&file, (0.0, 1.0), opts)
                .and_then(|problem| solve(&problem, &SolveOptions::default()))
                .expect_err("the fixed array is read beyond its only axis");
            assert!(
                err.to_string().contains("E_TREEWALK_CONSTARRAY_OOB"),
                "{err}"
            );
        }
    }
}

#[test]
fn fixed_problem_input_uses_its_declared_boundary() {
    use earthsci_ast::BoundaryKind;

    let path = common::repo_fixture(
        "conformance/const_array_gather_bounds/fixtures/broadcast_parameter_1d_past_end.esm",
    );
    let file = load_string(&fs::read_to_string(path).unwrap()).unwrap();
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        for (policy, expected) in [(BoundaryKind::Periodic, 10.0), (BoundaryKind::Clamp, 40.0)] {
            let problem = esm_problem(
                &file,
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(compiler),
                    const_arrays: HashMap::from([(
                        "M.p".into(),
                        ArrayD::from_shape_vec(IxDyn(&[4]), vec![10.0, 20.0, 30.0, 40.0]).unwrap(),
                    )]),
                    const_array_boundaries: HashMap::from([("p".into(), vec![policy])]),
                    ..Default::default()
                },
            )
            .unwrap();
            let sol = solve(&problem, &SolveOptions::default()).unwrap();
            let slot = sol
                .state_variable_names
                .iter()
                .position(|name| name.ends_with("u[4]"))
                .unwrap();
            let actual = *sol.state[slot].last().unwrap();
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        }
    }
}
