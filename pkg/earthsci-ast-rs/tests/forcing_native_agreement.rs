//! `native` against `interpreter` on the corpus documents whose right-hand
//! side reads the forcing buffer: data-fed and handler-fed parameters, bound
//! through `ProblemOptions::providers` and read by the tape as forcing loads.
//!
//! Each document is built under both compilers with the same scripted
//! providers and solved over the same output grid; the trajectories must be
//! identical bit for bit, and under `native` every rule must be on the tape.
//! A DISCRETE provider (one with refresh times) segments the solve, so the
//! refresh path is exercised too.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::provider::{DataProvider, ProviderError};
use earthsci_ast::{
    CompileError, Compiler, ProblemInput, ProblemOptions, SimulateError, SolveOptions, esm_problem,
    solve,
};
use ndarray::{ArrayD, IxDyn};
use serde_json::{Value, json};
use std::collections::HashMap;

use crate::common;

/// A provider feeding one variable a deterministic field: once, for a CONST
/// provider (no anchors), or at each anchor, for a DISCRETE one.
struct Scripted {
    shape: Vec<usize>,
    anchors: Vec<f64>,
    base: f64,
}

impl Scripted {
    fn field(&self, t: f64) -> ArrayD<f64> {
        let n: usize = self.shape.iter().product();
        let values: Vec<f64> = (0..n.max(1))
            .map(|i| self.base * (1.0 + 0.25 * i as f64) * (1.0 + t))
            .collect();
        let values = if self.shape.is_empty() {
            values[..1].to_vec()
        } else {
            values[..n].to_vec()
        };
        ArrayD::from_shape_vec(IxDyn(&self.shape), values).expect("scripted field")
    }
}

impl DataProvider for Scripted {
    fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
        Ok(self.field(0.0))
    }
    fn refresh(&mut self, t: f64) -> Result<Option<ArrayD<f64>>, ProviderError> {
        Ok(self.anchors.contains(&t).then(|| self.field(t)))
    }
    fn refresh_times(&self) -> Vec<f64> {
        self.anchors.clone()
    }
}

/// `(key, shape, anchors, base)` per forcing the document reads.
type Feed<'a> = (&'a str, &'a [usize], &'a [f64], f64);

fn solve_under<'a>(
    label: &str,
    input: impl Into<ProblemInput<'a>>,
    compiler: Compiler,
    feeds: &[Feed<'_>],
    u0: &HashMap<String, f64>,
    tspan: (f64, f64),
    saveat: &[f64],
) -> earthsci_ast::Solution {
    let providers: HashMap<String, Box<dyn DataProvider>> = feeds
        .iter()
        .map(|&(key, shape, anchors, base)| {
            (
                key.to_string(),
                Box::new(Scripted {
                    shape: shape.to_vec(),
                    anchors: anchors.to_vec(),
                    base,
                }) as Box<dyn DataProvider>,
            )
        })
        .collect();
    let prob = esm_problem(
        input,
        tspan,
        ProblemOptions {
            compiler: Some(compiler),
            providers,
            u0: u0.clone(),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{label} [{compiler}]: {e}"));
    if compiler == Compiler::Native {
        let report = prob.compiler_report();
        assert_eq!(
            report.n_oracle(),
            0,
            "{label}: every rule is taped under native: {:?}",
            report.rules()
        );
        assert!(report.n_taped() > 0, "{label}");
    }
    solve(
        &prob,
        &SolveOptions {
            saveat: Some(saveat.to_vec()),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{label} [{compiler}] solve: {e}"))
}

fn agree(rel: &str, feeds: &[Feed<'_>], u0: &[(&str, f64)], tspan: (f64, f64), saveat: &[f64]) {
    let path = common::repo_fixture(rel);
    agree_on(rel, path.as_path(), feeds, u0, tspan, saveat);
}

/// [`agree`] on the document `input`, named `rel` in messages.
fn agree_on<'a>(
    rel: &str,
    input: impl Into<ProblemInput<'a>> + Copy,
    feeds: &[Feed<'_>],
    u0: &[(&str, f64)],
    tspan: (f64, f64),
    saveat: &[f64],
) {
    let u0: HashMap<String, f64> = u0.iter().map(|&(k, v)| (k.to_string(), v)).collect();
    let want = solve_under(rel, input, Compiler::Interpreter, feeds, &u0, tspan, saveat);
    let got = solve_under(rel, input, Compiler::Native, feeds, &u0, tspan, saveat);
    assert_eq!(got.state_variable_names, want.state_variable_names, "{rel}");
    assert_eq!(got.time, want.time, "{rel}");
    for (name, (g, w)) in got
        .state_variable_names
        .iter()
        .zip(got.state.iter().zip(&want.state))
    {
        for (k, (a, b)) in g.iter().zip(w).enumerate() {
            assert_eq!(
                a.to_bits(),
                b.to_bits(),
                "{rel}: {name} at t = {}: native {a:e} vs interpreter {b:e}",
                got.time[k]
            );
        }
    }
    assert!(
        earthsci_ast::simulate_array::take_const_array_oob().is_none(),
        "{rel}: no fault"
    );
}

fn cells(var: &str, n: usize, v: f64) -> Vec<(String, f64)> {
    (1..=n)
        .map(|i| (format!("{var}[{i}]"), v * i as f64))
        .collect()
}

fn u0_of(v: &[(String, f64)]) -> Vec<(&str, f64)> {
    v.iter().map(|(k, x)| (k.as_str(), *x)).collect()
}

#[test]
fn a_const_loader_field_agrees() {
    let c = cells("c", 4, 0.1);
    agree(
        "valid/cadence/loader_const_seed.esm",
        &[("bc", &[4], &[], 0.8)],
        &u0_of(&c),
        (0.0, 2.0),
        &[0.5, 1.0, 2.0],
    );
}

#[test]
fn a_temporal_loader_field_refreshes_and_agrees() {
    let c = cells("c", 4, 0.1);
    agree(
        "valid/cadence/loader_temporal_seed.esm",
        &[("bc", &[4], &[0.0, 0.5, 1.5], 0.8)],
        &u0_of(&c),
        (0.0, 2.0),
        &[0.25, 0.5, 1.0, 1.5, 2.0],
    );
}

#[test]
fn a_scalar_loader_field_in_a_subsystem_document_agrees() {
    agree(
        "conformance/subsystem_loader/fixtures/subsystem_loader_ode.esm",
        &[("k", &[], &[], 0.4), ("wind", &[3], &[], 1.5)],
        &[],
        (0.0, 1.0),
        &[0.5, 1.0],
    );
}

#[test]
fn a_handler_fed_scalar_read_by_an_observed_agrees() {
    let u = cells("u", 4, 0.3);
    agree(
        "valid/cadence/observed_leaf_seeds.esm",
        &[("Kdiff", &[], &[0.0, 0.5], 0.9)],
        &u0_of(&u),
        (0.0, 1.0),
        &[0.25, 0.5, 1.0],
    );
}

#[test]
fn photolysis_rates_from_a_loader_agree() {
    agree(
        "valid/reaction_system_only.esm",
        &[
            ("PureChemistry.jO3", &[], &[], 1e-5),
            ("PureChemistry.jNO2", &[], &[], 5e-3),
            ("PureChemistry.jNO3", &[], &[], 2e-3),
            ("PureChemistry.jH2O2", &[], &[], 1e-6),
        ],
        &[],
        (0.0, 10.0),
        &[5.0, 10.0],
    );
}

/// The forcing shapes here name index sets the document never declares, so
/// the build sizes each read from how the equations index it; the DISCRETE
/// field is not in the buffer until the solve's first refresh.
#[test]
fn forcings_sized_from_their_uses_agree() {
    agree(
        "conformance/refresh/fixtures/coupled_refresh_regrid.esm",
        &[
            ("F_src", &[6], &[0.0, 1.0, 2.0], 0.6),
            ("scale_src", &[6], &[], 1.3),
        ],
        &[],
        (0.0, 3.0),
        &[0.5, 1.0, 1.5, 2.0, 3.0],
    );
    agree(
        "conformance/discrete_materialize/fixtures/discrete_materialize_contraction.esm",
        &[("src", &[2], &[0.0, 1.0, 2.0], 0.7)],
        &[],
        (0.0, 3.0),
        &[1.0, 2.0, 3.0],
    );
}

/// The native probe `makearray_region_reads_array_parameter` with the
/// parameters its makearray's region values read fed by providers: the
/// shaped `h`, read at the cell, and the scalar `c`. Each is a forcing load
/// inside a makearray read per cell, which native lowers at the cell.
#[test]
fn makearray_region_values_read_data_fed_parameters() {
    let path =
        common::repo_fixture("fixtures/native_probes/makearray_region_reads_array_parameter.esm");
    let mut doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture")).expect("json");
    doc["data_sources"] =
        json!({"Src": {"kind": "static", "source": {"url_template": "{unused_placeholder}"}}});
    for (name, file_variable) in [("h", "H"), ("c", "C")] {
        doc["models"]["P"]["variables"][name]["update"] =
            json!({"kind": "data", "source": "Src", "from": {"file_variable": file_variable}});
    }
    agree_on(
        "makearray_region_reads_array_parameter (data-fed)",
        &doc,
        &[("h", &[3, 2], &[0.0, 0.5], 0.6), ("c", &[], &[], 1.7)],
        &[],
        (0.0, 1.0),
        &[0.25, 0.5, 1.0],
    );
}

/// A makearray read per cell whose region value reads a forcing input the
/// registry cannot size (its shape names an index set nothing declares, and
/// no equation indexes it to size it from) and the buffer does not hold yet
/// (a DISCRETE provider, sampled at its first refresh): native refuses it with the forcing read's own reason, not the generic
/// "not one number per cell".
#[test]
fn a_makearray_region_reading_an_unsized_forcing_names_the_forcing() {
    let read = json!({"op": "index", "args": [
        {"op": "makearray", "args": [], "regions": [[[1, 1]], [[2, 2]]],
         "values": [{"op": "index", "args": ["x", "k"]}, "G"]},
        "k"
    ]});
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "makearray_region_unsized_forcing"},
        "models": {"M": {
            "variables": {
                "G": {"type": "parameter", "shape": ["site"], "update": {
                    "kind": "schedule", "times": [0.0],
                    "handler": {"handler_id": "forcing_snapshot"}}},
                "x": {"type": "unknown", "shape": ["k"], "default": 1.0}
            },
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [1, 2]},
                        "expr": {"op": "D", "args": [{"op": "index", "args": ["x", "k"]}],
                                 "wrt": "t"}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [1, 2]},
                        "expr": read}
            }]
        }}
    });
    let provider = Scripted {
        shape: vec![2],
        anchors: vec![0.0],
        base: 0.5,
    };
    let got = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            providers: HashMap::from([(
                "M.G".to_string(),
                Box::new(provider) as Box<dyn DataProvider>,
            )]),
            ..Default::default()
        },
    );
    match got {
        Err(SimulateError::Compile(CompileError::CompilerRefusedRule { reason, .. })) => {
            assert!(
                reason.contains("forcing `M.G`") && reason.contains("cannot size"),
                "the forcing read's reason is carried: {reason}"
            );
        }
        other => panic!("native must refuse the unsized forcing read, got {other:?}"),
    }
}
