//! DENSE-AGGREGATE scaling under the OVERLAP gate (CONFORMANCE_SPEC.md §5.5.6:
//! the gate drives ANY aggregate, not only a `distinct` producer) — the Rust
//! port of the Julia `test/vi_overlap_scaling_test.jl` "overlap-gated DENSE
//! aggregate scaling (both orientations)" testset.
//!
//! Same geometry in both arms: 20 000 unit cells on a 200x100 grid and 200
//! points, each at a DISTINCT cell centre (strict interior, so exactly one
//! broad-phase candidate, kept by the rectangle narrow `filter`). Two
//! orientations, both of which used to walk the full product and reject every
//! non-candidate tuple with a membership test — or, in Rust, not even test it:
//! the dense evaluator DROPPED the clause as a numerically-inert no-op, which
//! was true of the RESULT and left the COST at `O(N_pts * N_cells)`.
//!
//!   (A) MIRRORED — `P[p] = SUM_c […]` reducing over CELLS. Full product
//!       200 * 20 000 = 4 000 000 pairs.
//!   (B) FORWARD  — the projection-pushdown rewrite's own `E[c] = SUM_r […]`
//!       after `desugar_pushdown` re-points it onto the compact support axis
//!       and gates it on the generated `pd_cell__*` envelopes. Full product
//!       |support| * |records| = 200 * 200.
//!
//! Each asserts the VISIT COUNT (`broad_phase::overlap_enum_visits`, bumped only
//! on the gated dense expansion) and, independently, that the values equal a
//! plain-Rust oracle — the driver must remove work without moving a number.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;

use earthsci_ast::extension::broad_phase::{overlap_enum_visits, reset_overlap_enum_visits};
use earthsci_ast::{ProblemOptions, esm_problem, observed_field};
use ndarray::{ArrayD, IxDyn};
use serde_json::{Value, json};

const GX: usize = 200;
const GY: usize = 100;
const NCELLS: usize = GX * GY; // 20 000
const NPTS: usize = 200;

fn arr1(v: &[f64]) -> ArrayD<f64> {
    ArrayD::from_shape_vec(IxDyn(&[v.len()]), v.to_vec()).unwrap()
}

/// Unit cells `k -> (a, b)` with `a = (k-1) / GY`, `b = (k-1) % GY`, and NPTS
/// points at distinct cell centres chosen by a deterministic stride.
struct Geom {
    w: Vec<f64>,
    s: Vec<f64>,
    e: Vec<f64>,
    n: Vec<f64>,
    px: Vec<f64>,
    py: Vec<f64>,
    /// 1-based cell index of each point.
    cell_of: Vec<usize>,
}

fn geometry() -> Geom {
    let (mut w, mut s, mut e, mut n) = (
        vec![0.0; NCELLS],
        vec![0.0; NCELLS],
        vec![0.0; NCELLS],
        vec![0.0; NCELLS],
    );
    let mut ab = vec![(0usize, 0usize); NCELLS];
    for k in 0..NCELLS {
        let a = k / GY;
        let b = k % GY;
        w[k] = a as f64;
        e[k] = a as f64 + 1.0;
        s[k] = b as f64;
        n[k] = b as f64 + 1.0;
        ab[k] = (a, b);
    }
    // A stride coprime with NCELLS gives NPTS distinct cells deterministically.
    let stride = 97usize;
    let mut px = vec![0.0; NPTS];
    let mut py = vec![0.0; NPTS];
    let mut cell_of = vec![0usize; NPTS];
    for p in 0..NPTS {
        let k = (p * stride) % NCELLS;
        let (a, b) = ab[k];
        px[p] = a as f64 + 0.5;
        py[p] = b as f64 + 0.5;
        cell_of[p] = k + 1;
    }
    let mut seen: Vec<usize> = cell_of.clone();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), NPTS, "the stride must pick distinct cells");
    Geom {
        w,
        s,
        e,
        n,
        px,
        py,
        cell_of,
    }
}

fn ix(f: &str, i: &str) -> Value {
    json!({"op": "index", "args": [f, i]})
}

/// `W[c] <= X[r] < E[c] and S[c] <= Y[r] < N[c]`, as an `and` of comparisons.
fn contains(csym: &str, rsym: &str) -> Value {
    json!({"op": "and", "args": [
        {"op": "<=", "args": [ix("src_W", csym), ix("px", rsym)]},
        {"op": "<",  "args": [ix("px", rsym), ix("src_E", csym)]},
        {"op": "<=", "args": [ix("src_S", csym), ix("py", rsym)]},
        {"op": "<",  "args": [ix("py", rsym), ix("src_N", csym)]},
    ]})
}

fn rect_params(set: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("src_W", json!({"type": "parameter", "shape": [set]})),
        ("src_S", json!({"type": "parameter", "shape": [set]})),
        ("src_E", json!({"type": "parameter", "shape": [set]})),
        ("src_N", json!({"type": "parameter", "shape": [set]})),
    ]
}

fn geom_arrays(g: &Geom) -> HashMap<String, ArrayD<f64>> {
    [
        ("src_W".to_string(), arr1(&g.w)),
        ("src_S".to_string(), arr1(&g.s)),
        ("src_E".to_string(), arr1(&g.e)),
        ("src_N".to_string(), arr1(&g.n)),
        ("px".to_string(), arr1(&g.px)),
        ("py".to_string(), arr1(&g.py)),
    ]
    .into_iter()
    .collect()
}

// ---------------------------------------------------------------------------
// (A) MIRRORED orientation — an authored gate on a per-RECORD aggregate.
// ---------------------------------------------------------------------------

/// `P[p] = SUM_{c in cells} [contains(cell_c, pt_p)] * (W[c] + S[c])`, gated on
/// the points-in-cells overlap.
fn mirrored_doc() -> Value {
    let mut vars = serde_json::Map::new();
    // An OBSERVED unknown is declared `unknown` and DEFINED by a
    // bare-variable-LHS equation (esm-spec 6.3.1); esm 1.0.0 has no
    // `expression` field on a variable.
    let mut eqs: Vec<Value> = Vec::new();
    for (k, v) in rect_params("cells") {
        vars.insert(k.to_string(), v);
    }
    vars.insert(
        "px".into(),
        json!({"type": "parameter", "shape": ["points"]}),
    );
    vars.insert(
        "py".into(),
        json!({"type": "parameter", "shape": ["points"]}),
    );
    // P[p] = SUM_{c in cells} [contains(cell_c, pt_p)] * (W[c] + S[c])
    vars.insert(
        "P".into(),
        json!({
            "type": "unknown",
            "shape": ["points"]}),
    );
    eqs.push(json!({"lhs": "P", "rhs": {
        "op": "faq",
        "reduce": "+",
        "output_idx": ["p"],
        "ranges": {"p": {"from": "points"}, "c": {"from": "cells"}},
        "join": [{"overlap": {
            "src_env": ["px", "py"],
            "tgt_env": ["src_W", "src_S", "src_E", "src_N"],
            "eps": 0.0
        }}],
        "filter": contains("c", "p"),
        "args": ["src_W", "src_S", "src_E", "src_N", "px", "py"],
        "expr": {"op": "+", "args": [ix("src_W", "c"), ix("src_S", "c")]}
    }}));
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "dense_overlap_mirror"},
        "index_sets": {
            "points": {"kind": "interval", "size": NPTS},
            "cells": {"kind": "interval", "size": NCELLS}
        },
        "models": {"Mirror": {"variables": Value::Object(vars), "equations": Value::Array(eqs)}}
    })
}

#[test]
fn mirrored_dense_aggregate_is_candidate_driven_not_full_product() {
    let g = geometry();
    let doc = mirrored_doc();

    let opts = ProblemOptions {
        // The pipeline's per-cell walk is refused by a strict native (#484), so
        // these semantics are checked on the reference evaluator.
        compiler: Some(earthsci_ast::Compiler::Interpreter),
        model_name: Some("Mirror".into()),
        ..Default::default()
    };
    reset_overlap_enum_visits();
    let prep = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            // The pipeline's per-cell walk is refused by a strict native (#484), so
            // these semantics are checked on the reference evaluator.
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            const_arrays: geom_arrays(&g),
            ..opts
        },
    )
    .expect("prepare");
    let visits = overlap_enum_visits();

    // ---- values: exact, one term per record --------------------------------
    let got = observed_field(&prep, "P").expect("P materialized");
    assert_eq!(got.len(), NPTS);
    for (p, (val, &cell)) in got.iter().zip(g.cell_of.iter()).enumerate() {
        let k = cell - 1;
        assert_eq!(*val, g.w[k] + g.s[k], "P[{p}] moved under the driver");
    }

    // ---- scaling: O(|candidates|), not O(N_pts * N_cells) ------------------
    // MEASURED with the driver forced off: 4 000 000 visits (the full product);
    // with it on, 200. A 20 000x cut, matching the Julia reference's figure.
    assert_eq!(
        visits, NPTS as u64,
        "one candidate per point => one visited tuple per output record"
    );
    assert!(
        visits < (NPTS * NCELLS / 1000) as u64,
        "{visits} visits is not a cut against the {} full product",
        NPTS * NCELLS
    );
}

/// Under the strict `native` the same gated aggregate is not walked per
/// output record: the pipeline's reference evaluator stops at its first record
/// (the overlay takes no gated `faq`), and the observed is lowered on a
/// standalone tape instead, whose tuple list the same broad phase drives. The
/// field agrees with the interpreter's bit for bit.
#[test]
fn native_tapes_the_gated_aggregate_after_one_output_cell_of_the_walk() {
    let g = geometry();
    let doc = mirrored_doc();
    let build = |compiler| {
        reset_overlap_enum_visits();
        let r = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                compiler: Some(compiler),
                model_name: Some("Mirror".into()),
                const_arrays: geom_arrays(&g),
                ..Default::default()
            },
        );
        (r, overlap_enum_visits())
    };

    let (native, native_visits) = build(earthsci_ast::Compiler::Native);
    let native = native.expect("native builds the gated aggregate");
    assert_eq!(
        native_visits, 1,
        "the per-cell walk must stop after the first output record's one candidate"
    );
    let row = native
        .compiler_report()
        .rules()
        .iter()
        .find(|r| r.rule == "Mirror.P")
        .unwrap_or_else(|| panic!("no row: {}", native.compiler_report()))
        .clone();
    assert_eq!(row.kind, "build-time observed");
    assert_eq!(row.tier, "taped");

    // The reference evaluator still walks every record.
    let (interp, interp_visits) = build(earthsci_ast::Compiler::Interpreter);
    let interp = interp.expect("the interpreter builds it");
    assert_eq!(interp_visits, NPTS as u64);
    let bits = |p: &earthsci_ast::EsmProblem| -> Vec<u64> {
        observed_field(p, "P")
            .expect("P materialized")
            .iter()
            .map(|x| x.to_bits())
            .collect()
    };
    assert_eq!(bits(&native), bits(&interp));
}

// ---------------------------------------------------------------------------
// (B) FORWARD orientation, through the projection-pushdown REWRITE.
// ---------------------------------------------------------------------------

#[test]
fn rewritten_forward_binning_aggregate_is_candidate_driven() {
    let g = geometry();
    let mut vars = serde_json::Map::new();
    // An OBSERVED unknown is declared `unknown` and DEFINED by a
    // bare-variable-LHS equation (esm-spec 6.3.1); esm 1.0.0 has no
    // `expression` field on a variable.
    let mut eqs: Vec<Value> = Vec::new();
    for (k, v) in rect_params("cells") {
        vars.insert(k.to_string(), v);
    }
    vars.insert(
        "px".into(),
        json!({"type": "parameter", "shape": ["records"]}),
    );
    vars.insert(
        "py".into(),
        json!({"type": "parameter", "shape": ["records"]}),
    );
    vars.insert(
        "annual".into(),
        json!({"type": "parameter", "shape": ["records"]}),
    );
    vars.insert(
        "SR".into(),
        json!({"type": "parameter", "shape": ["cells", "rcv"]}),
    );
    // E[c] = SUM_{r in records} ifelse(contains(cell_c, pt_r), 1, 0) * annual[r]
    vars.insert(
        "E".into(),
        json!({
            "type": "unknown",
            "shape": ["cells"]}),
    );
    eqs.push(json!({"lhs": "E", "rhs": {
        "op": "faq",
        "reduce": "+",
        "output_idx": ["c"],
        "ranges": {"c": {"from": "cells"}, "r": {"from": "records"}},
        "args": ["src_W", "src_S", "src_E", "src_N", "px", "py", "annual"],
        "expr": {"op": "*", "args": [
            {"op": "ifelse", "args": [contains("c", "r"), 1.0, 0.0]},
            ix("annual", "r")
        ]}
    }}));
    // conc[o] = SUM_{s in cells} SR[s, o] * E[s]  — the provider-backed mat-vec
    // whose presence is what makes the binning aggregate a FORWARD match.
    vars.insert(
        "conc".into(),
        json!({
            "type": "unknown",
            "shape": ["rcv"]}),
    );
    eqs.push(json!({"lhs": "conc", "rhs": {
        "op": "faq",
        "reduce": "+",
        "output_idx": ["o"],
        "ranges": {"s": {"from": "cells"}, "o": {"from": "rcv"}},
        "args": ["SR", "E"],
        "expr": {"op": "*", "args": [
            {"op": "index", "args": ["SR", "s", "o"]},
            ix("E", "s")
        ]}
    }}));
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "dense_overlap_forward"},
        "index_sets": {
            "records": {"kind": "interval", "size": NPTS},
            "cells": {"kind": "interval", "size": NCELLS},
            "rcv": {"kind": "interval", "size": 2}
        },
        "models": {"Fwd": {"variables": Value::Object(vars), "equations": Value::Array(eqs)}}
    });

    // The rewrite emits the derived gate over the COMPACT-axis envelopes.
    let rewritten = earthsci_ast::desugar_pushdown(&doc, Some("Fwd"))
        .expect("desugar")
        .into_owned();
    let ov = &earthsci_ast::observed_definition_json(&rewritten["models"]["Fwd"], "E")
        .expect("E defining equation")["join"][0]["overlap"];
    assert_eq!(ov["src_env"], json!(["px", "py"]));
    assert_eq!(
        ov["tgt_env"],
        json!([
            "pd_cell__cells__src_W",
            "pd_cell__cells__src_S",
            "pd_cell__cells__src_E",
            "pd_cell__cells__src_N"
        ])
    );

    let annual: Vec<f64> = (1..=NPTS).map(|i| i as f64).collect();
    let mut arrays = geom_arrays(&g);
    arrays.insert("annual".into(), arr1(&annual));
    arrays.insert(
        "SR".into(),
        ArrayD::from_shape_vec(IxDyn(&[NPTS, 2]), vec![1.0; NPTS * 2]).unwrap(),
    );

    let opts = || ProblemOptions {
        // The pipeline's per-cell walk is refused by a strict native (#484), so
        // these semantics are checked on the reference evaluator.
        compiler: Some(earthsci_ast::Compiler::Interpreter),
        model_name: Some("Fwd".into()),
        pushdown_rewrite: true,
        ..Default::default()
    };
    reset_overlap_enum_visits();
    let prep = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            // The pipeline's per-cell walk is refused by a strict native (#484), so
            // these semantics are checked on the reference evaluator.
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            const_arrays: arrays.clone(),
            ..opts()
        },
    )
    .expect("prepare");
    let visits = overlap_enum_visits();

    // ---- the document pass ran, and its other spelling is the same switch --
    // (esm-libraries-spec §2.5.14: `pushdown_rewrite` and the
    // `projection_pushdown` pass are one switch.)
    let rec = *prep
        .compiler_report()
        .pass("projection_pushdown")
        .expect("every build reports the document passes");
    assert!(
        rec.ran && rec.fired == 1 && rec.backend.is_none(),
        "{rec:?}"
    );
    let by_pass = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            const_arrays: arrays.clone(),
            pushdown_rewrite: false,
            passes: earthsci_ast::PassSwitches::parse("projection_pushdown=on").unwrap(),
            ..opts()
        },
    )
    .expect("prepare with the pass switched on");
    assert_eq!(
        by_pass.compiler_report().pass("projection_pushdown"),
        Some(&rec)
    );
    assert_eq!(
        observed_field(&by_pass, "E").expect("E materialized"),
        observed_field(&prep, "E").expect("E materialized")
    );
    let contradiction = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            const_arrays: arrays,
            passes: earthsci_ast::PassSwitches::parse("projection_pushdown=off").unwrap(),
            ..opts()
        },
    );
    assert!(
        contradiction.is_err(),
        "pushdown_rewrite = true with the pass named off is refused"
    );

    // ---- the support axis compacted to exactly the occupied cells ----------
    let members = &prep.members()["pd_faq__cells"];
    assert_eq!(members.len(), NPTS, "one distinct cell per record");

    // ---- values: every record contributes `annual` to exactly one cell -----
    let e_field = observed_field(&prep, "E").expect("E materialized");
    assert_eq!(e_field.len(), NPTS);
    let sum: f64 = e_field.iter().sum();
    assert_eq!(sum, annual.iter().sum::<f64>());

    // ---- scaling: O(|candidates|), not O(|support| * |records|) ------------
    // MEASURED with the driver forced off: 40 000 visits (|support| * |records|);
    // with it on, 200. A 200x cut, matching the Julia reference's figure.
    assert_eq!(visits, NPTS as u64);
    assert!(
        visits < (NPTS * NPTS / 100) as u64,
        "{visits} visits is not a cut against the {} full product",
        NPTS * NPTS
    );
}

// ---------------------------------------------------------------------------
// The other two normative drive shapes (§5.5.6): both gated symbols CONTRACTED
// (the pair drive), and both already BOUND (the membership test, whose reject
// arm is where the identity fill is observable).
//
// The micro fixture is the point-in-rectangle one from
// `broad_phase::tests::point_in_rect_candidate_set_matches_julia_golden`:
// 5 points x 4 cells, whose closed broad-phase candidate set is
// `{(1,1),(2,2),(3,1),(3,2),(5,3),(5,4)}` 1-based, of which the half-open
// rectangle containments `W<=x<E, S<=y<N` keep `(1,1)`, `(2,2)`, `(3,2)` and
// `(5,4)` — `(3,1)` and `(5,3)` are the boundary pairs the narrow phase drops.
// ---------------------------------------------------------------------------

const PIR_X: [f64; 5] = [1.0, 3.0, 2.0, 10.0, 6.0];
const PIR_Y: [f64; 5] = [1.0, 3.0, 2.0, 10.0, 6.0];
const PIR_W: [f64; 4] = [0.0, 2.0, 4.0, 6.0];
const PIR_S: [f64; 4] = [0.0, 2.0, 4.0, 6.0];
const PIR_E: [f64; 4] = [2.0, 4.0, 6.0, 8.0];
const PIR_N: [f64; 4] = [2.0, 4.0, 6.0, 8.0];

fn pir_arrays() -> HashMap<String, ArrayD<f64>> {
    [
        ("src_W".to_string(), arr1(&PIR_W)),
        ("src_S".to_string(), arr1(&PIR_S)),
        ("src_E".to_string(), arr1(&PIR_E)),
        ("src_N".to_string(), arr1(&PIR_N)),
        ("px".to_string(), arr1(&PIR_X)),
        ("py".to_string(), arr1(&PIR_Y)),
    ]
    .into_iter()
    .collect()
}

fn pir_vars() -> (serde_json::Map<String, Value>, Vec<Value>) {
    let mut vars = serde_json::Map::new();
    // An OBSERVED unknown is declared `unknown` and DEFINED by a
    // bare-variable-LHS equation (esm-spec 6.3.1); esm 1.0.0 has no
    // `expression` field on a variable.
    let eqs: Vec<Value> = Vec::new();
    for (k, v) in rect_params("cells") {
        vars.insert(k.to_string(), v);
    }
    vars.insert(
        "px".into(),
        json!({"type": "parameter", "shape": ["points"]}),
    );
    vars.insert(
        "py".into(),
        json!({"type": "parameter", "shape": ["points"]}),
    );
    (vars, eqs)
}

fn pir_index_sets() -> Value {
    json!({
        "points": {"kind": "interval", "size": 5},
        "cells": {"kind": "interval", "size": 4},
        "one": {"kind": "interval", "size": 1}
    })
}

fn overlap_clause() -> Value {
    json!([{"overlap": {
        "src_env": ["px", "py"],
        "tgt_env": ["src_W", "src_S", "src_E", "src_N"],
        "eps": 0.0
    }}])
}

/// BOTH gated symbols contracted ⇒ the PAIR drive: the candidate pairs bind
/// both at once, in the exact order the odometer (`c` slow, `r` fast) would
/// have reached them, so the ⊕-accumulation order — and hence the sum — is
/// bit-identical to the filtered full product.
#[test]
fn both_gated_symbols_contracted_drives_from_the_candidate_pairs() {
    let (mut vars, mut eqs) = pir_vars();
    vars.insert(
        "total".into(),
        json!({
            "type": "unknown",
            "shape": ["one"]}),
    );
    eqs.push(json!({"lhs": "total", "rhs": {
        "op": "faq",
        "reduce": "+",
        "output_idx": ["k"],
        "ranges": {
            "k": {"from": "one"},
            "c": {"from": "cells"},
            "r": {"from": "points"}
        },
        "join": overlap_clause(),
        "filter": contains("c", "r"),
        "args": ["src_W", "src_S", "src_E", "src_N", "px", "py"],
        "expr": {"op": "+", "args": [ix("src_W", "c"), ix("px", "r")]}
    }}));
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "overlap_pair_drive"},
        "index_sets": pir_index_sets(),
        "models": {"Pairs": {"variables": Value::Object(vars), "equations": Value::Array(eqs)}}
    });
    let opts = ProblemOptions {
        // The pipeline's per-cell walk is refused by a strict native (#484), so
        // these semantics are checked on the reference evaluator.
        compiler: Some(earthsci_ast::Compiler::Interpreter),
        model_name: Some("Pairs".into()),
        ..Default::default()
    };
    reset_overlap_enum_visits();
    let prep = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            // The pipeline's per-cell walk is refused by a strict native (#484), so
            // these semantics are checked on the reference evaluator.
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            const_arrays: pir_arrays(),
            ..opts
        },
    )
    .expect("prepare");
    let visits = overlap_enum_visits();

    // The four contained (point, cell) pairs, folded in the odometer's own
    // order — `c` slow, `r` fast — which is exactly the order the pair drive
    // reproduces: (r1,c1), (r2,c2), (r3,c2), (r5,c4).
    let want = (PIR_W[0] + PIR_X[0])
        + (PIR_W[1] + PIR_X[1])
        + (PIR_W[1] + PIR_X[2])
        + (PIR_W[3] + PIR_X[4]);
    let got = observed_field(&prep, "total").expect("total materialized");
    assert_eq!(got.len(), 1);
    assert_eq!(got.iter().next().copied().unwrap(), want);
    // 6 candidate pairs drive the walk, not the 4*5 = 20 full product.
    assert_eq!(visits, 6);
}

#[test]
fn removing_the_overlap_driver_preserves_membership_without_a_narrow_filter() {
    use earthsci_ast::Compiler;
    use earthsci_ast::extension::broad_phase::set_join_gate_enabled;

    let (mut vars, mut eqs) = pir_vars();
    vars.insert(
        "hits".into(),
        json!({"type": "unknown", "shape": ["points"]}),
    );
    eqs.push(json!({"lhs": {
        "op": "faq",
        "args": ["hits"],
        "output_idx": ["r"],
        "ranges": {"r": {"from": "points"}},
        "expr": ix("hits", "r")
    }, "rhs": {
        "op": "faq",
        "reduce": "+",
        "output_idx": ["r"],
        "ranges": {"r": {"from": "points"}, "c": {"from": "cells"}},
        "join": overlap_clause(),
        "args": [],
        "expr": 1
    }}));
    vars.insert(
        "guard".into(),
        json!({"type": "parameter", "shape": ["one"]}),
    );
    vars.insert(
        "pair".into(),
        json!({"type": "unknown", "shape": ["points", "cells"]}),
    );
    // A dense pointwise mask still leaves rejected cells unreachable. If the
    // filter ran at source position 4, its const-array gather would fault.
    eqs.push(json!({"lhs": "pair", "rhs": {
        "op": "faq",
        "reduce": "+",
        "output_idx": ["r", "c"],
        "ranges": {"r": {"from": "points"}, "c": {"from": "cells"}},
        "join": overlap_clause(),
        "args": [],
        "filter": {"op": "index", "args": ["guard", {
            "op": "ifelse", "args": [{"op": "==", "args": ["r", 4]}, 0, 1]
        }]},
        "expr": 1
    }}));
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "overlap_membership_without_filter"},
        "index_sets": pir_index_sets(),
        "models": {"Probe": {"variables": vars, "equations": eqs}}
    });
    for (compiler, enabled) in [
        (Compiler::Native, true),
        (Compiler::Native, false),
        (Compiler::Interpreter, true),
        (Compiler::Interpreter, false),
    ] {
        let mut arrays = pir_arrays();
        arrays.insert("guard".into(), arr1(&[1.0]));
        let previous = set_join_gate_enabled(enabled);
        let result = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                compiler: Some(compiler),
                model_name: Some("Probe".into()),
                const_arrays: arrays,
                ..Default::default()
            },
        );
        set_join_gate_enabled(previous);
        let problem = result.expect("build metadata-only envelope dependencies");
        let got = observed_field(&problem, "hits").expect("hits materialized");
        assert_eq!(
            got.iter().copied().collect::<Vec<_>>(),
            [1.0, 1.0, 2.0, 0.0, 2.0]
        );
        let pair = observed_field(&problem, "pair").expect("pairs materialized");
        assert_eq!(pair.sum(), 6.0);
        assert_eq!(pair[[3, 0]], 0.0);
    }
}

#[test]
fn overlap_preserves_the_fold_order_of_a_reverse_window() {
    use earthsci_ast::Compiler;
    use earthsci_ast::extension::broad_phase::set_join_gate_enabled;

    let (mut vars, mut eqs) = pir_vars();
    vars.insert(
        "terms".into(),
        json!({"type": "parameter", "shape": ["cells"]}),
    );
    vars.insert(
        "suffix".into(),
        json!({"type": "unknown", "shape": ["points"]}),
    );
    eqs.push(json!({"lhs": "suffix", "rhs": {
        "op": "faq",
        "reduce": "+",
        "output_idx": ["r"],
        "ranges": {"r": {"from": "points"}, "c": {"from": "cells"}},
        "join": overlap_clause(),
        "args": [],
        "filter": {"op": ">=", "args": ["c", "r"]},
        "expr": ix("terms", "c")
    }}));
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "overlap_reverse_window"},
        "index_sets": {
            "points": {"kind": "interval", "size": 3},
            "cells": {"kind": "interval", "size": 3}
        },
        "models": {"Probe": {"variables": vars, "equations": eqs}}
    });
    for (compiler, enabled) in [
        (Compiler::Native, true),
        (Compiler::Interpreter, true),
        (Compiler::Interpreter, false),
    ] {
        let arrays = HashMap::from([
            ("px".into(), arr1(&[1.0, 1.0, 4.0])),
            ("py".into(), arr1(&[1.0, 1.0, 4.0])),
            ("src_W".into(), arr1(&[0.0; 3])),
            ("src_S".into(), arr1(&[0.0; 3])),
            ("src_E".into(), arr1(&[2.0, 2.0, 3.0])),
            ("src_N".into(), arr1(&[2.0, 2.0, 3.0])),
            ("terms".into(), arr1(&[1e16, -1e16, 1.0])),
        ]);
        let previous = set_join_gate_enabled(enabled);
        let result = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                compiler: Some(compiler),
                model_name: Some("Probe".into()),
                const_arrays: arrays,
                ..Default::default()
            },
        );
        set_join_gate_enabled(previous);
        let problem = result.expect("build overlap-gated suffix");
        let got = observed_field(&problem, "suffix").expect("suffix materialized");
        assert_eq!(got.iter().copied().collect::<Vec<_>>(), [0.0, -1e16, 0.0]);
    }
}

#[test]
fn native_indexed_derivative_keeps_overlap_membership() {
    let (mut vars, mut eqs) = pir_vars();
    vars.insert(
        "u".into(),
        json!({"type": "unknown", "shape": ["points"], "default": 0.0}),
    );
    eqs.push(json!({
        "lhs": {
            "op": "faq",
            "args": ["u"],
            "output_idx": ["r"],
            "ranges": {"r": {"from": "points"}},
            "expr": {"op": "D", "args": [ix("u", "r")], "wrt": "t"}
        },
        "rhs": {
            "op": "faq",
            "args": [],
            "output_idx": ["r"],
            "ranges": {"r": {"from": "points"}, "c": {"from": "cells"}},
            "join": overlap_clause(),
            "expr": "c"
        }
    }));
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "overlap_derivative"},
        "index_sets": pir_index_sets(),
        "models": {"Probe": {"variables": vars, "equations": eqs}}
    });
    let problem = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(earthsci_ast::Compiler::Native),
            model_name: Some("Probe".into()),
            const_arrays: pir_arrays(),
            ..Default::default()
        },
    )
    .expect("build indexed derivative");
    let mut rhs = problem.debug_solve_rhs().expect("native RHS");
    assert_eq!(rhs.eval(&[0.0; 5], 0.0), [1.0, 2.0, 3.0, 0.0, 7.0]);
}

/// BOTH gated symbols already bound (they are the aggregate's two OUTPUT
/// indices) ⇒ a single membership test per cell. A rejected cell is never
/// visited and must read as the semiring identity — the §5.5.6 IDENTITY FILL,
/// which on a producer never arose (every position is invented) but on a dense
/// aggregate is a correctness requirement.
#[test]
fn both_gated_symbols_bound_is_a_membership_test_with_identity_fill() {
    let (mut vars, mut eqs) = pir_vars();
    vars.insert(
        "hit".into(),
        json!({
            "type": "unknown",
            "shape": ["points", "cells"]}),
    );
    eqs.push(json!({"lhs": "hit", "rhs": {
        "op": "faq",
        "reduce": "+",
        "output_idx": ["r", "c"],
        "ranges": {"r": {"from": "points"}, "c": {"from": "cells"}},
        "join": overlap_clause(),
        "args": ["src_W", "src_S", "src_E", "src_N", "px", "py"],
        "expr": {"op": "ifelse", "args": [contains("c", "r"), 1.0, 0.0]}
    }}));
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "overlap_membership"},
        "index_sets": pir_index_sets(),
        "models": {"Member": {"variables": Value::Object(vars), "equations": Value::Array(eqs)}}
    });
    let opts = ProblemOptions {
        // The pipeline's per-cell walk is refused by a strict native (#484), so
        // these semantics are checked on the reference evaluator.
        compiler: Some(earthsci_ast::Compiler::Interpreter),
        model_name: Some("Member".into()),
        ..Default::default()
    };
    reset_overlap_enum_visits();
    let prep = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            // The pipeline's per-cell walk is refused by a strict native (#484), so
            // these semantics are checked on the reference evaluator.
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            const_arrays: pir_arrays(),
            ..opts
        },
    )
    .expect("prepare");
    let visits = overlap_enum_visits();

    let got = observed_field(&prep, "hit").expect("hit materialized");
    assert_eq!(got.shape(), &[5, 4]);
    // The four containments survive; every other position — the two candidate
    // pairs the narrow phase drops as well as the fourteen the gate rejects
    // outright — is the additive identity, not a hole and not NaN.
    let hits = [(0usize, 0usize), (1, 1), (2, 1), (4, 3)];
    for r in 0..5usize {
        for c in 0..4usize {
            let want = if hits.contains(&(r, c)) { 1.0 } else { 0.0 };
            assert_eq!(got[IxDyn(&[r, c])], want, "hit[{r},{c}]");
        }
    }
    // Only the 6 candidate positions evaluate the body at all; the other 14 are
    // filled with the additive identity without a visit.
    assert_eq!(visits, 6);
}

#[test]
fn ring_overlap_resolves_producer_position_axes() {
    use earthsci_ast::{Key, materialize_value_invention};

    let model = serde_json::json!({
        "index_sets": {
            "sources": {"kind": "interval", "size": 2},
            "targets": {"kind": "interval", "size": 2},
            "verts": {"kind": "interval", "size": 3},
            "coord": {"kind": "interval", "size": 2},
            "hits": {"kind": "derived", "from_faq": "ring_hits"}
        },
        "variables": {
            "src": {"type": "parameter", "shape": ["sources", "verts", "coord"]},
            "tgt": {"type": "parameter", "shape": ["targets", "verts", "coord"]},
            "hit": {"type": "unknown", "shape": ["hits"]}
        },
        "equations": [{
            "lhs": {"op": "index", "args": ["hit", "p"]},
            "rhs": {
                "op": "faq", "id": "ring_hits", "semiring": "bool_and_or",
                "distinct": true, "output_idx": ["p"],
                "ranges": {"i": {"from": "sources"}, "j": {"from": "targets"}},
                "join": [{"overlap": {"src_env": ["src"], "tgt_env": ["tgt"]}}],
                "key": "i",
                "expr": {"op": "true", "args": []}
            }
        }]
    });
    let triangle = |x: f64| [x, x, x + 1.0, x, x, x + 1.0];
    let rings = |a, b| {
        let values = triangle(a).into_iter().chain(triangle(b)).collect();
        ArrayD::from_shape_vec(IxDyn(&[2, 3, 2]), values).unwrap()
    };
    let arrays = HashMap::from([
        ("src".into(), rings(0.0, 4.0)),
        ("tgt".into(), rings(1.0, 8.0)),
    ]);
    let result =
        materialize_value_invention(&model, &arrays, &HashMap::new(), &HashMap::new()).unwrap();
    assert_eq!(result.members["ring_hits"], [Key::Int(1)]);
}
