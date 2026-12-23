//! esm-spec §4.7, *Evaluation per cell*: a component mounted with `lift_over`
//! and kept as authored. One cell of it, evaluated on that cell's inputs,
//! gives the values and the faults of the lifted equations, which the default
//! load writes; and emitting the document writes them.
#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;

use earthsci_ast::{
    Compiler, EsmFile, Expr, LiftedCell, LoadOptions, Model, ModelVariable, ProblemOptions,
    Subsystem, esm_problem, flatten, load_document_recording_lifts, load_document_with_options,
    load_path, rhs_program, to_json, write_lifts,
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
    for model in doc["models"].as_object_mut().unwrap().values_mut() {
        if let Some(edge) = model.get("ref").and_then(Value::as_str) {
            model["ref"] = json!(path.with_file_name(edge));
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

fn problem(file: &EsmFile, compiler: Compiler) -> Result<earthsci_ast::EsmProblem, String> {
    let options = ProblemOptions {
        compiler: Some(compiler),
        ..Default::default()
    };
    esm_problem(file, (0.0, 1.0), options).map_err(|e| e.to_string())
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

/// The document of one cell, its inputs set to the host's values at `at`.
fn cell_document(host: &EsmFile, cell: &LiftedCell, at: &[usize]) -> EsmFile {
    let mut doc = (*cell.document).clone();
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
        let (component, path) = name.split_once('.').unwrap();
        let model = &mut doc.models.as_mut().unwrap()[component];
        variable(model, path).default = Some(serde_json::from_value(value).unwrap());
    }
    doc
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

/// `D(probe) = v` for each unknown `v` of a component with no tendency, so
/// that the right-hand side gives its value. `lead` are axes in front of the
/// shape `own` gives.
fn probe(file: &mut EsmFile, cell: &LiftedCell, lead: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for name in cell.system.observed_variables.keys() {
        let (component, path) = name.split_once('.').unwrap();
        if !cell.components.iter().any(|c| c == component) {
            continue;
        }
        let shape = &cell.variables[name].shape.clone().unwrap_or_default()[lead..];
        let probe = format!("probe_{}", path.replace('.', "_"));
        let model = &mut file.models.as_mut().unwrap()[component];
        let mut decl = json!({"type": "unknown", "units": "1", "default": 0.0});
        if !shape.is_empty() {
            decl["shape"] = json!(shape);
        }
        model
            .variables
            .insert(probe.clone(), serde_json::from_value(decl).unwrap());
        model.equations.push(
            serde_json::from_value(
                json!({"lhs": {"op": "D", "args": [probe], "wrt": "t"}, "rhs": path}),
            )
            .unwrap(),
        );
        out.push((name.clone(), format!("{component}.{probe}")));
    }
    out
}

/// Every value of the lifted equations is the one a cell evaluated alone
/// gives, bit for bit: observeds and tendencies, under both compilers.
fn assert_cells_give_the_lift(name: &str) {
    let written = load_path(fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let recorded = record(name);
    let flat = flatten(&recorded).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert!(!flat.lifted.is_empty(), "{name} records a lift");
    for cell in &flat.lifted {
        let mut whole_doc = written.clone();
        let probes = probe(&mut whole_doc, cell, 0);
        for compiler in COMPILERS {
            let whole = problem(&whole_doc, compiler).unwrap_or_else(|e| panic!("{name}: {e}"));
            let whole = tendencies(&whole).unwrap();
            for at in cells(&recorded, cell) {
                let mut doc = cell_document(&written, cell, &at);
                assert_eq!(probe(&mut doc, cell, cell.over.len()), probes);
                let one = problem(&doc, compiler).unwrap_or_else(|e| panic!("{name}: {e}"));
                let one = tendencies(&one).unwrap();
                assert!(probes.iter().all(|(_, p)| one.contains_key(p)), "{name}");
                for (state, got) in &one {
                    assert_eq!(
                        at_cell(got, &[]),
                        at_cell(&whole[state], &at),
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
            let one = problem(&cell_document(file, cell, at), compiler)?;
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

#[test]
fn a_term_from_outside_is_refused_by_its_entry() {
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
    for part in [
        "lift_over_unsupported",
        "coupling entry 2 (operator_compose)",
        "Transport",
    ] {
        assert!(refusal.contains(part), "{refusal}");
    }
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
    let prob = problem(&cell_document(&file, cell, &[0]), Compiler::Interpreter).unwrap();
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
    let prob = problem(&cell_document(&file, cell, &[0]), Compiler::Interpreter).unwrap();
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
