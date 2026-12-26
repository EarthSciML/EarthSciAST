//! Named, switchable optimization passes at the Problem (esm-libraries-spec
//! §2.5.14, API_SPEC §5.8 "`passes`"): `ProblemOptions::passes` reaches the
//! build, a solve with any one backend pass off (or all of them) has the bits
//! of the default build, and the compiler report lists the document passes
//! and then the backend passes of the backend that built the right-hand side.
//! The tape-level check against the per-cell oracle, per pass and per
//! executor, is `simulate_array/tape/passes_tests.rs`.

#![cfg(all(feature = "solve", not(target_arch = "wasm32")))]

use earthsci_ast::{
    AxisCut, Compiler, Decomposition, EsmProblem, LaneKind, PassLevel, PassRecord, PassSwitches,
    ProblemOptions, Rhs, RhsSelection, SolveOptions, TileBox, esm_problem, observed_field,
    optimization_passes, rhs_program, solve,
};
use serde_json::{Value, json};

use crate::common;

const FIXTURE: &str = "bench/interp_bracket/interp_bracket_const_compose_N59.esm";

fn build(compiler: Compiler, passes: PassSwitches) -> EsmProblem {
    let path = common::repo_root().join(FIXTURE);
    esm_problem(
        path.as_path(),
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(compiler),
            passes,
            rhs: Rhs::Always,
            ..Default::default()
        },
    )
    .expect("builds")
}

fn bits(p: &EsmProblem) -> Vec<Vec<u64>> {
    let opts = SolveOptions {
        saveat: Some(vec![0.0, 0.5, 1.0]),
        ..Default::default()
    };
    solve(p, &opts)
        .expect("solves")
        .state
        .iter()
        .map(|r| r.iter().map(|x| x.to_bits()).collect())
        .collect()
}

fn backend_passes() -> impl Iterator<Item = &'static str> {
    optimization_passes()
        .iter()
        .filter(|p| p.level == PassLevel::Backend)
        .map(|p| p.name)
}

#[test]
fn the_report_lists_document_passes_then_the_tape_passes() {
    let p = build(Compiler::Native, PassSwitches::new());
    let report = p.compiler_report();
    let names: Vec<_> = report.passes().iter().map(|r| r.name).collect();
    let want: Vec<_> = optimization_passes()
        .iter()
        .filter(|i| i.level == PassLevel::Document || i.backends.contains(&"tape"))
        .map(|i| i.name)
        .collect();
    assert_eq!(names, want);
    let pd = report.pass("projection_pushdown").unwrap();
    assert_eq!(
        (pd.level, pd.backend, pd.ran),
        (PassLevel::Document, None, false)
    );
    for r in report
        .passes()
        .iter()
        .filter(|r| r.level == PassLevel::Backend)
    {
        assert_eq!(r.backend, Some("tape"), "{}", r.name);
        let default_on = optimization_passes()
            .iter()
            .find(|i| i.name == r.name)
            .unwrap()
            .default_on;
        assert_eq!(r.ran, default_on, "{} runs by its default", r.name);
    }
    assert!(report.pass("count_fold").unwrap().fired > 0);
    // Power lowering runs by default; the fixture has no power it rewrites.
    let pl = report.pass("power_lowering").unwrap();
    assert_eq!(
        (pl.level, pl.backend, pl.ran, pl.fired),
        (PassLevel::Document, None, true, 0)
    );
    // So does simplification.
    let sp = report.pass("simplification").unwrap();
    assert_eq!(
        (sp.level, sp.backend, sp.ran),
        (PassLevel::Document, None, true)
    );
}

#[test]
fn the_interpreter_reports_only_the_document_passes() {
    let p = build(Compiler::Interpreter, PassSwitches::new());
    let names: Vec<_> = p
        .compiler_report()
        .passes()
        .iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(
        names,
        ["projection_pushdown", "power_lowering", "simplification"]
    );
}

#[test]
fn a_state_free_reduction_reports_its_tape_passes() {
    let doc = json!({
        "esm": "2.0.0", "metadata": {"name": "StaticCount"},
        "models": {"M": {
            "variables": {"n": {"type": "unknown"}},
            "equations": [{"lhs": "n", "rhs": {
                "op": "faq", "args": [], "output_idx": [], "ranges": {"j": [1, 3]},
                "reduce": "+", "expr": {"op": "ifelse", "args": [
                    {"op": "<=", "args": [{"op": "index", "args": [
                        {"op": "const", "args": [], "value": [1, 2, 3]}, "j"
                    ]}, "t"]}, 1, 0
                ]}
            }}]
        }}
    });
    for enabled in [true, false] {
        let prob = esm_problem(
            &doc,
            (2.0, 3.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                passes: PassSwitches::new().with("count_fold", enabled).unwrap(),
                ..Default::default()
            },
        )
        .expect("builds without a right-hand side");
        assert_eq!(
            observed_field(&prob, "M.n").unwrap()[ndarray::IxDyn(&[])],
            2.0
        );
        let report = prob.compiler_report();
        assert_eq!(report.passes()[0].name, "projection_pushdown");
        let count = report
            .pass("count_fold")
            .expect("the static tape reports its passes");
        assert_eq!(count.ran, enabled);
        assert_eq!(count.fired, u64::from(enabled));
    }
}

#[test]
fn each_backend_pass_off_solves_to_the_same_bits() {
    let reference = bits(&build(Compiler::Native, PassSwitches::new()));
    for name in backend_passes() {
        let p = build(
            Compiler::Native,
            PassSwitches::new().with(name, false).unwrap(),
        );
        let r = p.compiler_report().pass(name).expect("reported");
        assert!(!r.ran && r.fired == 0, "{name}: {r:?}");
        assert_eq!(bits(&p), reference, "{name} off");
    }
    let all_off = build(
        Compiler::Native,
        PassSwitches::new().all_off(PassLevel::Backend),
    );
    assert_eq!(bits(&all_off), reference, "every backend pass off");
}

#[test]
fn switches_name_passes_and_nothing_else() {
    assert!(PassSwitches::parse("no_such_pass=off").is_err());
    assert!(PassSwitches::parse("fuse=maybe").is_err());
    assert!(PassSwitches::new().with("no_such_pass", true).is_err());
    let s = PassSwitches::parse("fuse=off, count_fold=on").unwrap();
    assert_eq!(s.is_on("fuse"), Ok(false));
    assert_eq!(s.is_on("count_fold"), Ok(true));
    assert_eq!(
        s.is_on("narrow"),
        Ok(true),
        "a pass not named runs at its default"
    );
    assert_eq!(PassSwitches::parse(&s.to_string()).unwrap(), s);
    for text in [
        "read_axes.min_saved=256",
        "fuse=off,read_axes.min_saved=256",
    ] {
        let s = PassSwitches::parse(text).unwrap();
        assert_eq!(s.read_axes_min_saved(), 256);
        assert_eq!(s.to_string(), text);
    }
    assert!(PassSwitches::parse("read_axes.min_saved=few").is_err());
    for text in [
        "state_layout.min_row=64",
        "fuse=off,state_layout.min_row=64",
    ] {
        let s = PassSwitches::parse(text).unwrap();
        assert_eq!(s.state_layout_min_row(), 64);
        assert_eq!(s.to_string(), text);
    }
    assert!(PassSwitches::parse("state_layout.min_row=few").is_err());
    for text in [
        "read_axes.min_saved=256,state_layout.min_row=64",
        "fuse=off,read_axes.min_saved=256,state_layout.min_row=64",
    ] {
        let s = PassSwitches::parse(text).unwrap();
        assert_eq!(s.read_axes_min_saved(), 256);
        assert_eq!(s.state_layout_min_row(), 64);
        assert_eq!(s.to_string(), text);
    }
    assert_eq!(PassSwitches::default(), PassSwitches::new());
}

// ---- programs built from a Problem -----------------------------------------
//
// Every program built from a Problem (`rhs_program`, a selection, a tile, a
// lane program, a cell program) builds under the Problem's switches and
// carries its own records: a pass switched off at the Problem did not run for
// any of them, and each evaluates to the bits of the default build.

const NLEV: i64 = 4;
const NBIN: i64 = 3;

fn ix(v: &str, subs: &[&str]) -> Value {
    let mut args = vec![json!(v)];
    args.extend(subs.iter().map(|s| json!(s)));
    json!({"op": "index", "args": args})
}

fn faq(out: &[&str], ranges: &Value, expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": out, "ranges": ranges, "expr": expr})
}

/// Columns of `lev` × `bin` cells with an operator reference (esm-spec
/// §9.6.4) whose body reads a whole array at the cell, a level-dependent
/// parameter and a per-cell observed.
fn program_doc() -> Value {
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let kbi = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "i": {"from": "ion"}});
    let pair_body = json!({"op": "faq", "args": [], "output_idx": [],
        "ranges": {"i": {"from": "ion"}}, "reduce": "+",
        "expr": {"op": "*", "args": [ix("w", &["i"]), ix("n", &["k", "b", "i"])]}});
    let pair = json!({"op": "apply_operator", "args": [], "name": "pair",
        "bindings": {"n": "n", "k": "k", "b": "b", "w": "w"}});
    let d = |v: &str, out: &[&str], r: &Value| {
        faq(out, r, json!({"op": "D", "args": [ix(v, out)], "wrt": "t"}))
    };
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "program_passes", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN},
            "ion": {"kind": "interval", "size": 2}
        },
        "models": {"M": {
            "operators": {"pair": {"params": ["n", "k", "b", "w"], "body": pair_body}},
            "variables": {
                "n": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "ion"], "default": 1.0},
                "aw": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.7},
                "elec": {"type": "unknown", "units": "1", "shape": ["lev", "bin"]},
                "poor": {"type": "unknown", "units": "1", "shape": ["lev", "bin"]},
                "dz": {"type": "parameter", "units": "1", "shape": ["lev"],
                       "default": [1.0, 1.5, 2.25, 3.0]},
                "w": {"type": "parameter", "units": "1", "shape": ["ion"], "default": [0.5, 3.0]}
            },
            "equations": [
                {"lhs": "elec", "rhs": faq(&["k", "b"], &kb, pair)},
                {"lhs": "poor", "rhs": faq(&["k", "b"], &kb, json!({"op": "ifelse", "args": [
                    {"op": ">", "args": [ix("aw", &["k", "b"]), 0.5]}, 1.0, 0.0]}))},
                {"lhs": d("n", &["k", "b", "i"], &kbi), "rhs": faq(&["k", "b", "i"], &kbi,
                    json!({"op": "*", "args": [-0.1, ix("n", &["k", "b", "i"]), ix("dz", &["k"]),
                        {"op": "^", "args": [ix("aw", &["k", "b"]), 3]}]}))},
                {"lhs": d("aw", &["k", "b"], &kb), "rhs": faq(&["k", "b"], &kb,
                    json!({"op": "-", "args": [
                        {"op": "*", "args": [ix("elec", &["k", "b"]), ix("dz", &["k"])]},
                        {"op": "*", "args": [ix("aw", &["k", "b"]), ix("poor", &["k", "b"])]}]}))}
            ]
        }}
    })
}

fn varied(n: usize) -> Vec<f64> {
    (0..n)
        .map(|k| 0.1 + ((k * 7919) % 101) as f64 / 101.0)
        .collect()
}

fn to_bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// Each program built from a Problem under `passes`, by name: its records
/// and the bits it evaluates to on fixed inputs.
fn program_outputs(passes: PassSwitches) -> Vec<(&'static str, Vec<PassRecord>, Vec<u64>)> {
    let prob = esm_problem(
        &program_doc(),
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            passes,
            ..Default::default()
        },
    )
    .expect("builds");
    let prog = rhs_program(&prob).expect("program");
    let u = varied(prog.layout().u_len);
    let p = prog.parameter_vector(&Default::default()).unwrap();
    let forcing = prog.default_forcing();
    let mut out = vec![(
        "problem",
        prob.compiler_report().passes().to_vec(),
        Vec::new(),
    )];

    let mut du = vec![f64::NAN; u.len()];
    prog.eval_into(
        &u,
        &[],
        &p,
        0.0,
        &forcing,
        &mut du,
        &mut prog.new_workspace(),
    )
    .unwrap();
    out.push(("rhs_program", prog.passes().to_vec(), to_bits(&du)));

    let sel = prog.select(&RhsSelection::default()).expect("selection");
    let mut du = vec![f64::NAN; u.len()];
    sel.eval_into(
        &u,
        &[],
        &p,
        0.0,
        &forcing,
        &mut du,
        &mut sel.new_workspace(),
    )
    .unwrap();
    out.push(("select", sel.passes().to_vec(), to_bits(&du)));

    let dec = Decomposition {
        axes: vec![AxisCut {
            index_set: "lev".to_string(),
            period: None,
        }],
        faces: Vec::new(),
    };
    let bx = TileBox {
        owned: vec![("lev".to_string(), 2..=3)],
        storage: vec![("lev".to_string(), 2..=3)],
    };
    let tile = prog.tile(&dec, &bx).expect("tile");
    let tu = varied(tile.layout().u_len);
    let mut du = vec![f64::NAN; tu.len()];
    tile.eval_into(
        &tu,
        &vec![0.0; tile.layout().aux_len],
        &p,
        0.0,
        &forcing,
        &mut du,
        &mut tile.new_workspace(),
    )
    .unwrap();
    out.push(("tile", tile.passes().to_vec(), to_bits(&du)));

    let sets = vec!["lev".to_string(), "bin".to_string()];
    let cells = [2, 1, 4, 3, 1, 2];
    let lanes = prog
        .lanes(LaneKind::Columns { sets: sets.clone() }, 4)
        .expect("lane program");
    let lu = varied(lanes.layout().u_len);
    let mut du = vec![f64::NAN; lu.len()];
    lanes
        .eval_into(
            &lu,
            &vec![0.0; lanes.layout().aux_len],
            &p,
            0.0,
            &forcing,
            &cells,
            3,
            &mut du,
            &mut lanes.new_workspace(),
        )
        .unwrap();
    out.push(("lanes", lanes.passes().to_vec(), to_bits(&du)));

    let cp = prog.cell_program(&sets, 2).expect("cell program");
    let mut du = vec![f64::NAN; u.len()];
    cp.eval_cells_into(
        &u,
        &[],
        &p,
        0.0,
        &forcing,
        &cells,
        &mut du,
        &mut cp.new_workspace(),
    )
    .unwrap();
    out.push(("cell_program", cp.passes().to_vec(), to_bits(&du)));
    out
}

fn record<'a>(records: &'a [PassRecord], name: &str) -> &'a PassRecord {
    records
        .iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("no record of {name}"))
}

#[test]
fn programs_built_from_a_problem_report_their_passes() {
    let tape_names: Vec<_> = optimization_passes()
        .iter()
        .filter(|i| i.level == PassLevel::Document || i.backends.contains(&"tape"))
        .map(|i| i.name)
        .collect();
    for (what, records, _) in program_outputs(PassSwitches::new()) {
        let names: Vec<_> = records.iter().map(|r| r.name).collect();
        assert_eq!(names, tape_names, "{what}");
        for r in records.iter().filter(|r| r.level == PassLevel::Backend) {
            assert_eq!(r.backend, Some("tape"), "{what}: {}", r.name);
        }
        assert!(record(&records, "count_fold").ran, "{what}");
    }
}

#[test]
fn each_backend_pass_off_reaches_every_program_built_from_a_problem() {
    let reference = program_outputs(PassSwitches::new());
    for name in backend_passes() {
        let off = program_outputs(PassSwitches::new().with(name, false).unwrap());
        for ((what, records, bits), (_, _, want)) in off.iter().zip(&reference) {
            let r = record(records, name);
            assert!(!r.ran && r.fired == 0, "{name} off, {what}: {r:?}");
            assert_eq!(bits, want, "{name} off, {what}: bits");
        }
    }
}

/// Two models whose equations name each other's variables by their scoped
/// names, as a document written from a flattened system does, with a
/// parameter fed at run time by a data update no provider of the build
/// serves (a runtime sets it after the build).
fn coupled_fed_doc() -> Value {
    let sum_c = json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
        "ranges": {"g": {"from": "gas"}},
        "expr": {"op": "*", "args": [2.0, ix("B.c", &["g"])]}});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "pushdown_no_match", "authors": ["test"]},
        "data_sources": {"fed_at_run_time": {"kind": "static",
            "source": {"url_template": "{fed_at_run_time}"}}},
        "index_sets": {"gas": {"kind": "interval", "size": 2}},
        "models": {
            "A": {
                "variables": {
                    "x": {"type": "unknown", "units": "1", "default": 1.0},
                    "k": {"type": "parameter", "units": "1", "default": 0.5}
                },
                "equations": [{"lhs": {"op": "D", "args": ["A.x"], "wrt": "t"},
                    "rhs": {"op": "*", "args": [-1.0, "A.k", "B.y", "A.x"]}}]
            },
            "B": {
                "variables": {
                    "y": {"type": "unknown", "units": "1"},
                    "c": {"type": "parameter", "units": "1", "shape": ["gas"], "default": 0.25,
                          "update": {"kind": "data", "source": "fed_at_run_time",
                                     "from": {"file_variable": "B.c"}}}
                },
                "equations": [{"lhs": "B.y", "rhs": sum_c}]
            }
        }
    })
}

/// Projection pushdown switched on for a document its pattern does not
/// match is a pass that ran and changed nothing: the build is the build with
/// the pass off, even for a document the build pipeline (where the pass
/// runs when it rewrites) would not take.
#[test]
fn projection_pushdown_that_matches_nothing_builds_as_with_it_off() {
    let plain = coupled_fed_doc();
    let mut imported = plain.clone();
    imported["models"]["B"]["expression_template_imports"] = json!([{
        "ref": "esm:std/relational.esm", "only": ["pair_key"]
    }]);
    for doc in [plain, imported] {
        let build = |passes: PassSwitches| {
            esm_problem(
                &doc,
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(Compiler::Native),
                    passes,
                    rhs: Rhs::Always,
                    ..Default::default()
                },
            )
            .expect("builds")
        };
        let off = build(PassSwitches::new());
        let on = build(
            PassSwitches::new()
                .with("projection_pushdown", true)
                .unwrap(),
        );
        let pd = *on.compiler_report().pass("projection_pushdown").unwrap();
        assert!(pd.ran && pd.fired == 0, "{pd:?}");
        assert_eq!(bits(&on), bits(&off));
    }
}

#[test]
fn projection_pushdown_prepares_a_provider_free_match() {
    let mut doc = common::read_json(
        common::category_dir("pushdown").join("fixtures/pushdown_gated_dense.esm"),
    );
    let vars = &mut doc["models"]["Binned"]["variables"];
    vars["src_E"]["default"] = json!([3.0, 0.0, 3.0, 0.0]);
    for (name, default) in [
        ("src_N", 3.0),
        ("px", 1.0),
        ("py", 1.0),
        ("emis_annual", 2.0),
    ] {
        vars[name]["default"] = json!(default);
    }
    let prob = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            compiler: Some(Compiler::Interpreter),
            observed_cone: Some(vec!["E_PM25".into()]),
            passes: PassSwitches::new()
                .with("projection_pushdown", true)
                .unwrap(),
            ..Default::default()
        },
    )
    .expect("prepares the rewritten document");
    let pd = prob.compiler_report().pass("projection_pushdown").unwrap();
    assert!(pd.ran && pd.fired == 1, "{pd:?}");
    assert_eq!(
        observed_field(&prob, "E_PM25").unwrap().as_slice(),
        Some(&[6.0, 6.0][..])
    );
}
