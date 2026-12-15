//! The join and build-time pipeline shapes the strict `native` compiler used to
//! refuse, each now built natively and bit-identical to the interpreter:
//!
//! * a build-time observed the whole-array overlay declines — a join-gated
//!   binning `faq`, an equi-join over ingested key columns, the
//!   `overlap_area_planar` template inside a `faq`, a recurrence — is lowered on
//!   a standalone tape instead of being walked per cell, and reported
//!   `"taped"`;
//! * a join keyed on a CONST-cadence computed observed (CONFORMANCE_SPEC
//!   §5.5.8) is folded at build time, so the gate still drives enumeration;
//!   one keyed on a parameter-dependent observed bakes the parameter.

use std::collections::HashMap;

use earthsci_ast::{
    Compiler, EsmProblem, ProblemInput, ProblemOptions, SimulateError, esm_problem, load_string,
    observed_field,
};
use ndarray::{ArrayD, IxDyn};
use serde_json::{Value, json};

fn arr(shape: &[usize], data: &[f64]) -> ArrayD<f64> {
    ArrayD::from_shape_vec(IxDyn(shape), data.to_vec()).unwrap()
}

fn build<'a>(
    doc: impl Into<ProblemInput<'a>>,
    compiler: Compiler,
    pipeline: bool,
    consts: &HashMap<String, ArrayD<f64>>,
) -> Result<EsmProblem, SimulateError> {
    esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(compiler),
            const_arrays: consts.clone(),
            build_pipeline: pipeline,
            ..Default::default()
        },
    )
}

fn bits(p: &EsmProblem, name: &str) -> Vec<u64> {
    observed_field(p, name)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .iter()
        .map(|x| x.to_bits())
        .collect()
}

fn values(p: &EsmProblem, name: &str) -> Vec<f64> {
    observed_field(p, name).unwrap().iter().copied().collect()
}

fn tier(p: &EsmProblem, rule: &str) -> String {
    let report = p.compiler_report();
    report
        .rules()
        .iter()
        .find(|r| r.rule == rule)
        .unwrap_or_else(|| panic!("no row for {rule}: {report}"))
        .tier
        .to_string()
}

/// Native through the pipeline: builds, every named field agrees with the
/// interpreter's pipeline bit for bit, and `rule` is reported `"taped"`.
fn check_pipeline<'a>(
    doc: impl Into<ProblemInput<'a>> + Copy,
    consts: &HashMap<String, ArrayD<f64>>,
    rule: &str,
    fields: &[&str],
) -> EsmProblem {
    let native = build(doc, Compiler::Native, true, consts).expect("native builds");
    let interp = build(doc, Compiler::Interpreter, true, consts).expect("interpreter builds");
    for f in fields {
        assert_eq!(bits(&native, f), bits(&interp, f), "{f}");
    }
    assert_eq!(tier(&native, rule), "taped");
    assert_eq!(tier(&interp, rule), "oracle");
    native
}

fn model_doc(index_sets: Value, variables: Value, equations: Value) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "BuildTimeTape"},
        "index_sets": index_sets,
        "models": {"M": {"variables": variables, "equations": equations}},
    })
}

/// isrm's containment binning: each record's value summed into the grid cell
/// whose rectangle holds it, through a spatial `overlap` join gate.
#[test]
fn an_overlap_gated_binning_faq_in_the_pipeline_is_taped() {
    let rect = json!({"type": "parameter", "default": 0.0, "shape": ["cells"]});
    let rec = json!({"type": "parameter", "default": 0.0, "shape": ["recs"]});
    let within = |lo: &str, x: &str, hi: &str| {
        json!({"op": "and", "args": [
            {"op": "<=", "args": [{"op": "index", "args": [lo, "c"]}, {"op": "index", "args": [x, "r"]}]},
            {"op": "<", "args": [{"op": "index", "args": [x, "r"]}, {"op": "index", "args": [hi, "c"]}]}
        ]})
    };
    let binning = |payload: Value| {
        json!({
            "op": "faq", "args": [], "output_idx": ["r"], "reduce": "+",
            "ranges": {"c": {"from": "cells"}, "r": {"from": "recs"}},
            "expr": {"op": "*", "args": [
                {"op": "ifelse", "args": [
                    {"op": "and", "args": [within("W", "X", "E"), within("S", "Y", "N")]}, 1.0, 0.0]},
                payload]},
            "join": [{"overlap": {"src_env": ["X", "Y"], "tgt_env": ["W", "S", "E", "N"], "eps": 0.0}}]})
    };
    let doc = model_doc(
        json!({"cells": {"kind": "interval", "size": 4}, "recs": {"kind": "interval", "size": 3},
               "cells2": {"kind": "interval", "size": 8}}),
        json!({"W": rect, "S": rect, "E": rect, "N": rect, "val": rect, "X": rec, "Y": rec,
               "layered": {"type": "parameter", "default": 0.0, "shape": ["cells2"]},
               "out": {"type": "unknown", "shape": ["recs"]},
               "out2": {"type": "unknown", "shape": ["recs"]}}),
        json!([{"lhs": "out", "rhs": binning(json!({"op": "index", "args": ["val", "c"]}))},
               // isrm's `cell_at_model_layer`: the cell above `c` in layer 2
               // of a layer-major table, `index(fld, 1*N + c)`.
               {"lhs": "out2", "rhs": binning(json!({"op": "index", "args": ["layered",
                   {"op": "+", "args": [{"op": "*", "args": [1, 4]}, "c"]}]}))}]),
    );
    let consts: HashMap<String, ArrayD<f64>> = [
        ("W", arr(&[4], &[0.0, 1.0, 0.0, 1.0])),
        ("E", arr(&[4], &[1.0, 2.0, 1.0, 2.0])),
        ("S", arr(&[4], &[0.0, 0.0, 1.0, 1.0])),
        ("N", arr(&[4], &[1.0, 1.0, 2.0, 2.0])),
        ("val", arr(&[4], &[1.0, 2.0, 3.0, 4.0])),
        (
            "layered",
            arr(&[8], &[1.0, 2.0, 3.0, 4.0, 50.0, 60.0, 70.0, 80.0]),
        ),
        ("X", arr(&[3], &[0.5, 1.5, 1.2])),
        ("Y", arr(&[3], &[0.5, 1.5, 0.2])),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let native = check_pipeline(&doc, &consts, "M.out", &["M.out", "M.out2"]);
    assert_eq!(values(&native, "M.out"), vec![1.0, 4.0, 2.0]);
    assert_eq!(values(&native, "M.out2"), vec![50.0, 80.0, 60.0]);
}

/// moves' shape: a sum over the rows of an ingested table whose key column
/// matches a computed key, `total[k] = Σ_j [want[k] == key[j]] pay[j]`, plus
/// an array-valued `bool_and_or` presence flag over the same join, which the
/// pipeline evaluates cell by cell.
#[test]
fn an_equi_join_over_ingested_columns_in_the_pipeline_is_taped() {
    let col = json!({"type": "parameter", "default": 0.0, "shape": ["rows"]});
    let out = json!({"type": "unknown", "shape": ["keys"]});
    let joined = |semiring: &str, expr: Value| {
        json!({"op": "faq", "args": [], "semiring": semiring, "output_idx": ["k"],
               "ranges": {"k": {"from": "keys"}, "j": {"from": "rows"}},
               "join": [{"on": [["want", "key"]]}], "expr": expr})
    };
    let doc = model_doc(
        json!({"rows": {"kind": "interval", "size": 6}, "keys": {"kind": "interval", "size": 3}}),
        json!({"key": col, "pay": col, "want": out, "total": out, "present": out}),
        json!([
            {"lhs": "want", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                "ranges": {"k": {"from": "keys"}}, "expr": {"op": "+", "args": ["k", 6.0]}}},
            {"lhs": "total", "rhs": joined("sum_product", json!({"op": "index", "args": ["pay", "j"]}))},
            {"lhs": "present", "rhs": joined("bool_and_or", json!(1.0))},
        ]),
    );
    let consts: HashMap<String, ArrayD<f64>> = [
        ("key", arr(&[6], &[7.0, 9.0, 7.0, 11.0, 9.0, 7.0])),
        ("pay", arr(&[6], &[0.1, 1e-3, 0.2, 5.0, 3e7, 0.3])),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let native = check_pipeline(&doc, &consts, "M.total", &["M.total", "M.present"]);
    assert_eq!(values(&native, "M.present"), vec![1.0, 0.0, 1.0]);
    assert_eq!(tier(&native, "M.present"), "taped");
}

#[test]
fn hoisted_tuple_reductions_keep_their_working_precision() {
    let sum = |index: &str, expr: Value| {
        json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
               "ranges": {index: [1, 2]}, "expr": expr})
    };
    // At the one matched row i = 1, the inner term is 1 in Float64 and 0 in
    // Float32. The sum over k can be hoisted out of the sum over j in both cases.
    let term = json!({"op": "-", "args": [
        {"op": "+", "args": [16777216, "i"]}, 16777216
    ]});
    let q = sum("j", sum("k", term));
    let doc = model_doc(
        json!({"rows": {"kind": "interval", "size": 2},
               "keys": {"kind": "interval", "size": 1}}),
        json!({"row_key": {"type": "parameter", "default": 0.0, "shape": ["rows"]},
               "want": {"type": "parameter", "default": 0.0, "shape": ["keys"]},
               "key": {"type": "parameter", "element_type": "Float32", "default": 0.0},
               "out": {"type": "unknown", "shape": ["keys"]}}),
        json!([{"lhs": "out", "rhs": {
            "op": "faq", "args": [], "output_idx": ["o"], "reduce": "+",
            "ranges": {"o": {"from": "keys"}, "i": {"from": "rows"}},
            "join": [{"on": [["want", "row_key"]]}],
            "expr": {"op": "+", "args": [q, {"op": "==", "args": ["key", q]}]}
        }}]),
    );
    let consts = HashMap::from([
        ("row_key".to_string(), arr(&[2], &[1.0, 2.0])),
        ("want".to_string(), arr(&[1], &[1.0])),
    ]);
    // A typed input runs precision inference before model-local preparation.
    let file = load_string(&doc.to_string()).expect("document loads");
    let native = check_pipeline(&file, &consts, "M.out", &["M.out"]);
    assert_eq!(values(&native, "M.out"), vec![5.0]);
}

/// `overlap_area_planar` (`lib/geometry.esm`) of record ring `r` with grid
/// cell ring `c`.
fn overlap_area() -> Value {
    json!({"op": "apply_operator", "args": [], "name": "overlap_area_planar",
           "bindings": {"ring_a": "pring", "cell_a": "r", "nv_a": 4,
                        "ring_b": "cring", "cell_b": "c", "nv_b": 4}})
}

/// `model_doc` importing `lib/geometry.esm`.
fn geometry_doc(index_sets: Value, variables: Value, equations: Value) -> Value {
    let mut doc = model_doc(index_sets, variables, equations);
    doc["models"]["M"]["operator_imports"] =
        json!([{"ref": "esm:std/geometry.esm", "only": ["overlap_area_planar"]}]);
    doc
}

/// isrm's polygon documents: the overlap area of each record's ring with each
/// grid cell's, inside a `faq`.
#[test]
fn an_overlap_area_in_a_pipeline_faq_is_taped() {
    let doc = geometry_doc(
        json!({"cells": {"kind": "interval", "size": 2}, "recs": {"kind": "interval", "size": 1},
               "vert": {"kind": "interval", "size": 4}, "xy": {"kind": "interval", "size": 2}}),
        json!({"cring": {"type": "parameter", "default": 0.0, "shape": ["cells", "vert", "xy"]},
               "pring": {"type": "parameter", "default": 0.0, "shape": ["recs", "vert", "xy"]},
               "out": {"type": "unknown", "shape": ["cells"]}}),
        json!([{"lhs": "out", "rhs": {
            "op": "faq", "output_idx": ["c"], "reduce": "+",
            "ranges": {"c": {"from": "cells"}, "r": {"from": "recs"}},
            "args": ["cring", "pring"],
            "expr": overlap_area()}}]),
    );
    let consts: HashMap<String, ArrayD<f64>> = [
        (
            "cring",
            arr(
                &[2, 4, 2],
                &[
                    0., 0., 1., 0., 1., 1., 0., 1., 1., 0., 2., 0., 2., 1., 1., 1.,
                ],
            ),
        ),
        (
            "pring",
            arr(&[1, 4, 2], &[0.5, 0.25, 1.5, 0.25, 1.5, 1.25, 0.5, 1.25]),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let native = check_pipeline(&doc, &consts, "M.out", &["M.out"]);
    assert_eq!(values(&native, "M.out"), vec![0.375, 0.375]);
}

/// isrm's polygon binning: the area share inside a `faq` driven by an
/// `overlap` join on the rings' bounding boxes, so each ring is read at a loop
/// symbol of the tuple list.
#[test]
fn an_overlap_area_in_a_join_gated_pipeline_faq_is_taped() {
    let env = |set: &str| json!({"type": "parameter", "default": 0.0, "shape": [set]});
    let doc = geometry_doc(
        json!({"cells": {"kind": "interval", "size": 3}, "recs": {"kind": "interval", "size": 2},
               "vert": {"kind": "interval", "size": 4}, "xy": {"kind": "interval", "size": 2}}),
        json!({"cring": {"type": "parameter", "default": 0.0, "shape": ["cells", "vert", "xy"]},
               "pring": {"type": "parameter", "default": 0.0, "shape": ["recs", "vert", "xy"]},
               "cx0": env("cells"), "cy0": env("cells"), "cx1": env("cells"), "cy1": env("cells"),
               "px0": env("recs"), "py0": env("recs"), "px1": env("recs"), "py1": env("recs"),
               "out": {"type": "unknown", "shape": ["cells"]}}),
        json!([{"lhs": "out", "rhs": {
            "op": "faq", "args": [], "output_idx": ["c"], "reduce": "+",
            "ranges": {"c": {"from": "cells"}, "r": {"from": "recs"}},
            "expr": overlap_area(),
            "join": [{"overlap": {"src_env": ["px0", "py0", "px1", "py1"],
                                  "tgt_env": ["cx0", "cy0", "cx1", "cy1"], "eps": 0.0}}]}}]),
    );
    let sq = |x0: f64, y0: f64, x1: f64, y1: f64| vec![x0, y0, x1, y0, x1, y1, x0, y1];
    let cring: Vec<f64> = [sq(0., 0., 1., 1.), sq(1., 0., 2., 1.), sq(5., 5., 6., 6.)].concat();
    let pring: Vec<f64> = [sq(0.5, 0.25, 1.5, 1.25), sq(1.25, 0.5, 1.75, 0.75)].concat();
    let consts: HashMap<String, ArrayD<f64>> = [
        ("cring", arr(&[3, 4, 2], &cring)),
        ("pring", arr(&[2, 4, 2], &pring)),
        ("cx0", arr(&[3], &[0., 1., 5.])),
        ("cy0", arr(&[3], &[0., 0., 5.])),
        ("cx1", arr(&[3], &[1., 2., 6.])),
        ("cy1", arr(&[3], &[1., 1., 6.])),
        ("px0", arr(&[2], &[0.5, 1.25])),
        ("py0", arr(&[2], &[0.25, 0.5])),
        ("px1", arr(&[2], &[1.5, 1.75])),
        ("py1", arr(&[2], &[1.25, 0.75])),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let native = check_pipeline(&doc, &consts, "M.out", &["M.out"]);
    assert_eq!(values(&native, "M.out"), vec![0.375, 0.5, 0.0]);
}

/// The same join-gated overlap area over a 5x5 grid and a dozen records of
/// assorted sizes, some straddling several cells and some sharing an edge with
/// one: native folds each candidate pair's nested vertex reductions in the
/// oracle's order, bit for bit.
#[test]
fn a_join_gated_overlap_area_agrees_bit_for_bit_on_a_larger_grid() {
    let nx = 5usize;
    let ncell = nx * nx;
    let env = |set: &str| json!({"type": "parameter", "default": 0.0, "shape": [set]});
    let sq = |x0: f64, y0: f64, x1: f64, y1: f64| vec![x0, y0, x1, y0, x1, y1, x0, y1];
    let (mut cring, mut cx0, mut cy0, mut cx1, mut cy1) = (vec![], vec![], vec![], vec![], vec![]);
    for j in 0..nx {
        for i in 0..nx {
            let (x, y) = (i as f64, j as f64);
            cring.extend(sq(x, y, x + 1., y + 1.));
            cx0.push(x);
            cy0.push(y);
            cx1.push(x + 1.);
            cy1.push(y + 1.);
        }
    }
    let recs: [(f64, f64, f64, f64); 12] = [
        (0.5, 0.25, 1.5, 1.25),
        (1.25, 0.5, 1.75, 0.75),
        (2.0, 2.0, 3.0, 3.0),
        (0.1, 3.3, 2.9, 4.7),
        (3.3, 0.2, 4.6, 1.1),
        (1.0, 1.0, 1.0, 2.0),
        (2.25, 1.75, 3.125, 2.625),
        (4.0, 4.0, 4.9, 4.9),
        (0.0, 0.0, 5.0, 0.5),
        (1.7, 2.3, 2.1, 4.4),
        (3.0, 3.5, 3.0, 3.5),
        (2.5, 0.3, 3.75, 1.0),
    ];
    let (mut pring, mut px0, mut py0, mut px1, mut py1) = (vec![], vec![], vec![], vec![], vec![]);
    for &(x0, y0, x1, y1) in &recs {
        pring.extend(sq(x0, y0, x1, y1));
        px0.push(x0);
        py0.push(y0);
        px1.push(x1);
        py1.push(y1);
    }
    let nrec = recs.len();
    let doc = geometry_doc(
        json!({"cells": {"kind": "interval", "size": ncell}, "recs": {"kind": "interval", "size": nrec},
               "vert": {"kind": "interval", "size": 4}, "xy": {"kind": "interval", "size": 2}}),
        json!({"cring": {"type": "parameter", "default": 0.0, "shape": ["cells", "vert", "xy"]},
               "pring": {"type": "parameter", "default": 0.0, "shape": ["recs", "vert", "xy"]},
               "cx0": env("cells"), "cy0": env("cells"), "cx1": env("cells"), "cy1": env("cells"),
               "px0": env("recs"), "py0": env("recs"), "px1": env("recs"), "py1": env("recs"),
               "out": {"type": "unknown", "shape": ["cells"]}}),
        json!([{"lhs": "out", "rhs": {
            "op": "faq", "args": [], "output_idx": ["c"], "reduce": "+",
            "ranges": {"c": {"from": "cells"}, "r": {"from": "recs"}},
            "expr": overlap_area(),
            "join": [{"overlap": {"src_env": ["px0", "py0", "px1", "py1"],
                                  "tgt_env": ["cx0", "cy0", "cx1", "cy1"], "eps": 0.0}}]}}]),
    );
    let consts: HashMap<String, ArrayD<f64>> = [
        ("cring", arr(&[ncell, 4, 2], &cring)),
        ("pring", arr(&[nrec, 4, 2], &pring)),
        ("cx0", arr(&[ncell], &cx0)),
        ("cy0", arr(&[ncell], &cy0)),
        ("cx1", arr(&[ncell], &cx1)),
        ("cy1", arr(&[ncell], &cy1)),
        ("px0", arr(&[nrec], &px0)),
        ("py0", arr(&[nrec], &py0)),
        ("px1", arr(&[nrec], &px1)),
        ("py1", arr(&[nrec], &py1)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let native = check_pipeline(&doc, &consts, "M.out", &["M.out"]);
    // Every record's area lands somewhere: the cells' total is the records'.
    let total: f64 = values(&native, "M.out").iter().sum();
    let want: f64 = recs
        .iter()
        .map(|(x0, y0, x1, y1)| (x1 - x0) * (y1 - y0))
        .sum();
    assert!((total - want).abs() < 1e-9, "{total} vs {want}");
}

/// A causal self-reference (esm-spec §4.3.1.1) in an ingesting document runs
/// on the tape's ordered sweep instead of the pipeline's per-cell one.
#[test]
fn a_recurrence_in_the_pipeline_is_taped() {
    let doc = model_doc(
        json!({"steps": {"kind": "interval", "size": 5}}),
        json!({"x": {"type": "parameter", "default": 0.0, "shape": ["steps"]},
               "s": {"type": "unknown", "shape": ["steps"]}}),
        json!([{"lhs": "s", "rhs": {
            "op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "steps"}},
            "expr": {"op": "ifelse", "args": [
                {"op": "<=", "args": ["k", 1]},
                {"op": "index", "args": ["x", 1]},
                {"op": "+", "args": [
                    {"op": "*", "args": [0.3, {"op": "index", "args": ["s", {"op": "-", "args": ["k", 1]}]}]},
                    {"op": "index", "args": ["x", "k"]}]}]}}}]),
    );
    let consts: HashMap<String, ArrayD<f64>> =
        [("x".to_string(), arr(&[5], &[1.0, 0.1, 7.0, 1e-9, 2.5]))]
            .into_iter()
            .collect();
    check_pipeline(&doc, &consts, "M.s", &["M.s"]);
}

/// A join whose key column is an observed computed from index symbols only
/// (CONFORMANCE_SPEC §5.5.8: build-time constant) builds natively, with no
/// pipeline at all; moves' F57 control.
#[test]
fn a_join_keyed_on_a_const_cadence_observed_builds_natively() {
    let doc = model_doc(
        json!({"rows": {"kind": "interval", "size": 4}, "keys": {"kind": "interval", "size": 2}}),
        json!({"row_key": {"type": "unknown", "shape": ["rows"], "units": "1"},
               "want": {"type": "unknown", "shape": ["keys"], "units": "1"},
               "total": {"type": "unknown", "shape": ["keys"], "units": "1"}}),
        json!([
            {"lhs": "row_key", "rhs": {"op": "faq", "args": [], "output_idx": ["r"],
                "ranges": {"r": {"from": "rows"}},
                "expr": {"op": "-", "args": ["r", {"op": "*", "args": [2, {"op": "floor", "args": [
                    {"op": "/", "args": [{"op": "-", "args": ["r", 1]}, 2]}]}]}]}}},
            {"lhs": "want", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                "ranges": {"k": {"from": "keys"}}, "expr": "k"}},
            {"lhs": "total", "rhs": {"op": "faq", "args": [], "semiring": "sum_product",
                "output_idx": ["k"], "ranges": {"k": {"from": "keys"}, "r": {"from": "rows"}},
                "join": [{"on": [["want", "row_key"]]}], "expr": 1.0}},
        ]),
    );
    let none = HashMap::new();
    let native = build(&doc, Compiler::Native, false, &none).expect("native builds");
    let interp = build(&doc, Compiler::Interpreter, false, &none).expect("interpreter");
    assert_eq!(bits(&native, "M.total"), bits(&interp, "M.total"));
    assert_eq!(values(&native, "M.total"), vec![2.0, 2.0]);
}

/// The same baked key, in a document that names the model's own variables
/// under its prefix, as EarthSciIntegrator's derived documents do (`M.want ~
/// …` in `M`): the parameter is baked, so a substitution is refused rather
/// than reaching the key column but not the match set built from it.
#[test]
fn a_join_key_defined_under_the_models_prefix_bakes_its_parameter() {
    let doc = model_doc(
        json!({"rows": {"kind": "interval", "size": 4}, "keys": {"kind": "interval", "size": 2}}),
        json!({"offset": {"type": "parameter", "units": "1", "default": 0.0},
               "row_key": {"type": "parameter", "shape": ["rows"], "units": "1",
                           "default": [1.0, 2.0, 1.0, 2.0]},
               "want": {"type": "unknown", "shape": ["keys"], "units": "1"},
               "total": {"type": "unknown", "shape": ["keys"], "units": "1"}}),
        json!([
            {"lhs": "M.want", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                "ranges": {"k": {"from": "keys"}}, "expr": {"op": "+", "args": ["k", "M.offset"]}}},
            {"lhs": "M.total", "rhs": {"op": "faq", "args": [], "semiring": "sum_product",
                "output_idx": ["k"], "ranges": {"k": {"from": "keys"}, "r": {"from": "rows"}},
                "join": [{"on": [["M.want", "M.row_key"]]}], "expr": 1.0}},
        ]),
    );
    let prob = esm_problem(&doc, (0.0, 1.0), ProblemOptions::default()).expect("builds");
    let change = earthsci_ast::Remake {
        p: [("M.offset".to_string(), 1.0)].into_iter().collect(),
        ..Default::default()
    };
    match earthsci_ast::remake(&prob, &change) {
        Err(SimulateError::UnsubstitutableBinding { class, .. }) => {
            assert!(class.contains("baked"), "{class}")
        }
        Err(e) => panic!("expected unsubstitutable_binding, got {e}"),
        Ok(_) => panic!("remake must refuse the baked `M.offset`"),
    }
}

/// A key column that reads a scalar parameter bakes that parameter
/// (CONFORMANCE_SPEC §5.5.8): the match set is built once from its value, so
/// the join builds natively, under both compilers the caller's `p` decides the
/// value, and a later substitution of it is refused by name.
#[test]
fn a_join_keyed_on_a_parameter_dependent_observed_bakes_the_parameter() {
    let doc = model_doc(
        json!({"rows": {"kind": "interval", "size": 4}, "keys": {"kind": "interval", "size": 2}}),
        json!({"offset": {"type": "parameter", "units": "1", "default": 0.0},
               "scale": {"type": "parameter", "units": "1", "default": 3.0},
               "row_key": {"type": "unknown", "shape": ["rows"], "units": "1"},
               "want": {"type": "unknown", "shape": ["keys"], "units": "1"},
               "total": {"type": "unknown", "shape": ["keys"], "units": "1"}}),
        json!([
            {"lhs": "row_key", "rhs": {"op": "faq", "args": [], "output_idx": ["r"],
                "ranges": {"r": {"from": "rows"}},
                "expr": {"op": "-", "args": ["r", {"op": "*", "args": [2, {"op": "floor", "args": [
                    {"op": "/", "args": [{"op": "-", "args": ["r", 1]}, 2]}]}]}]}}},
            {"lhs": "want", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                "ranges": {"k": {"from": "keys"}}, "expr": {"op": "+", "args": ["k", "offset"]}}},
            {"lhs": "total", "rhs": {"op": "faq", "args": [], "semiring": "sum_product",
                "output_idx": ["k"], "ranges": {"k": {"from": "keys"}, "r": {"from": "rows"}},
                "join": [{"on": [["want", "row_key"]]}], "expr": "scale"}},
        ]),
    );
    let with_p = |compiler, p: &[(&str, f64)]| {
        esm_problem(
            &doc,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(compiler),
                p: p.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
                ..Default::default()
            },
        )
    };
    for p in [&[][..], &[("offset", 1.0)][..]] {
        let native = with_p(Compiler::Native, p).expect("native builds the baked join");
        let interp = with_p(Compiler::Interpreter, p).expect("interpreter");
        assert_eq!(bits(&native, "M.total"), bits(&interp, "M.total"), "{p:?}");
        let want = if p.is_empty() {
            vec![6.0, 6.0]
        } else {
            vec![6.0, 0.0]
        };
        assert_eq!(values(&native, "M.total"), want, "{p:?}");
        for prob in [&native, &interp] {
            for name in ["offset", "M.offset"] {
                let change = earthsci_ast::Remake {
                    p: [(name.to_string(), 5.0)].into_iter().collect(),
                    ..Default::default()
                };
                match earthsci_ast::remake(prob, &change) {
                    Err(SimulateError::UnsubstitutableBinding { name: n, class }) => {
                        assert_eq!(n, name);
                        assert!(class.contains("baked"), "{class}");
                    }
                    Err(e) => panic!("expected unsubstitutable_binding, got {e}"),
                    Ok(_) => panic!("remake must refuse the baked `{name}`"),
                }
            }
            // A parameter no key reads is not baked.
            let change = earthsci_ast::Remake {
                p: [("scale".to_string(), 5.0)].into_iter().collect(),
                ..Default::default()
            };
            assert!(earthsci_ast::remake(prob, &change).is_ok());
        }
    }
}
