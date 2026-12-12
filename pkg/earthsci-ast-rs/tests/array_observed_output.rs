//! An ARRAY-shaped observed reaches the output, labeled.
//!
//! `derive_output_plan` inverts a flat, column-major solver state into
//! dimension-labeled, row-major output arrays with CF coordinates — but it can
//! only grid a variable the runner put a SLOT there for, and the array runtime
//! used to expose scalar observeds only. A gridded observed (an emissions or
//! flux field) was therefore unwritable and undiffable: it left no trace in a
//! `Solution`, and asking the plan for it could only ever raise
//! `OutputError::UnknownObserved`.
//!
//! These tests pin both halves of the seam that closes that:
//! `SolveOptions::output_observed` making the runner append the field as cell
//! rows, and `derive_output_plan` gridding those rows onto the same emergent
//! grid as the state they were computed from.
//!
//! **Every expected value is an oracle over the solution's OWN state rows**,
//! never a recorded number. The fixture's observed is
//! `flux[i,j] = k * c[i,j] * (i + 10*j)`: a weight distinct in every cell and
//! asymmetric across the two axes. A plan that transposed lon against lat, or
//! walked the flat cells row-major instead of column-major, permutes those
//! weights and the comparison fails — which a uniform field, or a golden array
//! compared against itself, would both hide.

#![cfg(feature = "solve")]

use std::collections::HashMap;
use std::path::Path;

use earthsci_ast::{
    EsmFile, OutputError, ProblemInput, ProblemOptions, SolveOptions, derive_output_plan,
    esm_problem, load_string, solve,
};

const GRID: &str = "tests/fixtures/output/array_observed_grid.esm";
/// A pure-SCALAR document whose `total_rate` is an observed of two states.
const SCALAR: &str = "../../tests/valid/full_model_specification.esm";

const N_LON: usize = 3;
const N_LAT: usize = 2;
/// The fixture's `k` default.
const K: f64 = 0.001;
/// The fixture's single model. Every row and every planned variable carries
/// it: `EsmProblem` presents ONE spelling for a document however it was built
/// (see `Solution::index_of`), and it is the qualified one the
/// `output_derivation` goldens already use (`Grid.c`, `Mix.col`).
const NS: &str = "Grid";

#[test]
fn a_grid_input_feeds_each_cell_of_a_scalar_observed_chain() {
    let document = serde_json::json!({
        "esm": "2.2.0",
        "metadata": {"name": "CoupledObservedChain"},
        "index_sets": {
            "i": {"kind": "interval", "size": 2},
            "j": {"kind": "interval", "size": 2}
        },
        "models": {
            "Source": {
                "variables": {
                    "grid": {"type": "parameter", "shape": ["i", "j"],
                             "default": [[300, 301], [302, 303]]},
                    "exported": {"type": "unknown", "shape": ["i", "j"]}
                },
                "equations": [{"lhs": "exported", "rhs": "grid"}]
            },
            "Chain": {
                "variables": {
                    "input": {"type": "parameter", "default": 0},
                    "scaled": {"type": "unknown"},
                    "output": {"type": "unknown"},
                    "scalar": {"type": "unknown"}
                },
                "equations": [
                    {"lhs": "scaled", "rhs": {"op": "*", "args": [2, "input"]}},
                    {"lhs": "output", "rhs": {"op": "+", "args": ["scaled", 1]}},
                    {"lhs": "scalar", "rhs": 2}
                ]
            }
        },
        "coupling": [{"type": "variable_map", "from": "Source.exported", "to": "Chain.input",
                       "transform": "param_to_var"}]
    });
    let file = load_string(&document.to_string()).unwrap();
    let flattened = earthsci_ast::flatten(&file).unwrap();
    let axes = flattened.observed_named_axes();
    assert_eq!(axes["Source.exported"], ["i", "j"]);
    assert_eq!(axes["Chain.scaled"], ["i", "j"]);
    assert_eq!(axes["Chain.output"], ["i", "j"]);
    assert!(flattened.observed_variables["Chain.output"].shape.is_none());
    assert!(!axes.contains_key("Chain.scalar"));
    for compiler in [
        earthsci_ast::Compiler::Native,
        earthsci_ast::Compiler::Interpreter,
    ] {
        let options = ProblemOptions {
            compiler: Some(compiler),
            ..Default::default()
        };
        let problem = esm_problem(&document, (0.0, 1.0), options).unwrap();
        let output = earthsci_ast::observed_field(&problem, "Chain.output").unwrap();
        assert_eq!(output.shape(), &[2, 2]);
        assert_eq!(output.as_slice().unwrap(), &[601.0, 603.0, 605.0, 607.0]);
    }
}

fn doc(path: &str) -> EsmFile {
    load_string(&std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {path}: {e}")))
        .unwrap_or_else(|e| panic!("loading {path}: {e}"))
}

/// Solve the grid fixture, asking for `observed`.
fn run(observed: &[&str]) -> earthsci_ast::Solution {
    let prob = esm_problem(
        ProblemInput::Path(Path::new(GRID)),
        (0.0, 10.0),
        ProblemOptions {
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .expect("the grid fixture builds");
    let opts = SolveOptions {
        output_observed: observed.iter().map(|s| (*s).to_string()).collect(),
        ..Default::default()
    };
    solve(&prob, &opts).expect("the grid fixture solves")
}

/// The fixture's per-cell weight, `i + 10*j` at 1-based `(i, j)`.
fn weight(i: usize, j: usize) -> f64 {
    (i + 10 * j) as f64
}

/// The row of `sol` named `name`, in either spelling.
fn row<'s>(sol: &'s earthsci_ast::Solution, name: &str) -> &'s [f64] {
    // See `Solution::index_of`: the array runtime's single-model build names
    // its rows bare and the flattened one qualifies, so a fixture written
    // against either spelling has to resolve against both.
    let i = sol.index_of(name).unwrap_or_else(|| {
        panic!(
            "no row named '{name}'; rows are {:?}",
            sol.state_variable_names
        )
    });
    &sol.state[i]
}

#[test]
fn an_array_observed_leaves_no_trace_unless_it_is_asked_for() {
    let sol = run(&[]);
    assert!(
        !sol.state_variable_names
            .iter()
            .any(|n| n.ends_with("flux") || n.contains("flux[")),
        "an unrequested array observed must not be materialized: {:?}",
        sol.state_variable_names
    );

    // …and the plan says so, naming the field, rather than dropping it.
    let err = derive_output_plan(&doc(GRID), &sol.state_variable_names, &["flux".to_string()])
        .expect_err("an unmaterialized observed has no slot to grid");
    assert_eq!(
        err,
        OutputError::UnknownObserved {
            name: "flux".to_string()
        }
    );
}

#[test]
fn an_ambiguous_request_does_not_materialize_either_array_observed() {
    let mut file = doc(GRID);
    let models = file.models.as_mut().unwrap();
    let second = models["Grid"].clone();
    models.insert("Other".to_string(), second);
    let prob = esm_problem(
        ProblemInput::File(&file),
        (0.0, 1.0),
        ProblemOptions {
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .unwrap();
    let run = |name: &str| {
        solve(
            &prob,
            &SolveOptions {
                output_observed: vec![name.to_string()],
                ..Default::default()
            },
        )
        .unwrap()
    };

    let ambiguous = run("flux");
    assert!(
        ambiguous
            .state_variable_names
            .iter()
            .all(|name| !name.contains(".flux[")),
        "ambiguous request left observed rows: {:?}",
        ambiguous.state_variable_names,
    );
    let exact = run("Grid.flux");
    assert!(exact.index_of("Grid.flux[1,1]").is_some());
    assert!(exact.index_of("Other.flux[1,1]").is_none());
}

#[test]
fn a_requested_array_observed_becomes_one_row_per_cell() {
    let sol = run(&["flux"]);

    // One row per cell, in the state's own 1-based column-major cell-key
    // spelling — dim 0 fastest, so lon varies inside lat.
    let want: Vec<String> = (1..=N_LAT)
        .flat_map(|j| (1..=N_LON).map(move |i| format!("{NS}.flux[{i},{j}]")))
        .collect();
    let got: Vec<String> = sol
        .state_variable_names
        .iter()
        .filter(|n| n.starts_with(&format!("{NS}.flux[")))
        .cloned()
        .collect();
    assert_eq!(got, want, "array-observed cell keys");

    // Values, against an oracle over the solution's own `c` rows.
    for j in 1..=N_LAT {
        for i in 1..=N_LON {
            let c = row(&sol, &format!("c[{i},{j}]"));
            let f = row(&sol, &format!("flux[{i},{j}]"));
            assert_eq!(
                f.len(),
                sol.time.len(),
                "flux[{i},{j}] spans the output grid"
            );
            for (k, (&cv, &fv)) in c.iter().zip(f).enumerate() {
                let want = K * cv * weight(i, j);
                assert!(
                    (fv - want).abs() <= 1e-12 * want.abs().max(1.0),
                    "flux[{i},{j}] at output {k}: got {fv}, want {want}"
                );
            }
        }
    }
}

#[test]
fn the_plan_grids_a_requested_observed_alongside_the_state() {
    let sol = run(&["flux"]);
    let plan = derive_output_plan(&doc(GRID), &sol.state_variable_names, &["flux".to_string()])
        .expect("the plan derives once the observed has slots");

    // The observed shares the state's spatial signature, so it is the SAME
    // emergent grid — not a second one named after itself.
    assert_eq!(plan.grids.len(), 1, "one emergent grid");
    let grid = &plan.grids[0];
    assert_eq!(
        grid.dims,
        vec![("lon".to_string(), N_LON), ("lat".to_string(), N_LAT)],
        "real index_set axis names, not positional placeholders"
    );

    // CF dimension coordinates, so a written row is identifiable.
    let coords: Vec<&str> = grid.coords.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(coords, vec!["lon", "lat"]);
    assert_eq!(grid.coords[0].values, vec![-100.0, -90.0, -80.0]);
    assert_eq!(grid.coords[1].values, vec![30.0, 40.0]);
    assert_eq!(
        grid.coords[0]
            .attrs
            .get("standard_name")
            .and_then(|v| v.as_str()),
        Some("longitude")
    );
    assert_eq!(
        grid.coords[1].attrs.get("axis").and_then(|v| v.as_str()),
        Some("Y")
    );

    let names: Vec<&str> = grid.vars.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["Grid.c", "Grid.flux"],
        "state PLUS the named observed"
    );

    let flux = plan.var("Grid.flux").expect("flux is planned");
    assert_eq!(flux.dims, vec!["time", "lon", "lat"], "record axis leads");
    assert_eq!(
        flux.attrs.get("units").and_then(|v| v.as_str()),
        Some("kg/s"),
        "the observed keeps the document's CF attributes"
    );
    assert_eq!(flux.values_per_record(), N_LON * N_LAT);

    // Scatter the whole trajectory the way a writer would, then read it back
    // as row-major [time, lon, lat] and check every cell against the oracle.
    let n_rec = sol.time.len();
    let n_cells = flux.values_per_record();
    let mut data = vec![0.0f64; n_rec * n_cells];
    let mut flat = vec![0.0f64; sol.state.len()];
    for (r, _) in sol.time.iter().enumerate() {
        for (slot, history) in flat.iter_mut().zip(&sol.state) {
            *slot = history[r];
        }
        flux.gridding
            .scatter_record(&flat, &mut data, r)
            .expect("record scatters");
    }
    for r in 0..n_rec {
        for i in 1..=N_LON {
            for j in 1..=N_LAT {
                // Row-major over (lon, lat): lat is the fastest axis on disk.
                let at = r * n_cells + (i - 1) * N_LAT + (j - 1);
                let want = K * row(&sol, &format!("c[{i},{j}]"))[r] * weight(i, j);
                assert!(
                    (data[at] - want).abs() <= 1e-12 * want.abs().max(1.0),
                    "gridded flux at record {r}, (lon {i}, lat {j}): got {}, want {want}",
                    data[at]
                );
            }
        }
    }
}

#[test]
fn the_same_request_reaches_a_scalar_backends_observed() {
    // Bound explicitly, so the oracle below does not have to agree with the
    // document's defaults to be checking anything.
    let (k1, k2) = (0.7, 0.25);
    let prob = esm_problem(
        ProblemInput::Path(Path::new(SCALAR)),
        (0.0, 10.0),
        ProblemOptions {
            p: HashMap::from([("k1".to_string(), k1), ("k2".to_string(), k2)]),
            ..Default::default()
        },
    )
    .expect("the scalar fixture builds");
    let sol = solve(
        &prob,
        &SolveOptions {
            output_observed: vec!["total_rate".to_string()],
            ..Default::default()
        },
    )
    .expect("the scalar fixture solves");

    let rate = row(&sol, "total_rate");
    let x = sol.get("CompleteModel.x").expect("x is a state");
    let y = sol.get("CompleteModel.y").expect("y is a state");
    for (i, (&a, &b)) in x.iter().zip(y).enumerate() {
        let want = k1 * a + k2 * b;
        assert!(
            (rate[i] - want).abs() <= 1e-12 * want.abs().max(1.0),
            "total_rate at {i}: got {}, want {want}",
            rate[i]
        );
    }

    // Unrequested, it stays out — a `Solution` is state rows by default.
    let plain = solve(&prob, &SolveOptions::default()).expect("solves");
    assert!(
        !plain.state_variable_names.iter().any(|n| n == "total_rate"),
        "{:?}",
        plain.state_variable_names
    );
}
