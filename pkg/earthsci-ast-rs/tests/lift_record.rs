//! esm-spec §4.7, *Evaluation per cell*: a component mounted with `lift_over`
//! and kept as authored. One cell of it, evaluated on that cell's inputs,
//! gives the values and the faults of the lifted equations, which the default
//! load writes; and emitting the document writes them.
#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;

use earthsci_ast::{
    Compiler, EsmFile, Expr, FlattenedSystem, LiftedCell, LoadOptions, Model, ModelVariable,
    ProblemOptions, Subsystem, esm_problem, flatten, load_document_recording_lifts,
    load_document_with_options, load_path, rhs_program, to_json, write_lifts,
};
use ndarray::{ArrayD, Axis};
use serde_json::{Value, json};

use crate::common;

const COMPILERS: [Compiler; 2] = [Compiler::Interpreter, Compiler::Native];

fn fixture(name: &str) -> std::path::PathBuf {
    common::repo_fixture("conformance/lift_over").join(name)
}

fn recording(document: &Value) -> Result<EsmFile, earthsci_ast::EsmError> {
    let options = LoadOptions {
        base_path: None,
        metaparameters: Default::default(),
    };
    load_document_recording_lifts(document, &options)
}

fn document(name: &str) -> Value {
    let path = fixture(name);
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for block in ["models", "reaction_systems"] {
        let components = doc.get_mut(block).and_then(Value::as_object_mut);
        for component in components.into_iter().flat_map(|c| c.values_mut()) {
            if let Some(edge) = component.get("ref").and_then(Value::as_str) {
                component["ref"] = json!(path.with_file_name(edge));
            }
        }
    }
    doc
}

fn try_record(name: &str) -> Result<EsmFile, earthsci_ast::EsmError> {
    recording(&document(name))
}

fn record(name: &str) -> EsmFile {
    try_record(name).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn problem<'a>(
    input: impl Into<earthsci_ast::ProblemInput<'a>>,
    compiler: Compiler,
) -> Result<earthsci_ast::EsmProblem, String> {
    let options = ProblemOptions {
        compiler: Some(compiler),
        ..Default::default()
    };
    esm_problem(input, (0.0, 1.0), options).map_err(|e| e.to_string())
}

/// The tendency of every state at the initial state, by name.
fn tendencies(prob: &earthsci_ast::EsmProblem) -> Result<HashMap<String, ArrayD<f64>>, String> {
    let prog = rhs_program(prob).map_err(|e| e.to_string())?;
    let start = earthsci_ast::initial_state(prob).map_err(|e| e.to_string())?;
    // The program lays its states out in an order of its own.
    let names = prob.state_variable_names();
    let mut u = vec![f64::NAN; prog.n_states()];
    for b in prog.state_layout() {
        let of_block = names
            .iter()
            .zip(&start)
            .filter(|(n, _)| n.split('[').next() == Some(b.name.as_str()));
        for (slot, (_, &v)) in u[b.flat_offset..].iter_mut().zip(of_block) {
            *slot = v;
        }
    }
    assert!(u.iter().all(|v| !v.is_nan()));
    let p = prog
        .parameter_vector(&HashMap::new())
        .map_err(|e| e.to_string())?;
    let mut du = vec![0.0; prog.n_states()];
    prog.eval_into(
        &u,
        &[],
        &p,
        0.0,
        &prog.default_forcing(),
        &mut du,
        &mut prog.new_workspace(),
    )
    .map_err(|e| e.to_string())?;
    Ok(prog
        .state_layout()
        .iter()
        .map(|b| {
            let n = b.shape.iter().product::<usize>();
            let values = du[b.flat_offset..b.flat_offset + n].to_vec();
            // A block is column-major over the state's shape.
            let reversed: Vec<usize> = b.shape.iter().rev().copied().collect();
            let a = ArrayD::from_shape_vec(reversed, values).unwrap();
            (
                b.name.clone(),
                a.reversed_axes().as_standard_layout().into_owned(),
            )
        })
        .collect())
}

fn variable<'a>(model: &'a mut Model, path: &str) -> &'a mut ModelVariable {
    match path.split_once('.') {
        None => &mut model.variables[path],
        Some((sub, rest)) => match &mut model.subsystems.as_mut().unwrap()[sub] {
            Subsystem::Inline(m) => variable(m, rest),
            Subsystem::Reference(_) => panic!("{path}: unresolved"),
        },
    }
}

fn default_of(file: &EsmFile, name: &str) -> Value {
    let (component, path) = name.split_once('.').unwrap();
    let mut model = file.models.as_ref().unwrap()[component].clone();
    let var = variable(&mut model, path).clone();
    serde_json::to_value(var.default.unwrap_or_else(|| panic!("{name}: no default"))).unwrap()
}

/// The returned cell system, with the inputs bound at this cell.
fn bound_cell(host: &EsmFile, cell: &LiftedCell, at: &[usize]) -> FlattenedSystem {
    let mut system = (*cell.system).clone();
    for (name, input) in &cell.inputs {
        let Expr::Variable(source) = &input.source else {
            panic!("{name}: the fixtures map plain variables");
        };
        let mut value = default_of(host, source);
        if input.per_cell && value.is_array() {
            for &i in at {
                value = value[i].clone();
            }
        }
        system.parameters[name].default = Some(serde_json::from_value(value).unwrap());
    }
    system
}

fn cells(host: &EsmFile, cell: &LiftedCell) -> Vec<Vec<usize>> {
    let sets = serde_json::to_value(host.index_sets.as_ref().unwrap()).unwrap();
    let mut out = vec![vec![]];
    for axis in &cell.over {
        let n = sets[axis]["size"].as_u64().expect("a size") as usize;
        out = out
            .into_iter()
            .flat_map(|c: Vec<usize>| {
                (0..n).map(move |i| {
                    let mut c = c.clone();
                    c.push(i);
                    c
                })
            })
            .collect();
    }
    out
}

fn at_cell(whole: &ArrayD<f64>, at: &[usize]) -> Vec<u64> {
    let mut view = whole.view();
    for &i in at {
        view = view.index_axis_move(Axis(0), i);
    }
    view.iter().map(|x| x.to_bits()).collect()
}

/// Expose an observed value through the official RHS program.
fn probe(system: &mut FlattenedSystem, name: &str, probe: &str, shape: &[String]) {
    let mut decl = json!({"type": "unknown", "units": "1", "default": 0.0});
    if !shape.is_empty() {
        decl["shape"] = json!(shape);
    }
    system
        .state_variables
        .insert(probe.into(), serde_json::from_value(decl).unwrap());
    system.equations.push(
        serde_json::from_value(
            json!({"lhs": {"op": "D", "args": [probe], "wrt": "t"}, "rhs": name}),
        )
        .unwrap(),
    );
    system
        .equation_contributions
        .push(vec![earthsci_ast::Contribution {
            expr: Expr::Variable(name.into()),
            origins: Vec::new(),
        }]);
    if !system.equation_lifted.is_empty() {
        system.equation_lifted.push(false);
    }
}

/// Compare the returned cell to a separately flattened rewrite.
fn assert_cells_give_the_lift(name: &str) {
    let written = load_path(fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let reference = flatten(&written).unwrap();
    let shapes = reference.observed_named_axes();
    let recorded = record(name);
    let flat = flatten(&recorded).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert!(!flat.lifted.is_empty(), "{name} records a lift");
    for cell in &flat.lifted {
        let belongs = |name: &str| {
            name.split_once('.')
                .is_some_and(|(component, _)| cell.components.iter().any(|c| c == component))
        };
        let mut whole = reference.clone();
        let mut probes = Vec::new();
        for observed in reference.observed_variables.keys().filter(|n| belongs(n)) {
            let shape = &shapes[observed];
            let probe_name = format!("{observed}_probe");
            probe(&mut whole, observed, &probe_name, shape);
            probes.push((observed, probe_name, &shape[cell.over.len()..]));
        }
        for compiler in COMPILERS {
            let expected = tendencies(&problem(&whole, compiler).unwrap()).unwrap();
            for at in cells(&recorded, cell) {
                let mut one = bound_cell(&written, cell, &at);
                for (observed, name, shape) in &probes {
                    probe(&mut one, observed, name, shape);
                }
                let got = tendencies(&problem(&one, compiler).unwrap()).unwrap();
                let expected_names: std::collections::BTreeSet<_> =
                    expected.keys().filter(|n| belongs(n)).collect();
                assert_eq!(
                    got.keys().collect::<std::collections::BTreeSet<_>>(),
                    expected_names
                );
                for state in expected_names {
                    assert_eq!(
                        at_cell(&got[state], &[]),
                        at_cell(&expected[state], &at),
                        "{name}, {compiler:?}: {state} at {at:?}"
                    );
                }
            }
        }
    }
}

const HOSTS: [&str; 8] = [
    "host.esm",
    "computed-host.esm",
    "index-shift-host.esm",
    "index-forms-host-1.esm",
    "index-forms-host-3.esm",
    "region-forms-host-1.esm",
    "region-forms-host-3.esm",
    "nested-host.esm",
];

#[test]
fn a_cell_gives_the_values_of_the_lifted_equations() {
    for name in HOSTS {
        assert_cells_give_the_lift(name);
    }
    assert_cells_give_the_lift("region-forms-single-species-host.esm");
}

#[test]
fn emitting_a_recorded_lift_writes_it() {
    for name in HOSTS {
        let recorded = record(name);
        let emitted =
            |file: &EsmFile| -> Value { serde_json::from_str(&to_json(file).unwrap()).unwrap() };
        assert_eq!(
            emitted(&recorded),
            emitted(&load_path(fixture(name)).unwrap()),
            "{name}"
        );
        assert!(serde_json::to_value(&recorded).is_err(), "{name}");
    }
    assert!(
        write_lifts(&load_path(fixture("host.esm")).unwrap())
            .unwrap()
            .is_none()
    );
}

#[test]
fn region_values_that_fit_no_rule_stay_refused() {
    for name in [
        "index-forms-refused-nested-rank-host.esm",
        "region-forms-refused-count-mismatch-host.esm",
        "region-forms-refused-higher-rank-host.esm",
    ] {
        let refusal = try_record(name).expect_err(name).to_string();
        assert!(
            refusal.contains("lift_over_unsupported"),
            "{name}: {refusal}"
        );
    }
}

/// The tendency of `state` in each cell of the one lift of `file`.
fn per_cell(
    file: &EsmFile,
    compiler: Compiler,
    state: &str,
) -> Result<Vec<Result<Vec<f64>, String>>, String> {
    let flat = flatten(file).map_err(|e| e.to_string())?;
    let [cell] = flat.lifted.as_slice() else {
        panic!("one list of lift axes");
    };
    Ok(cells(file, cell)
        .iter()
        .map(|at| {
            let one = problem(&bound_cell(file, cell, at), compiler)?;
            Ok(tendencies(&one)?[state].iter().copied().collect())
        })
        .collect())
}

#[test]
fn a_component_reads_a_lifted_sibling_at_its_own_cell() {
    let file = record("siblings-host.esm");
    for compiler in COMPILERS {
        let got = per_cell(&file, compiler, "Reader.y").unwrap();
        // 2 F[k] prof[k] + 0.5 sum(F), by hand.
        assert_eq!(got[0], Ok(vec![5.0, 43.0, 603.0]), "{compiler:?}");
        assert_eq!(got[1], Ok(vec![16.0, 108.0, 1408.0]), "{compiler:?}");
    }
    let flat = flatten(&file).unwrap();
    let cell = &flat.lifted[0];
    assert_eq!(cell.components, ["Source", "Reader"]);
    assert!(cell.inputs["Source.a"].per_cell);
    assert!(!cell.inputs["Shared.prof"].per_cell && !cell.inputs["Shared.c"].per_cell);
}

/// A sibling that is not lifted gives every cell the same value, on the
/// variable's own shape, in the lifted equations and per cell alike.
#[test]
fn a_component_reads_a_sibling_that_is_not_lifted() {
    // F[x,k] prof[k] + c, by hand.
    let want = [[1.5, 20.5, 300.5], [4.5, 50.5, 700.5]];
    let recorded = record("siblings-unlifted-host.esm");
    let whole = load_path(fixture("siblings-unlifted-host.esm")).unwrap();
    // The same equation over whole arrays, read by bare name: a cell reads it,
    // and the lifted equations do not express it.
    let bare = record("siblings-bare-array-host.esm");
    for refusal in [
        load_path(fixture("siblings-bare-array-host.esm"))
            .unwrap_err()
            .to_string(),
        to_json(&bare).unwrap_err().to_string(),
    ] {
        for part in ["lift_over_unsupported", "Reader", "Shared.prof"] {
            assert!(refusal.contains(part), "{refusal}");
        }
    }
    for compiler in COMPILERS {
        let whole = tendencies(&problem(&whole, compiler).unwrap()).unwrap();
        let cells = per_cell(&recorded, compiler, "Reader.y").unwrap();
        assert_eq!(
            per_cell(&bare, compiler, "Reader.y").unwrap(),
            cells,
            "{compiler:?}"
        );
        for (i, want) in want.iter().enumerate() {
            let row: Vec<f64> = whole["Reader.y"]
                .index_axis(Axis(0), i)
                .iter()
                .copied()
                .collect();
            assert_eq!(row, want, "{compiler:?}");
            assert_eq!(cells[i], Ok(want.to_vec()), "{compiler:?}");
        }
    }
}

/// The lifted equations have no form for a read of a lifted sibling, so the
/// default load and the emission refuse it; the cell reads only what it needs.
#[test]
fn a_rewrite_refuses_a_read_of_a_lifted_sibling() {
    let mut doc = document("siblings-host.esm");
    for refusal in [
        load_path(fixture("siblings-host.esm"))
            .unwrap_err()
            .to_string(),
        to_json(&recording(&doc).unwrap()).unwrap_err().to_string(),
    ] {
        for part in ["lift_over_unsupported", "Source", "Reader"] {
            assert!(refusal.contains(part), "{refusal}");
        }
    }
    // A variable of the sibling outside that no equation reads is no input.
    doc["models"]["Shared"]["variables"]["unread"] = json!({"type": "parameter", "units": "1"});
    let file = recording(&doc).unwrap();
    assert!(
        !flatten(&file).unwrap().lifted[0]
            .inputs
            .contains_key("Shared.unread")
    );
    let got = per_cell(&file, Compiler::Native, "Reader.y").unwrap();
    assert_eq!(got[0], Ok(vec![5.0, 43.0, 603.0]));
}

#[test]
fn siblings_lifted_over_other_axes_are_refused_by_name() {
    let mut doc = document("siblings-host.esm");
    doc["index_sets"]["y"] = json!({"kind": "interval", "size": 2});
    doc["coupling"] = json!([]);
    for (source, reader) in [
        (json!(["x"]), json!(["y"])),
        (json!(["x", "y"]), json!(["y", "x"])),
    ] {
        doc["models"]["Source"]["lift_over"] = source;
        doc["models"]["Reader"]["lift_over"] = reader;
        let refusal = flatten(&recording(&doc).unwrap()).unwrap_err().to_string();
        for part in ["lift_over_unsupported", "Source", "Reader"] {
            assert!(refusal.contains(part), "{refusal}");
        }
    }
    for refusal in [
        load_path(fixture("siblings-refused-axes-host.esm"))
            .unwrap_err()
            .to_string(),
        // A mounted document's own lifts are written, and refused, as when it
        // is loaded by itself.
        load_path(fixture("siblings-nested-host.esm"))
            .unwrap_err()
            .to_string(),
        flatten(&record("siblings-refused-axes-host.esm"))
            .unwrap_err()
            .to_string(),
    ] {
        assert!(refusal.contains("lift_over_unsupported"), "{refusal}");
    }
}

/// An arrayed observed is evaluated over its whole range, so a fault in an
/// element its one consumer's guard excludes is raised in either form.
#[test]
fn a_cell_raises_the_faults_of_the_lifted_equations() {
    for compiler in COMPILERS {
        let whole = load_path(fixture("fault-host.esm")).unwrap();
        let whole = problem(&whole, compiler).and_then(|p| tendencies(&p));
        let cells = per_cell(&record("fault-host.esm"), compiler, "Col.y").unwrap();
        assert_eq!(cells[0], Ok(vec![10.0, 20.0, 30.0]), "{compiler:?}");
        let code = "E_TREEWALK_CONSTARRAY_OOB";
        for faulted in [whole.map(|_| ()), cells[1].clone().map(|_| ())] {
            let e = faulted.expect_err("faults");
            assert!(e.contains(code), "{compiler:?}: {e}");
        }
    }
}

#[test]
fn a_construct_only_a_cell_accepts_loads_and_does_not_emit() {
    let reshaped = [vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 7.0]];
    let constant = [vec![1.0, 4.0, 9.0], vec![4.0, 10.0, 21.0]];
    for (name, want) in [
        ("per-cell-only-host.esm", reshaped),
        ("const-host.esm", constant),
    ] {
        let file = record(name);
        for compiler in COMPILERS {
            let got = per_cell(&file, compiler, "Col.y").unwrap();
            assert_eq!(got, want.clone().map(Ok), "{name}, {compiler:?}");
        }
        for refusal in [
            to_json(&file).unwrap_err().to_string(),
            write_lifts(&file).unwrap_err().to_string(),
            load_path(fixture(name)).unwrap_err().to_string(),
        ] {
            assert!(refusal.contains("lift_over_unsupported"), "{refusal}");
        }
    }
}

/// An array constant is refused only where one element of it is meant: the
/// lifted equation holds one that is read through an `index`.
#[test]
fn an_indexed_constant_still_lifts() {
    let table = json!({"op": "const", "args": [], "value": [1.0, 2.0, 3.0]});
    let mut column = document("const-column.esm");
    column["models"]["Col"]["equations"][0]["rhs"] = json!({
        "op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "lev"}},
        "expr": {"op": "*", "args": [{"op": "index", "args": [table, "k"]},
                                      {"op": "index", "args": ["a", "k"]}]}});
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("lift_record");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("indexed.esm");
    std::fs::write(&path, column.to_string()).unwrap();
    let mut host = document("const-host.esm");
    host["models"]["Col"]["ref"] = json!(path);
    let whole = load_document_with_options(&host, &LoadOptions::default()).unwrap();
    let recorded = recording(&host).unwrap();
    for compiler in COMPILERS {
        let whole = tendencies(&problem(&whole, compiler).unwrap()).unwrap();
        let cells = per_cell(&recorded, compiler, "Col.y").unwrap();
        for (i, want) in [vec![1.0, 4.0, 9.0], vec![4.0, 10.0, 21.0]]
            .iter()
            .enumerate()
        {
            let row: Vec<f64> = whole["Col.y"]
                .index_axis(Axis(0), i)
                .iter()
                .copied()
                .collect();
            assert_eq!(&row, want, "{compiler:?}");
            assert_eq!(cells[i].as_ref(), Ok(want), "{compiler:?}");
        }
    }
}

/// Nothing builds the whole system from a document or a system that records a
/// lift: one cell is not the component.
#[test]
fn no_build_takes_one_cell_for_the_whole() {
    let file = record("host.esm");
    let flat = flatten(&file).unwrap();
    let mut alone = file.clone();
    alone.models.as_mut().unwrap().shift_remove("Host");
    alone.coupling = None;
    let refusals = [
        problem(&file, Compiler::Native).err(),
        problem(&file, Compiler::Interpreter).err(),
        esm_problem(&flat, (0.0, 1.0), ProblemOptions::default())
            .err()
            .map(|e| e.to_string()),
        earthsci_ast::simulate_array::ArrayCompiled::from_flattened(&flat)
            .err()
            .map(|e| e.to_string()),
        earthsci_ast::simulate_array::ArrayCompiled::from_file(&alone)
            .err()
            .map(|e| e.to_string()),
        earthsci_ast::simulate_array::ArrayCompiled::from_file_owned(alone)
            .err()
            .map(|e| e.to_string()),
    ];
    for refusal in refusals {
        let refusal = refusal.expect("refused");
        assert!(refusal.contains("recorded lift_over"), "{refusal}");
    }
    // An inline test of it fails with the refusal, and none passes.
    let results = earthsci_ast::run_inline_tests(&file, None, &Default::default());
    assert!(!results.is_empty());
    for r in &results {
        assert!(
            !r.passed && format!("{r:?}").contains("recorded lift_over"),
            "{r:?}"
        );
    }
    // The document the lifts are written into builds.
    let written = write_lifts(&file).unwrap().unwrap();
    problem(&written, Compiler::Native).unwrap();
}

#[test]
fn references_stay_references_in_a_cell() {
    let flat = flatten(&record("host.esm")).unwrap();
    let cell = &flat.lifted[0];
    let text = serde_json::to_string(&cell.system.equations).unwrap();
    for name in ["colsum", "sq"] {
        assert!(
            text.contains(&format!("\"name\":\"{name}")),
            "{name}: {text}"
        );
        assert!(cell.system.template_registry.contains_key(name), "{name}");
    }
    for axis in ["\"x\"", "\"y\""] {
        assert!(!text.contains(&format!("\"from\":{axis}")), "{axis}");
    }
}

/// A `variable_map` crosses the line both ways: a host field over the lift
/// axes into a parameter, a value shared by every cell into another, and a
/// lifted variable, in its lifted shape, into a parameter of the host.
#[test]
fn maps_cross_the_line_in_both_directions() {
    let mut doc = document("host.esm");
    doc["models"]["Transport"] = json!({
        "variables": {
            "c": {"type": "parameter", "units": "1", "shape": ["x", "y", "lev"], "default": 0.0},
            "total": {"type": "unknown", "units": "1"}
        },
        "equations": [{"lhs": "total", "rhs": {"op": "faq", "args": [], "output_idx": [],
            "ranges": {"i": {"from": "x"}, "j": {"from": "y"}, "k": {"from": "lev"}},
            "expr": {"op": "index", "args": ["c", "i", "j", "k"]}}}]
    });
    doc["coupling"].as_array_mut().unwrap().push(
        json!({"type": "variable_map", "from": "Col.y", "to": "Transport.c",
               "transform": "param_to_var"}),
    );
    doc["models"]["Host"]["variables"]["T"] =
        json!({"type": "parameter", "units": "1", "default": 2.0});
    let flat = flatten(&recording(&doc).unwrap()).unwrap();
    let cell = &flat.lifted[0];
    let inputs: Vec<(&str, String, bool)> = cell
        .inputs
        .iter()
        .map(|(name, i)| (name.as_str(), format!("{:?}", i.source), i.per_cell))
        .collect();
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    for (name, source, per_cell) in inputs {
        let (want, from) = if name == "Col.a" {
            (true, "Host.F")
        } else {
            (false, "Host.T")
        };
        assert!(
            per_cell == want && source.contains(from),
            "{name}: {source}"
        );
    }
    let shape = cell.variables["Col.y"].shape.as_ref().unwrap();
    assert_eq!(shape, &["x", "y", "lev"]);
    let total = flat
        .equations
        .iter()
        .find(|e| matches!(&e.lhs, Expr::Variable(v) if v == "Transport.total"))
        .expect("the host's equation");
    assert!(format!("{:?}", total.rhs).contains("Col.y"), "{total:?}");
    assert!(
        flat.equations
            .iter()
            .all(|e| !format!("{:?}", e.lhs).contains("Col."))
    );

    // A source over some of the lift axes is neither.
    doc["models"]["Host"]["variables"]["T"] =
        json!({"type": "parameter", "units": "1", "shape": ["x"], "default": [1.0, 2.0]});
    let refusal = flatten(&recording(&doc).unwrap()).unwrap_err().to_string();
    assert!(refusal.contains("array_shape_mismatch"), "{refusal}");
}

/// A two-species column lifted over `x` and `y`, and a transport over the
/// whole field that is written for `_var`.
fn transported() -> Value {
    json!({
        "esm": "2.7.0",
        "metadata": {"name": "transported"},
        "index_sets": {
            "x": {"kind": "interval", "size": 3},
            "y": {"kind": "interval", "size": 2},
            "lev": {"kind": "interval", "size": 2}
        },
        "models": {
            "Chem": {"ref": "column.esm", "lift_over": ["x", "y"]},
            "Wind": {
                "variables": {
                    "u": {"type": "parameter", "units": "1/s", "default": 0.5},
                    "k": {"type": "parameter", "units": "1/s", "shape": ["x", "y", "lev"], "default": 0.25}
                },
                "equations": [
                    {"lhs": {"op": "D", "args": ["_var"], "wrt": "t"},
                     "rhs": {"op": "faq", "args": ["_var", "u"], "output_idx": ["i", "j", "l"],
                        "ranges": {"i": {"from": "x"}, "j": {"from": "y"}, "l": {"from": "lev"}},
                        "expr": {"op": "*", "args": ["u", {"op": "-", "args": [
                            {"op": "index", "args": ["_var",
                                {"op": "max", "args": [{"op": "-", "args": ["i", 1]}, 1]}, "j", "l"]},
                            {"op": "index", "args": ["_var", "i", "j", "l"]}]}]}}}
                ]
            }
        },
        "coupling": [{"type": "operator_compose", "systems": ["Chem", "Wind"]}]
    })
}

fn transported_column() -> Value {
    json!({
        "esm": "2.7.0",
        "metadata": {"name": "column"},
        "index_sets": {"lev": {"kind": "interval", "size": 2}},
        "models": {"Chem": {
            "variables": {
                "a": {"type": "unknown", "units": "1", "shape": ["lev"], "default": 1.0},
                "b": {"type": "unknown", "units": "1", "shape": ["lev"], "default": 2.0},
                "r": {"type": "unknown", "units": "1/s", "shape": ["lev"]},
                "j": {"type": "parameter", "units": "1/s", "default": 0.1}
            },
            "equations": [
                {"lhs": "r", "rhs": {"op": "*", "args": ["j", "a"]}},
                {"lhs": {"op": "D", "args": ["a"], "wrt": "t"}, "rhs": {"op": "-", "args": ["r"]}},
                {"lhs": {"op": "D", "args": ["b"], "wrt": "t"}, "rhs": "r"}
            ]
        }}
    })
}

fn flatten_transported(doc: &Value, column: &Value) -> Result<FlattenedSystem, String> {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = doc.clone();
    std::fs::write(dir.path().join("column.esm"), column.to_string()).unwrap();
    let edge = &mut doc["models"]["Chem"];
    edge["ref"] = json!(dir.path().join("column.esm"));
    let file = recording(&doc).map_err(|e| e.to_string())?;
    flatten(&file).map_err(|e| e.to_string())
}

fn applied(flat: &FlattenedSystem) -> Value {
    serde_json::to_value(&flat.applied).unwrap()
}

/// The right-hand side of the equation of `D(name)`.
fn tendency<'f>(flat: &'f FlattenedSystem, name: &str) -> &'f Expr {
    let of = |e: &&earthsci_ast::Equation| serde_json::to_value(&e.lhs).unwrap()["args"][0] == name;
    let mut equations = flat.equations.iter().filter(of);
    let equation = equations.next().unwrap_or_else(|| panic!("D({name})"));
    assert!(equations.next().is_none(), "{name} has one equation");
    &equation.rhs
}

/// An operator model written for `_var` stays one equation of one state, with
/// the list of the states it is composed onto. Those are states of the host
/// without the term; the cell has its own terms, as alone.
#[test]
fn an_operator_is_held_once_for_all_the_states() {
    let doc = transported();
    let flat = flatten_transported(&doc, &transported_column()).unwrap();
    let [cell] = flat.lifted.as_slice() else {
        panic!("one cell")
    };
    assert_eq!(
        applied(&flat),
        json!([{
            "target": "Chem", "state": "Chem_each.state", "shape": ["x", "y", "lev"],
            "states": ["Chem.a", "Chem.b"], "operators": ["Wind"]
        }])
    );
    let states = ["Chem.a", "Chem.b", "Chem_each.state"];
    for name in states {
        let shape = flat.state_variables[name].shape.as_ref().unwrap();
        assert_eq!(shape, &["x", "y", "lev"]);
    }
    assert_eq!(flat.state_variables.len(), 3);
    assert_eq!(flat.equations.len(), 3);
    for name in ["Chem.a", "Chem.b"] {
        assert_eq!(tendency(&flat, name), &Expr::Number(0.0));
    }
    let term = tendency(&flat, "Chem_each.state");
    let text = serde_json::to_string(term).unwrap();
    assert!(text.contains("Chem_each.state") && text.contains("Wind.u"));
    let at = flat.equations.iter().position(|e| &e.rhs == term).unwrap();
    let [contribution] = flat.equation_contributions[at].as_slice() else {
        panic!("one contribution, and no zero")
    };
    assert_eq!(
        contribution.origins,
        [earthsci_ast::TermOrigin::Component {
            component: "Wind".into()
        }]
    );
    assert!(!flat.observed_variables.contains_key("Chem.r"));
    assert!(!flat.state_variables.contains_key("Chem.r"));

    let mut alone = doc.clone();
    alone["coupling"] = json!([]);
    alone["models"].as_object_mut().unwrap().remove("Wind");
    let alone = flatten_transported(&alone, &transported_column()).unwrap();
    let equations = |cell: &LiftedCell| serde_json::to_value(&cell.system.equations).unwrap();
    assert_eq!(equations(&alone.lifted[0]), equations(cell));
    assert!(alone.applied.is_empty());
    assert!(!alone.state_variables.contains_key("Chem.a"));
}

/// A component that is not lifted may give the lifted states their start
/// values: the host has those states, with their `ic` equations, whether or not
/// a component is composed onto them.
#[test]
fn the_host_may_give_the_start_values() {
    let mut doc = transported();
    let ic = |name: &str| json!({"lhs": {"op": "ic", "args": [name]}, "rhs": "Start.k"});
    doc["models"]["Start"] = json!({
        "variables": {"k": {"type": "parameter", "units": "1", "shape": ["lev"], "default": 0.25}},
        "equations": [ic("Chem.b")]
    });
    for composed in [true, false] {
        if !composed {
            doc["coupling"] = json!([]);
            doc["models"].as_object_mut().unwrap().remove("Wind");
        }
        let flat = flatten_transported(&doc, &transported_column()).unwrap();
        let started: Vec<&str> = flat.field_ics.iter().map(|(x, _)| x.as_str()).collect();
        assert_eq!(started, ["Chem.b"]);
        assert_eq!(flat.state_variables.contains_key("Chem.a"), composed);
        // The host has the state it starts: its declaration and its equation.
        let shape = flat.state_variables["Chem.b"].shape.as_ref().unwrap();
        assert_eq!(shape, &["x", "y", "lev"]);
        assert_eq!(tendency(&flat, "Chem.b"), &Expr::Number(0.0));
        assert!(flat.lifted[0].system.field_ics.is_empty());
    }

    doc["models"]["Start"]["equations"] = json!([ic("Chem.a"), ic("Chem.b")]);
    let flat = flatten_transported(&doc, &transported_column()).unwrap();
    assert_eq!(flat.field_ics.len(), 2);
    for name in ["Chem.a", "Chem.b"] {
        assert_eq!(tendency(&flat, name), &Expr::Number(0.0));
    }

    let mut both = transported_column();
    let own = json!({"lhs": {"op": "ic", "args": ["b"]}, "rhs": 3.0});
    both["models"]["Chem"]["equations"]
        .as_array_mut()
        .unwrap()
        .push(own);
    let refusal = flatten_transported(&doc, &both).unwrap_err();
    assert!(refusal.contains("start value"), "{refusal}");

    doc["models"]["Start"]["equations"] = json!([ic("Chem.r")]);
    let refusal = flatten_transported(&doc, &transported_column()).unwrap_err();
    assert!(refusal.contains("no ODE state"), "{refusal}");
}

/// Operator models composed onto the same states share the state that stands
/// for `_var`, so one reads another's intermediate of the same state. An
/// intermediate exists once.
#[test]
fn operators_composed_onto_the_same_states_share_an_entry() {
    let mut doc = transported();
    let shape = json!(["x", "y", "lev"]);
    let d = json!({"op": "D", "args": ["_var"], "wrt": "t"});
    doc["models"]["Mixing"] = json!({
        "variables": {
            "k": {"type": "parameter", "units": "1/s", "default": 0.5},
            "flux": {"type": "unknown", "units": "1/s", "shape": shape}
        },
        "equations": [
            {"lhs": "flux", "rhs": {"op": "*", "args": ["k", "_var"]}},
            {"lhs": d, "rhs": {"op": "-", "args": ["flux"]}}
        ]
    });
    doc["models"]["Limited"] = json!({
        "variables": {"mixing": {"type": "parameter", "units": "1/s", "shape": shape, "default": 0.0}},
        "equations": [{"lhs": d, "rhs": {"op": "min", "args": ["mixing", "_var"]}}]
    });
    doc["coupling"] = json!([
        {"type": "operator_compose", "systems": ["Chem", "Wind"]},
        {"type": "operator_compose", "systems": ["Chem", "Mixing"]},
        {"type": "operator_compose", "systems": ["Chem", "Limited"]},
        {"type": "variable_map", "from": "Mixing.flux", "to": "Limited.mixing",
         "transform": "param_to_var"}
    ]);
    let flat = flatten_transported(&doc, &transported_column()).unwrap();
    let [entry] = flat.applied.as_slice() else {
        panic!("one entry: {:?}", flat.applied)
    };
    assert_eq!(entry.operators, ["Wind", "Mixing", "Limited"]);
    assert_eq!(entry.states, ["Chem.a", "Chem.b"]);
    // Two zeros, the state in the place of `_var` and the one flux.
    assert_eq!(flat.equations.len(), 4);
    let text = serde_json::to_string(tendency(&flat, &entry.state)).unwrap();
    // Whatever scope the one instance is in (§6.4), both terms read it.
    assert_eq!(text.matches(".flux\"").count(), 2, "{text}");
}

/// The states of one entry have one shape.
#[test]
fn each_shape_of_the_states_has_an_entry() {
    let mut doc = transported();
    let d = json!({"op": "D", "args": ["_var"], "wrt": "t"});
    doc["models"]["Wind"]["equations"] =
        json!([{"lhs": d, "rhs": {"op": "*", "args": ["u", "_var"]}}]);
    doc["models"]["Wind"]["variables"]
        .as_object_mut()
        .unwrap()
        .remove("k");
    let mut column = transported_column();
    let d = json!({"op": "D", "args": ["ground"], "wrt": "t"});
    column["models"]["Chem"]["variables"]["ground"] =
        json!({"type": "unknown", "units": "1", "default": 3.0});
    column["models"]["Chem"]["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"lhs": d, "rhs": 0.0}));
    let flat = flatten_transported(&doc, &column).unwrap();
    let found: Vec<_> = flat
        .applied
        .iter()
        .map(|a| (&a.state[..], &a.shape, &a.states))
        .collect();
    let of = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            (
                "Chem_each.state",
                &of(&["x", "y", "lev"]),
                &of(&["Chem.a", "Chem.b"])
            ),
            ("Chem_each.state_2", &of(&["x", "y"]), &of(&["Chem.ground"]))
        ]
    );
}

#[test]
fn compound_derivative_reads_a_split_tendency() {
    let mut column = transported_column();
    column["models"]["Chem"]["equations"][2]["rhs"] =
        json!({"op": "D", "args": [{"op": "*", "args": [2, "a"]}], "wrt": "t"});
    let error = flatten_transported(&transported(), &column).unwrap_err();
    assert!(
        error.contains("reads the time derivative of 'a'"),
        "{error}"
    );
    // r = j * a is differentiated through its definition.
    column["models"]["Chem"]["equations"][2]["rhs"]["args"] = json!(["r"]);
    let error = flatten_transported(&transported(), &column).unwrap_err();
    assert!(
        error.contains("reads the time derivative of 'a'"),
        "{error}"
    );
}

#[test]
fn an_independent_operator_observed_survives_composition() {
    let mut doc = transported();
    let wind = &mut doc["models"]["Wind"];
    wind["variables"]["state"] = json!({"type":"unknown", "units":"1/s", "shape":["x","y","lev"]});
    wind["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"lhs":"state", "rhs":"k"}));
    let flat = flatten_transported(&doc, &transported_column()).unwrap();
    assert!(flat.observed_variables.contains_key("Wind.state"));
    assert_ne!(flat.applied[0].state, "Chem_each.state");
}

/// A term for one state by its name is that state's equation in the host.
#[test]
fn a_term_for_one_state_is_its_equation() {
    let mut doc = transported();
    doc["models"]["Source"] = json!({
        "variables": {
            "a": {"type": "unknown", "units": "1", "shape": ["x", "y", "lev"]},
            "e": {"type": "parameter", "units": "1/s", "shape": ["x", "y", "lev"], "default": 0.5}
        },
        "equations": [{"lhs": {"op": "D", "args": ["a"], "wrt": "t"}, "rhs": "e"}]
    });
    doc["coupling"].as_array_mut().unwrap().push(json!({
        "type": "operator_compose", "systems": ["Chem", "Source"],
        "translate": {"Chem.a": "Source.a"}
    }));
    let flat = flatten_transported(&doc, &transported_column()).unwrap();
    assert_eq!(flat.applied[0].operators, ["Wind"]);
    let text = serde_json::to_string(tendency(&flat, "Chem.a")).unwrap();
    assert!(text.contains("Source.e"), "{text}");
    assert_eq!(tendency(&flat, "Chem.b"), &Expr::Number(0.0));

    // Without Wind only a receives a host contribution.
    doc["models"].as_object_mut().unwrap().remove("Wind");
    doc["coupling"].as_array_mut().unwrap().remove(0);
    let mut column = transported_column();
    let chem = &mut column["models"]["Chem"];
    chem["variables"]["s"] = json!({"type":"unknown", "units":"1/s", "shape":["lev"]});
    chem["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"lhs":"s", "rhs":{"op":"D","args":["b"],"wrt":"t"}}));
    let flat = flatten_transported(&doc, &column).unwrap();
    assert!(
        flat.lifted[0]
            .system
            .observed_variables
            .contains_key("Chem.s")
    );
    column["models"]["Chem"]["equations"][1]["rhs"] = json!("s");
    flatten_transported(&doc, &column).unwrap();
}

#[test]
fn an_operator_that_cannot_be_held_once_is_refused() {
    let refused = |doc: &Value, part: &str| {
        let refusal = flatten_transported(doc, &transported_column()).unwrap_err();
        assert!(
            refusal.contains("lift_over_unsupported") && refusal.contains(part),
            "{part}: {refusal}"
        );
    };
    let mut doc = transported();
    doc["coupling"][0]["translate"] = json!({"Chem.a": "Wind.k"});
    refused(&doc, "a `translate`");

    let mut doc = transported();
    let equations = doc["models"]["Wind"]["equations"].as_array_mut().unwrap();
    equations.push(json!({"lhs": {"op": "ic", "args": ["_var"]}, "rhs": 1.0}));
    refused(&doc, "a start value of `_var`");

    let mut doc = transported();
    doc["models"]["Wind"]["continuous_events"] = json!([
        {"conditions": [{"op": "-", "args": ["_var", 1.0]}], "affects": [{"lhs": "_var", "rhs": 1.0}]}
    ]);
    refused(&doc, "an event of `_var`");

    let mut doc = transported();
    doc["models"]["Wind"]["variables"]["b"] =
        json!({"type": "unknown", "units": "1", "shape": ["x", "y", "lev"]});
    let equations = doc["models"]["Wind"]["equations"].as_array_mut().unwrap();
    equations.push(json!({"lhs": {"op": "D", "args": ["b"], "wrt": "t"}, "rhs": "k"}));
    refused(&doc, "an equation for 'b'");
}

/// A component of the host may read a lifted variable that no operator adds
/// to beside one that has a term.
#[test]
fn the_host_reads_a_variable_of_a_component_it_adds_terms_to() {
    let mut doc = transported();
    doc["models"]["Seen"] = json!({
        "variables": {"s": {"type": "unknown", "units": "1/s", "shape": ["x", "y", "lev"]}},
        "equations": [{"lhs": "s", "rhs": "Chem.r"}]
    });
    let flat = flatten_transported(&doc, &transported_column()).unwrap();
    assert_eq!(flat.observed_named_axes()["Seen.s"], ["x", "y", "lev"]);
    assert_eq!(flat.equations.len(), 4);
}

#[test]
fn a_term_over_the_whole_field_is_refused_where_it_cannot_be_kept() {
    let refused = |doc: &Value, column: &Value, part: &str| {
        let refusal = flatten_transported(doc, column).unwrap_err();
        assert!(
            refusal.contains("lift_over_unsupported") && refusal.contains(part),
            "{part}: {refusal}"
        );
    };
    let derivative = json!({"op": "D", "args": ["Chem.a"], "wrt": "t"});

    // The lifted component as the operator.
    let mut doc = transported();
    doc["coupling"][0]["systems"] = json!(["Wind", "Chem"]);
    refused(&doc, &transported_column(), "in this order");

    // A reader of the whole derivative, on either side.
    let mut doc = transported();
    doc["models"]["Seen"] = json!({
        "variables": {"s": {"type": "unknown", "units": "1/s", "shape": ["x", "y", "lev"]}},
        "equations": [{"lhs": "s", "rhs": derivative}]
    });
    refused(
        &doc,
        &transported_column(),
        "'Seen' reads the time derivative of 'Chem.a'",
    );
    let mut column = transported_column();
    column["models"]["Chem"]["variables"]["s"] =
        json!({"type": "unknown", "units": "1/s", "shape": ["lev"]});
    column["models"]["Chem"]["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"lhs": "s", "rhs": {"op": "D", "args": ["a"], "wrt": "t"}}));
    // Nothing reads `s`, so the record leaves it out; a reader of it refuses.
    let flat = flatten_transported(&transported(), &column).unwrap();
    assert_eq!(flat.lifted[0].left_out, ["Chem.s"]);
    assert!(!flat.lifted[0].variables.contains_key("Chem.s"));
    assert!(
        !flat.lifted[0]
            .system
            .observed_variables
            .contains_key("Chem.s")
    );
    let mut doc = transported();
    doc["models"]["Seen"] = json!({
        "variables": {"v": {"type": "unknown", "units": "1/s", "shape": ["x", "y", "lev"]}},
        "equations": [{"lhs": "v", "rhs": "Chem.s"}]
    });
    refused(&doc, &column, "'Chem' reads the time derivative of 'a'");
    column["models"]["Chem"]["equations"][0]["rhs"] = json!({"op": "+", "args": ["s", "a"]});
    column["models"]["Chem"]["equations"][1]["rhs"] = json!({"op": "*", "args": ["r", 2.0]});
    refused(
        &transported(),
        &column,
        "'Chem' reads the time derivative of 'a'",
    );

    // A term for an unknown that is no ODE state.
    let mut doc = transported();
    doc["models"]["Wind"]["equations"][0] = json!({"lhs": "r", "rhs": "k"});
    doc["models"]["Wind"]["variables"] = json!({
        "k": {"type": "parameter", "units": "1/s", "shape": ["x", "y", "lev"], "default": 0.25},
        "r": {"type": "unknown", "units": "1/s", "shape": ["x", "y", "lev"]}
    });
    refused(&doc, &transported_column(), "no ODE state");
}

/// A name both sides give a state is ambiguous, as in the written form.
#[test]
fn two_states_of_one_name_are_refused_as_in_the_written_form() {
    let mut doc = document("host.esm");
    doc["models"]["Transport"] = json!({
        "variables": {"y": {"type": "unknown", "units": "1", "shape": ["x", "y", "lev"], "default": 0.0}},
        "equations": [{"lhs": {"op": "D", "args": ["y"], "wrt": "t"},
                       "rhs": {"op": "*", "args": [-1.0, "y"]}}]
    });
    doc["coupling"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type": "operator_compose", "systems": ["Col", "Transport"]}));
    let refusal = flatten(&recording(&doc).unwrap()).unwrap_err().to_string();
    let written = load_document_with_options(
        &doc,
        &LoadOptions {
            base_path: None,
            metaparameters: Default::default(),
        },
    )
    .unwrap();
    assert_eq!(refusal, flatten(&written).unwrap_err().to_string());
}

#[test]
fn a_cell_builds_with_a_shared_input_used_only_for_initialization() {
    let dir = tempfile::tempdir().unwrap();
    let reader = dir.path().join("reader.esm");
    std::fs::write(
        &reader,
        json!({
            "esm": "2.7.0",
            "metadata": {"name": "reader", "description": "Read a shared initial value."},
            "models": {"Reader": {
                "variables": {"y": {"type": "unknown", "units": "1"}},
                "equations": [
                    {"lhs": {"op": "ic", "args": ["y"]}, "rhs": "Shared.c"},
                    {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": 0}
                ]
            }}
        })
        .to_string(),
    )
    .unwrap();
    let mut host = document("siblings-unlifted-host.esm");
    host["esm"] = json!("2.7.0");
    host["models"]["Reader"]["ref"] = json!(reader);
    host.as_object_mut().unwrap().remove("coupling");
    let file = recording(&host).unwrap();
    let flat = flatten(&file).unwrap();
    let cell = &flat.lifted[0];
    assert!(!cell.inputs["Shared.c"].per_cell);
    assert!(cell.system.parameters.contains_key("Shared.c"));
    let prob = problem(&bound_cell(&file, cell, &[0]), Compiler::Interpreter).unwrap();
    assert_eq!(
        earthsci_ast::initial_state(&prob).unwrap().as_slice(),
        &[0.5]
    );
}

#[test]
fn a_selected_model_cannot_read_a_lifted_sibling_in_its_assembly() {
    let root = json!({
        "esm": "2.4.0",
        "metadata": {"name": "root", "description": "Mount a model from an assembly."},
        "models": {"Mounted": {"ref": "assembly.esm", "model": "Reader"}}
    });
    let mut sources = earthsci_ast::Sources::new();
    for (path, source) in [
        ("/assembly.esm", "siblings-host.esm"),
        ("/siblings-source.esm", "siblings-source.esm"),
        ("/siblings-reader.esm", "siblings-reader.esm"),
    ] {
        sources.insert_file(path, std::fs::read_to_string(fixture(source)).unwrap());
    }
    let err = earthsci_ast::resolve_refs(
        &root.to_string(),
        "/root.esm",
        &sources,
        &Default::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("lift_over_unsupported") && err.contains("Reader") && err.contains("Source"),
        "{err}"
    );
}

#[test]
fn writing_a_lift_refuses_a_bare_sibling_array_in_an_operator() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = document("siblings-bare-array-host.esm");
    let mut leaf = document("siblings-bare-array-reader.esm");
    leaf["esm"] = json!("2.7.0");
    let reader = &mut leaf["models"]["Reader"];
    let rhs = reader["equations"][0]["rhs"].take();
    reader["operators"] = json!({"read": {"params": [], "body": rhs}});
    reader["equations"][0]["rhs"] = json!({
        "op": "apply_operator", "args": [], "name": "read", "bindings": {}
    });
    let path = dir.path().join("reader.esm");
    std::fs::write(&path, leaf.to_string()).unwrap();
    host["models"]["Reader"]["ref"] = json!(path);
    let err = to_json(&recording(&host).unwrap()).unwrap_err().to_string();
    for part in ["lift_over_unsupported", "Reader", "Shared.prof"] {
        assert!(err.contains(part), "{err}");
    }
}

#[test]
fn recorded_shapes_follow_a_doubling_operator_chain() {
    check_doubling_operator_chain(false);
}

#[test]
fn recorded_shapes_ignore_contracted_axes_in_a_doubling_operator_chain() {
    check_doubling_operator_chain(true);
}

fn check_doubling_operator_chain(contracted: bool) {
    let mut host = document("siblings-unlifted-host.esm");
    let params: Vec<_> = (0..30).map(|i| format!("p{i}")).collect();
    let apply = |name, bindings| json!({"op": "apply_operator", "name": name, "args": [], "bindings": bindings});
    let forward: serde_json::Map<_, _> = params.iter().map(|p| (p.clone(), json!(p))).collect();
    let (first, second, args) = if contracted {
        host["index_sets"]["other_lev"] = host["index_sets"]["lev"].clone();
        let mut args: Vec<_> = params
            .iter()
            .map(|param| {
                json!({
                    "op": "faq", "args": [], "output_idx": [],
                    "ranges": {"k": {"from": param}}, "expr": 1
                })
            })
            .collect();
        args.push(json!("F"));
        ("lev", "other_lev", args)
    } else {
        host["models"]["Host"]["variables"]["G"] = host["models"]["Host"]["variables"]["F"].clone();
        ("F", "G", params.iter().map(|param| json!(param)).collect())
    };
    let mut operators = serde_json::Map::new();
    operators.insert(
        "step0".to_string(),
        json!({"params": params, "body": {"op": "+", "args": args}}),
    );
    // Each level changes one slot, yielding 2^30 distinct name tuples at
    // step0. The fields have the same shape, and the alternative axes are
    // contracted, so either case needs only one shape tuple at step0.
    for (i, param) in params.iter().enumerate() {
        let mut other = forward.clone();
        other.insert(param.clone(), json!(second));
        operators.insert(
            format!("step{}", i + 1),
            json!({
                "params": params, "body": {"op": "+", "args": [
                    apply(format!("step{i}"), forward.clone()), apply(format!("step{i}"), other)
                ]}
            }),
        );
    }
    let rhs = apply(
        "step30".to_string(),
        params.iter().map(|p| (p.clone(), json!(first))).collect(),
    );
    host["models"]["Host"]["operators"] = json!(operators);
    host["models"]["Host"]["variables"]["forcing"] = json!({"type": "unknown", "units": "1"});
    let equations = json!([{"lhs": "forcing", "rhs": rhs}]);
    host["coupling"][0]["from"] = json!("Host.forcing");
    if !contracted {
        host["models"]["Host"]["equations"] = equations.clone();
    }
    let mut recorded = recording(&host).unwrap();
    if contracted {
        // The loader validates each distinct range instance, including
        // contracted ranges. Attach the call to the loaded registry so this
        // regression exercises the shape queries during flattening.
        recorded.models.as_mut().unwrap()["Host"].equations =
            serde_json::from_value(equations).unwrap();
    }
    let flat = flatten(&recorded).unwrap();
    assert!(flat.lifted[0].inputs["Reader.a"].per_cell);
}

#[test]
fn recorded_lifts_read_join_keys_from_called_operators() {
    let dir = tempfile::tempdir().unwrap();
    let reader = dir.path().join("reader.esm");
    std::fs::write(
        &reader,
        json!({
            "esm": "2.7.0",
            "metadata": {"name": "reader", "description": "Count matching keys."},
            "index_sets": {
                "keys": {"kind": "interval", "size": 1},
                "lev": {"kind": "interval", "size": 3}
            },
            "models": {"Reader": {
                "variables": {
                    "want": {"type": "parameter", "units": "1", "shape": ["keys"], "default": [10]},
                    "y": {"type": "unknown", "units": "1", "default": 0}
                },
                "operators": {
                    "count": {"params": [], "body": {
                        "op": "faq", "args": [], "output_idx": [],
                        "ranges": {"k": {"from": "keys"}, "r": {"from": "lev"}},
                        "semiring": "sum_product", "expr": 1,
                        "join": [{"on": [["want", "Shared.prof"]]}]
                    }}
                },
                "equations": [{
                    "lhs": {"op": "D", "args": ["y"], "wrt": "t"},
                    "rhs": {"op": "apply_operator", "args": [], "name": "count", "bindings": {}}
                }]
            }}
        })
        .to_string(),
    )
    .unwrap();
    let mut host = document("siblings-unlifted-host.esm");
    host["esm"] = json!("2.7.0");
    host["models"]["Reader"]["ref"] = json!(reader);
    host.as_object_mut().unwrap().remove("coupling");
    let file = recording(&host).unwrap();
    let flat = flatten(&file).unwrap();
    let cell = &flat.lifted[0];
    assert!(!cell.inputs["Shared.prof"].per_cell);
    assert_eq!(cell.inputs.len(), 1);
    let prob = problem(&bound_cell(&file, cell, &[0]), Compiler::Interpreter).unwrap();
    assert_eq!(tendencies(&prob).unwrap()["Reader.y"][[]], 1.0);

    let source = dir.path().join("source.esm");
    std::fs::write(
        &source,
        json!({
            "esm": "2.7.0",
            "metadata": {"name": "source", "description": "Supply the keys."},
            "index_sets": {"lev": {"kind": "interval", "size": 3}},
            "models": {"Shared": host["models"]["Shared"]}
        })
        .to_string(),
    )
    .unwrap();
    host["models"]["Shared"] = json!({"ref": source, "lift_over": ["x"]});
    let err = write_lifts(&recording(&host).unwrap())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("lift_over_unsupported") && err.contains("Reader") && err.contains("Shared"),
        "{err}"
    );
}

#[test]
fn a_called_join_uses_the_effective_index_set_name() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.esm");
    let reader = dir.path().join("reader.esm");
    let mut host = document("siblings-unlifted-host.esm");
    std::fs::write(
        &source,
        json!({
            "esm": "2.7.0", "metadata": {"name": "source"},
            "index_sets": {"lev": {"kind": "interval", "size": 3}},
            "models": {"Shared": host["models"]["Shared"]}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        &reader,
        json!({
            "esm": "2.7.0", "metadata": {"name": "reader"},
            "index_sets": {
                "Shared.keys": {"kind": "interval", "size": 2},
                "lev": {"kind": "interval", "size": 3}
            },
            "models": {"Reader": {
                "variables": {"y": {"type": "unknown", "units": "1", "default": 0}},
                "operators": {"count": {"params": ["axis"], "body": {
                    "op": "faq", "args": [], "output_idx": [],
                    "ranges": {"k": {"from": "axis"}, "r": {"from": "lev"}},
                    "semiring": "sum_product", "expr": 1,
                    "join": [{"on": [["Shared.keys", "r"]]}]
                }}},
                "equations": [{
                    "lhs": {"op": "D", "args": ["y"], "wrt": "t"},
                    "rhs": {"op": "apply_operator", "args": [], "name": "count",
                            "bindings": {"axis": "Shared.keys"}}
                }]
            }}
        })
        .to_string(),
    )
    .unwrap();
    host["esm"] = json!("2.7.0");
    host["models"]["Shared"] = json!({"ref": source, "lift_over": ["x"]});
    host["models"]["Reader"]["ref"] = json!(reader);
    host.as_object_mut().unwrap().remove("coupling");
    let file = recording(&host).unwrap();
    write_lifts(&file).unwrap().unwrap();
    let flat = flatten(&file).unwrap();
    assert!(flat.lifted.iter().all(|cell| cell.inputs.is_empty()));
}

#[test]
fn a_dotted_location_is_not_a_sibling_read() {
    let name = "siblings-location-host.esm";
    load_path(fixture(name)).unwrap();
    let file = record(name);
    let flat = flatten(&file).unwrap();
    assert!(flat.lifted[0].inputs.is_empty());
    write_lifts(&file).unwrap().unwrap();
}

fn mount_test_column(doc: &mut Value, name: &str, model: Value) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("{name}.esm"));
    std::fs::write(
        &path,
        json!({
            "esm": "2.5.0", "metadata": {"name": name}, "models": {"Col": model}
        })
        .to_string(),
    )
    .unwrap();
    doc["models"]["Col"]["ref"] = json!(path);
    dir
}

fn small_host() -> Value {
    json!({
        "esm": "2.5.0", "metadata": {"name": "recorded_lift"},
        "index_sets": {"x": {"kind": "interval", "size": 2}},
        "models": {"Col": {"lift_over": ["x"]}}
    })
}

#[test]
fn a_recorded_axis_must_be_declared_by_the_host() {
    let mut doc = document("host.esm");
    doc["models"]["Col"]["lift_over"] = json!(["misspelled"]);
    let err = recording(&doc).unwrap_err().to_string();
    assert!(
        err.contains("undefined_index_set") && err.contains("misspelled"),
        "{err}"
    );
}

#[test]
fn a_guess_keeps_its_external_input() {
    let mut doc = small_host();
    let _column = mount_test_column(
        &mut doc,
        "guess_input",
        json!({
            "variables": {"y": {"type": "unknown", "units": "1"}},
            "guesses": {"y": "Shared.initial"},
            "equations": [
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": {"op": "-", "args": ["y"]}}
            ]
        }),
    );
    doc["models"]["Shared"] = json!({
        "variables": {"initial": {"type": "parameter", "units": "1", "default": 3}},
        "equations": []
    });
    let file = recording(&doc).unwrap();
    let flat = flatten(&file).unwrap();
    let cell = &flat.lifted[0];
    assert!(cell.inputs.contains_key("Shared.initial"));
    assert!(cell.system.parameters.contains_key("Shared.initial"));
    assert!(matches!(&cell.system.guesses["Col.y"], Expr::Variable(n) if n == "Shared.initial"));
}

#[test]
fn an_initial_condition_keeps_its_external_input() {
    let mut doc = small_host();
    let _column = mount_test_column(
        &mut doc,
        "initial_input",
        json!({
            "variables": {"y": {"type": "unknown", "units": "1"}},
            "equations": [
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": {"op": "-", "args": ["y"]}},
                {"lhs": {"op": "ic", "args": ["y"]}, "rhs": "Shared.initial"}
            ]
        }),
    );
    doc["models"]["Shared"] = json!({
        "variables": {"initial": {"type": "parameter", "units": "1", "default": 3}},
        "equations": []
    });
    let file = recording(&doc).unwrap();
    let flat = flatten(&file).unwrap();
    let cell = &flat.lifted[0];
    assert!(cell.inputs.contains_key("Shared.initial"));
    assert!(cell.system.parameters.contains_key("Shared.initial"));
    assert_eq!(cell.system.field_ics.len(), 1);
    let system = bound_cell(&file, cell, &[0]);
    let prob = problem(&system, Compiler::Interpreter).unwrap();
    assert_eq!(earthsci_ast::initial_state(&prob).unwrap(), vec![3.0]);
}

#[test]
fn a_comment_is_not_a_sibling_read() {
    let mut doc = document("siblings-host.esm");
    let _column = mount_test_column(
        &mut doc,
        "comment_only",
        json!({
            "variables": {"y": {"type": "unknown", "units": "1", "default": 0}},
            "equations": [{"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": 1,
                          "_comment": "Source.v"}]
        }),
    );
    doc["models"]["Reader"]["ref"] = doc["models"]["Col"]["ref"].clone();
    doc["models"].as_object_mut().unwrap().remove("Col");
    load_document_with_options(&doc, &LoadOptions::default()).unwrap();
    write_lifts(&recording(&doc).unwrap()).unwrap();
}

#[test]
fn shared_maps_preserve_host_field_reads_and_distinct_targets() {
    let mut doc = small_host();
    let param = json!({"type": "parameter", "units": "1", "default": 0});
    let _column = mount_test_column(
        &mut doc,
        "map_targets",
        json!({
            "variables": {"a_b": param, "_lift_source_0": param},
            "equations": [],
            "subsystems": {"a": {"variables": {"b": param}, "equations": []}}
        }),
    );
    doc["models"]["Host"] = json!({
        "variables": {"rate": param, "other": param, "total": {"type": "unknown", "units": "1"}},
        "equations": [{"lhs": "total", "rhs": {"op": "faq", "args": [],
            "output_idx": [], "ranges": {"i": {"from": "x"}},
            "expr": {"op": "index", "args": ["Col.a_b", "i"]}}}]
    });
    doc["coupling"] = json!([
        {"type": "variable_map", "from": "Host.rate", "to": "Col.a_b", "transform": "param_to_var"},
        {"type": "variable_map", "from": "Host.other", "to": "Col.a.b", "transform": "param_to_var"}
    ]);
    let flat = flatten(&recording(&doc).unwrap()).unwrap();
    let cell = &flat.lifted[0];
    for (target, source) in [("Col.a_b", "Host.rate"), ("Col.a.b", "Host.other")] {
        assert_eq!(cell.inputs[target].source, Expr::Variable(source.into()));
        assert!(!cell.inputs[target].per_cell);
        assert_eq!(cell.variables[target].shape.as_deref().unwrap(), ["x"]);
    }
    assert!(cell.variables.contains_key("Col._lift_source_0"));
    assert_eq!(flat.equations.len(), 1);
    assert_eq!(flat.equation_contributions.len(), 1);
    assert!(
        serde_json::to_string(&flat.equations[0])
            .unwrap()
            .contains("Col.a_b")
    );
}

#[test]
fn a_subsystem_lift_refuses_a_read_of_a_lifted_top_level_component() {
    let path = fixture("siblings-subsystem-host.esm");
    let options = LoadOptions {
        base_path: path.parent().map(std::path::Path::to_path_buf),
        ..Default::default()
    };
    for refusal in [
        load_path(&path).unwrap_err(),
        load_document_recording_lifts(&document("siblings-subsystem-host.esm"), &options)
            .unwrap_err(),
    ] {
        let message = refusal.to_string();
        assert!(message.contains("lift_over_unsupported"), "{message}");
        assert!(message.contains("lifted sibling 'Source'"), "{message}");
    }
}

#[test]
fn named_maps_cannot_form_a_cycle_across_a_recorded_lift() {
    let mut doc = small_host();
    let _column = mount_test_column(
        &mut doc,
        "map_cycle",
        json!({
            "variables": {"a": {"type": "parameter", "units": "1", "default": 0}},
            "equations": []
        }),
    );
    doc["models"]["Host"] = json!({
        "variables": {"k": {"type": "parameter", "units": "1", "shape": ["x"], "default": [1, 2]}},
        "equations": []
    });
    doc["coupling"] = json!([
        {"type": "variable_map", "from": "Host.k", "to": "Col.a", "transform": "param_to_var"},
        {"type": "variable_map", "from": "Col.a", "to": "Host.k", "transform": "param_to_var"}
    ]);
    let recorded = recording(&doc).unwrap();
    let rewritten = load_document_with_options(&doc, &LoadOptions::default()).unwrap();
    for file in [recorded, rewritten] {
        assert!(matches!(
            flatten(&file),
            Err(earthsci_ast::FlattenError::VariableMapCycle { .. })
        ));
    }
}

#[test]
fn map_transform_uses_the_lifted_receivers_registry() {
    let mut doc = small_host();
    let column = mount_test_column(
        &mut doc,
        "map_registry",
        json!({
            "variables": {"a": {"type": "parameter", "units": "1", "default": 0}},
            "operators": {"scale": {"params": ["v"], "body": {"op": "*", "args": [2, "v"]}}},
            "equations": []
        }),
    );
    doc["models"]["Host"] = json!({
        "variables": {
            "F": {"type": "parameter", "units": "1", "shape": ["x"], "default": [3, 4]},
            "G": {"type": "unknown", "units": "1", "shape": ["x"]}
        },
        "operators": {"scale": {"params": ["v"], "body": {"op": "*", "args": [3, "v"]}}},
        "equations": [{"lhs": "G", "rhs": {"op": "apply_operator", "name": "scale",
                       "bindings": {"v": "F"}, "args": []}}]
    });
    doc["coupling"] = json!([{"type": "variable_map", "from": "Host.F", "to": "Col.a",
        "transform": {"op": "apply_operator", "name": "scale", "bindings": {"v": "Host.F"}, "args": []}}]);
    check_map_transform_registry(&doc);

    let assembly = column.path().join("assembly.esm");
    std::fs::write(
        &assembly,
        json!({
            "esm": "2.5.0",
            "metadata": {"name": "assembly"},
            "models": {"MountedColumn": {"ref": "map_registry.esm"}}
        })
        .to_string(),
    )
    .unwrap();
    doc["models"]["Col"]["ref"] = json!(assembly);
    check_map_transform_registry(&doc);
}

fn check_map_transform_registry(doc: &Value) {
    let file = recording(doc).unwrap();
    let written = load_document_with_options(doc, &LoadOptions::default()).unwrap();
    assert_eq!(to_json(&file).unwrap(), to_json(&written).unwrap());
    let mut flat = flatten(&file).unwrap();
    let cell = flat.lifted.pop().unwrap();
    assert!(cell.inputs["Col.a"].per_cell);
    probe(&mut flat, "Host.G", "Host.g_probe", &["x".into()]);
    probe(&mut flat, "Host.F", "Host.map_probe", &["x".into()]);
    let rhs = cell.inputs["Col.a"].source.clone();
    flat.equations.last_mut().unwrap().rhs = rhs.clone();
    flat.equation_contributions.last_mut().unwrap()[0].expr = rhs;
    let got = tendencies(&problem(&flat, Compiler::Interpreter).unwrap()).unwrap();
    assert_eq!(got["Host.map_probe"].as_slice().unwrap(), [6.0, 8.0]);
    assert_eq!(got["Host.g_probe"].as_slice().unwrap(), [9.0, 12.0]);
}

#[test]
fn shape_inference_keeps_a_compact_definition_graph() {
    let mut file = record("host.esm");
    let call = |name: String, value: Value| json!({"op": "apply_operator", "name": name, "bindings": {"v": value}, "args": []});
    let mut operators = serde_json::Map::new();
    operators.insert("T0".into(), json!({"params": ["v"], "body": "v"}));
    for i in 1..=26 {
        let prev = call(format!("T{}", i - 1), json!("v"));
        operators.insert(
            format!("T{i}"),
            json!({"params": ["v"],
            "body": {"op": "+", "args": [prev, prev]}}),
        );
    }
    file.component_templates.as_mut().unwrap()["models.Col"]
        .as_object_mut()
        .unwrap()
        .extend(operators);
    let col = &mut file.models.as_mut().unwrap()["Col"];
    col.variables.insert(
        "deep".into(),
        serde_json::from_value(json!({"type": "unknown", "units": "1"})).unwrap(),
    );
    col.equations.push(
        serde_json::from_value(json!({"lhs": "deep", "rhs": call("T26".into(), json!("a"))}))
            .unwrap(),
    );
    let flat = flatten(&file).unwrap();
    assert_eq!(
        flat.lifted[0].variables["Col.deep"]
            .shape
            .as_deref()
            .unwrap(),
        ["x", "y", "lev"]
    );
}

/// A reaction system in the recorded form (esm-spec §4.7, "Evaluation per
/// cell"): the cell holds it as authored, so the cell of a system joined to a
/// lifted model is the pair mounted without the lift.
#[test]
fn a_cell_holds_a_lifted_reaction_system_as_authored() {
    let file = record("reactions-host.esm");
    let flat = flatten(&file).unwrap();
    let cell = &flat.lifted[0];
    assert_eq!(cell.components, ["Col", "Chem"]);
    let shape = |name: &str| cell.variables[name].shape.clone().unwrap_or_default();
    assert_eq!(shape("Col.A"), ["x", "lev"]);
    assert_eq!(shape("Chem.k"), ["x"]);
    let inputs: Vec<(&str, bool)> = cell
        .inputs
        .iter()
        .map(|(name, input)| (name.as_str(), input.per_cell))
        .collect();
    assert_eq!(inputs, [("Col.source", true), ("Chem.k", true)]);
    // The host sees the lifted fields and has no equation for them.
    assert!(flat.equations.is_empty(), "{:?}", flat.equations);

    let mut alone = document("reactions-host.esm");
    alone["index_sets"].as_object_mut().unwrap().remove("x");
    alone["models"].as_object_mut().unwrap().remove("Host");
    alone["models"]["Col"]
        .as_object_mut()
        .unwrap()
        .remove("lift_over");
    alone["reaction_systems"]["Chem"]
        .as_object_mut()
        .unwrap()
        .remove("lift_over");
    alone["coupling"].as_array_mut().unwrap().truncate(1);
    let alone = flatten(&recording(&alone).unwrap()).unwrap();
    assert!(alone.lifted.is_empty());
    let system = &cell.system;
    assert_eq!(
        serde_json::to_value(&system.equations).unwrap(),
        serde_json::to_value(&alone.equations).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&system.state_variables).unwrap(),
        serde_json::to_value(&alone.state_variables).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&system.parameters).unwrap(),
        serde_json::to_value(&alone.parameters).unwrap()
    );

    // D(A) = source - k A and D(B) = k A - sink B, from A = 1 and B = 0.
    let want = [([0.5, 1.5, 2.5], 0.5), ([2.0, 3.0, 4.0], 2.0)];
    for compiler in COMPILERS {
        for (x, (a, b)) in want.iter().enumerate() {
            let prob = problem(&bound_cell(&file, cell, &[x]), compiler).unwrap();
            let got = tendencies(&prob).unwrap();
            let values = |name: &str| got[name].iter().copied().collect::<Vec<f64>>();
            assert_eq!(values("Col.A"), a, "{compiler:?}, x = {x}");
            assert_eq!(values("Col.B"), [*b; 3], "{compiler:?}, x = {x}");
        }
    }
    for refusal in [
        to_json(&file).unwrap_err().to_string(),
        write_lifts(&file).unwrap_err().to_string(),
        load_path(fixture("reactions-host.esm"))
            .unwrap_err()
            .to_string(),
    ] {
        assert!(
            refusal.contains("lift_over_unsupported") && refusal.contains("reactions"),
            "{refusal}"
        );
    }
}

/// A reaction system lifted over other axes cannot join a lifted model; one
/// that is not lifted adds its terms over the whole field.
#[test]
fn a_reaction_system_joins_a_cell_only_over_the_same_axes() {
    let mut doc = document("reactions-host.esm");
    doc["index_sets"]["y"] = json!({"kind": "interval", "size": 2});
    doc["reaction_systems"]["Chem"]["lift_over"] = json!(["y"]);
    let refusal = flatten(&recording(&doc).unwrap()).unwrap_err().to_string();
    assert!(
        refusal.contains("lift_over_unsupported")
            && refusal.contains("coupling entry 0 (operator_compose)"),
        "{refusal}"
    );
    let edge = doc["reaction_systems"]["Chem"].as_object_mut().unwrap();
    edge.remove("lift_over");
    let flat = flatten(&recording(&doc).unwrap()).unwrap();
    for name in ["Col.A", "Col.B"] {
        assert!(flat.state_variables.contains_key(name), "{name}");
    }
}

#[test]
fn the_host_reads_a_lifted_reaction_species() {
    let mut doc = document("reactions-host.esm");
    let host = &mut doc["models"]["Host"];
    host["variables"]["seen"] = json!({"type": "unknown", "units": "1"});
    host["equations"] = json!([{"lhs": "seen", "rhs": "Chem.A"}]);

    let flat = flatten(&recording(&doc).unwrap()).unwrap();
    assert_eq!(flat.observed_named_axes()["Host.seen"], ["x"]);
    assert_eq!(flat.equations.len(), 1);
    assert_eq!(flat.equations[0].lhs, Expr::Variable("Host.seen".into()));
    assert_eq!(flat.equations[0].rhs, Expr::Variable("Chem.A".into()));
}

#[test]
fn malformed_regions_in_recorded_reactions_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mechanism.esm");
    let mut host = document("reactions-host.esm");
    host["reaction_systems"]["Chem"]["ref"] = json!(path);
    let bad = json!({"op": "makearray", "args": [], "regions": [[[1, 2]]],
        "values": [{"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "ranges": {"i": [1, 2], "j": [1, 2]}, "expr": "k"}]});
    for site in ["rate", "constraint rhs", "constraint lhs"] {
        let mut doc = document("reactions-mechanism.esm");
        let chem = &mut doc["reaction_systems"]["Chem"];
        if site == "rate" {
            chem["reactions"][0]["rate"] = bad.clone();
        } else if site == "constraint rhs" {
            chem["constraint_equations"] = json!([{"lhs": "A", "rhs": bad}]);
        } else {
            chem["constraint_equations"] =
                json!([{"lhs": {"op": "index", "args": [bad, 1]}, "rhs": 0}]);
        }
        std::fs::write(&path, doc.to_string()).unwrap();
        let refusal = recording(&host).expect_err(site).to_string();
        assert!(
            refusal.contains("lift_over_unsupported") && refusal.contains("region value of rank 2"),
            "{site}: {refusal}"
        );
    }
}
