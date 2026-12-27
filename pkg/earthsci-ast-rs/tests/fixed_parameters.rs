//! A parameter vector that changes a value the build used up is refused
//! (API_SPEC §5.8, "The parameter vector"): a join's match set and a derived
//! index set are computed once, so a program would otherwise answer for the
//! old value.

use earthsci_ast::{
    Compiler, EsmProblem, LaneKind, ProblemOptions, Rhs, RhsError, RhsProgram, RhsSelection,
    TermOrigin, esm_problem, rhs_program,
};
use serde_json::{Value, json};
use std::path::PathBuf;

fn fixture(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance")
        .join(path)
}

fn options(compiler: Compiler, p: &[(&str, f64)]) -> ProblemOptions {
    ProblemOptions {
        compiler: Some(compiler),
        rhs: Rhs::Always,
        p: p.iter().map(|&(k, v)| (k.to_string(), v)).collect(),
        ..Default::default()
    }
}

fn program(prob: &EsmProblem) -> RhsProgram {
    rhs_program(prob).expect("program")
}

/// `prog`'s defaults with the parameter whose name ends in `name` at `value`.
fn with(prog: &RhsProgram, name: &str, value: f64) -> Vec<f64> {
    let mut p = prog.parameter_vector(&Default::default()).unwrap();
    let at = prog
        .parameters()
        .iter()
        .position(|s| s.name.ends_with(name));
    p[at.expect("a parameter of the program")] = value;
    p
}

fn whole(prog: &RhsProgram, p: &[f64]) -> Result<Vec<f64>, RhsError> {
    let (u, aux) = prog.default_state();
    let mut du = vec![f64::NAN; u.len()];
    let mut ws = prog.new_workspace();
    prog.eval_into(&u, &aux, p, 0.0, &prog.default_forcing(), &mut du, &mut ws)
        .map(|()| du)
}

fn refused<T: std::fmt::Debug>(r: Result<T, RhsError>, name: &str, values: (f64, f64)) {
    let e = r.expect_err("the build used the value up");
    let RhsError::FixedParameter { parameter, detail } = &e else {
        panic!("another error: {e:?}");
    };
    assert!(parameter.ends_with(name), "{parameter}");
    let (built, got) = values;
    assert_eq!(
        *detail,
        format!("the program was built with {built}, `p` holds {got}")
    );
    assert!(e.to_string().contains(parameter), "{e}");
}

/// `d total[k]/dt = scale * |{r : k + offset = tbl_key[r]}|`, `tbl_key = [1, 2, 3]`.
fn joined() -> Value {
    json!({
        "esm": "1.2.0",
        "metadata": {"name": "key_from_parameter"},
        "index_sets": {
            "rows": {"kind": "interval", "size": 3},
            "keys": {"kind": "interval", "size": 3}
        },
        "models": {"M": {
            "variables": {
                "tbl_key": {"type": "parameter", "units": "1", "shape": ["rows"],
                            "default": [1, 2, 3]},
                "offset": {"type": "parameter", "units": "1", "default": 1},
                "scale": {"type": "parameter", "units": "1", "default": 1},
                "want": {"type": "unknown", "units": "1", "shape": ["keys"]},
                "total": {"type": "unknown", "units": "1", "shape": ["keys"], "default": 0}
            },
            "equations": [
                {"lhs": "want", "rhs": {
                    "op": "faq", "args": [], "output_idx": ["k"],
                    "ranges": {"k": {"from": "keys"}},
                    "expr": {"op": "+", "args": ["k", "offset"]}
                }},
                {"lhs": {"op": "D", "args": ["total"], "wrt": "t"}, "rhs": {
                    "op": "faq", "args": [], "output_idx": ["k"],
                    "ranges": {"k": {"from": "keys"}, "r": {"from": "rows"}},
                    "semiring": "sum_product",
                    "join": [{"on": [["want", "tbl_key"]]}],
                    "expr": "scale"
                }}
            ]
        }}
    })
}

/// [`joined`] with the matches counted in an observed: a lane program takes no
/// join in the rule of its state.
fn joined_in_observed() -> Value {
    let mut doc = joined();
    let model = &mut doc["models"]["M"];
    model["variables"]["hits"] = json!({"type": "unknown", "units": "1", "shape": ["keys"]});
    let mut count = model["equations"][1]["rhs"].take();
    count["expr"] = json!(1);
    model["equations"][1]["rhs"] = json!({
        "op": "faq", "args": [], "output_idx": ["k"],
        "ranges": {"k": {"from": "keys"}},
        "expr": {"op": "*", "args": ["scale", {"op": "index", "args": ["hits", "k"]}]}
    });
    let equations = model["equations"].as_array_mut().unwrap();
    equations.insert(1, json!({"lhs": "hits", "rhs": count}));
    doc
}

#[test]
fn a_changed_parameter_of_a_join_key_is_refused() {
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let build = |p: &[(&str, f64)]| {
            esm_problem(&joined(), (0.0, 1.0), options(compiler, p)).expect("builds")
        };
        let prog = program(&build(&[]));
        let defaults = prog.parameter_vector(&Default::default()).unwrap();
        assert_eq!(whole(&prog, &defaults).unwrap(), [1.0, 1.0, 0.0]);
        refused(
            whole(&prog, &with(&prog, "offset", 0.0)),
            "offset",
            (1.0, 0.0),
        );
        // Any other parameter is a run-time value still.
        let scaled = whole(&prog, &with(&prog, "scale", 3.0)).unwrap();
        assert_eq!(scaled, [3.0, 3.0, 0.0]);
        // The value of the build is what counts, not the declared default.
        let prog = program(&build(&[("M.offset", 0.0)]));
        assert_eq!(
            whole(&prog, &with(&prog, "offset", 0.0)).unwrap(),
            [1.0, 1.0, 1.0]
        );
        refused(
            whole(&prog, &with(&prog, "offset", 1.0)),
            "offset",
            (0.0, 1.0),
        );
    }
}

#[test]
fn a_lane_program_refuses_a_changed_parameter_of_a_join_key() {
    let doc = joined_in_observed();
    let prob = esm_problem(&doc, (0.0, 1.0), options(Compiler::Native, &[])).expect("builds");
    let prog = program(&prob);
    let forcing = prog.default_forcing();
    let changed = with(&prog, "offset", 0.0);
    for capacity in [1, 4] {
        let kind = LaneKind::Columns { sets: vec![] };
        let lanes = prog.lanes(kind, capacity).expect("lanes");
        let mut ws = lanes.new_workspace();
        let u = vec![0.0; 3 * capacity];
        let mut du = vec![f64::NAN; 3 * capacity];
        let mut call =
            |p: &[f64]| lanes.eval_into(&u, &[], p, 0.0, &forcing, &[], capacity, &mut du, &mut ws);
        call(&with(&prog, "scale", 3.0)).unwrap();
        refused(call(&changed), "offset", (1.0, 0.0));
        let mut inputs = lanes.lane_inputs();
        let gathered =
            lanes.gather_lane_inputs(&mut inputs, &changed, 0.0, &forcing, &[], capacity);
        refused(gathered, "offset", (1.0, 0.0));
    }
}

/// `d n_pairs/dt = |candidate_pairs|`, a derived set whose members are the
/// pairs that share a bin of width `dx`.
#[test]
fn a_changed_parameter_of_an_invented_index_set_is_refused() {
    let doc = fixture("value_invention_geometry/fixtures/bin_skolem_count_ode.esm");
    let build = |p: &[(&str, f64)]| {
        esm_problem(doc.as_path(), (0.0, 1.0), options(Compiler::Native, p)).expect("builds")
    };
    let prog = program(&build(&[]));
    let defaults = prog.parameter_vector(&Default::default()).unwrap();
    assert_eq!(whole(&prog, &defaults).unwrap(), [5.0]);
    refused(whole(&prog, &with(&prog, "dx", 2.0)), "dx", (1.0, 2.0));
    // Built with the wider bins, the set has more members.
    let prog = program(&build(&[("dx", 2.0)]));
    assert_eq!(whole(&prog, &with(&prog, "dx", 2.0)).unwrap(), [9.0]);
    refused(whole(&prog, &with(&prog, "dx", 1.0)), "dx", (2.0, 1.0));
}

#[test]
fn selection_keeps_a_dropped_joins_fixed_parameter() {
    let mut doc = joined();
    doc["models"]["Other"] = json!({
        "variables": {
            "other": {"type": "unknown", "units": "1", "default": 0},
            "rate": {"type": "parameter", "units": "1", "default": 1}
        },
        "equations": [
            {"lhs": {"op": "D", "args": ["other"], "wrt": "t"}, "rhs": "rate"}
        ]
    });
    let prob = esm_problem(&doc, (0.0, 1.0), options(Compiler::Native, &[])).unwrap();
    let selected = program(&prob)
        .select(&RhsSelection {
            writes: Some(vec!["Other.other".into()]),
            terms: Some(vec![TermOrigin::Component {
                component: "Other".into(),
            }]),
        })
        .unwrap();
    refused(
        whole(&selected, &with(&selected, "offset", 0.0)),
        "offset",
        (1.0, 0.0),
    );
    assert_eq!(
        whole(&selected, &with(&selected, "rate", 3.0)).unwrap(),
        [3.0]
    );
}

#[test]
fn an_unused_invention_binding_remains_mutable() {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../tests/conformance/value_invention_geometry/fixtures/bin_skolem_count_ode.esm"
    ))
    .unwrap();
    let model = &mut doc["models"]["BinSkolemCountODE"];
    model["variables"]["scale"] = json!({"type": "parameter", "default": 1});
    model["operators"] = json!({"first": {"params": ["x", "unused"], "body": "x"}});
    let key = &mut model["equations"][8]["rhs"]["key"];
    *key = json!({"op": "apply_operator", "name": "first", "args": [],
                  "bindings": {"x": key.take(), "unused": "scale"}});
    let prob = esm_problem(&doc, (0.0, 1.0), options(Compiler::Native, &[])).unwrap();
    let prog = program(&prob);
    assert_eq!(whole(&prog, &with(&prog, "scale", 3.0)).unwrap(), [5.0]);
}
