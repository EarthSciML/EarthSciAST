//! `cell_program` (API_SPEC §5.8, "Evaluation at cells"): a program evaluated
//! at a run-time list of cells, each written element equal bit for bit to the
//! whole-domain evaluation, every other element of `du` left as it was.
//!
//! The model is a miniature of a size-resolved aerosol equilibrium operator
//! (MOSAIC's MESA, which a relaxation solve evaluates section by section):
//! cells are `[lev, bin]`, and the documents the call must serve hold
//!
//! * a state over exactly the cell sets (`aw[lev, bin]`) and states with an
//!   extra axis (`n[lev, bin, ion]`, `e[lev, bin, salt]`);
//! * a state over fewer sets (`gas[lev]`) that the operator neither reads nor
//!   writes anything but zero, spelled as a planner's derived document spells
//!   it (`D(gas) = makearray(…, [0.0])`);
//! * an operator reference (esm-spec §9.6.4) whose bindings pass whole arrays
//!   and the cell's indices, the body reading the arrays at that cell;
//! * a whole-array elementwise observed (`poor = ifelse(aw > 0.5, 1, 0)`);
//! * a level-dependent array parameter (`dz[lev]`) and a table over other
//!   sets (`tab[salt, ion]`).

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{
    CellProgram, Compiler, LaneKind, PassSwitches, ProblemOptions, RhsError, RhsProgram,
    RhsSelection, TermOrigin, esm_problem, rhs_program,
};
use serde_json::{Value, json};

const NLEV: i32 = 5;
const NBIN: i32 = 3;

fn ix(v: &str, subs: &[&str]) -> Value {
    let mut args = vec![json!(v)];
    args.extend(subs.iter().map(|s| json!(s)));
    json!({"op": "index", "args": args})
}

fn faq(out: &[&str], ranges: Value, expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": out, "ranges": ranges, "expr": expr})
}

fn deq(var: &str, out: &[&str], ranges: Value, rhs: Value) -> Value {
    json!({
        "lhs": faq(out, ranges.clone(), json!({"op": "D", "args": [ix(var, out)], "wrt": "t"})),
        "rhs": faq(out, ranges, rhs)
    })
}

/// The model; `e_rate` is `D(e)`'s summand at `[k, b, s]`.
fn doc(e_rate: Value) -> Value {
    let kbs = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "s": {"from": "salt"}});
    let kbi = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "i": {"from": "ion"}});
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    // pair(n, k, b, s, tab) = Σ_i tab[s, i] n[k, b, i], the body reading the
    // whole array `n` at the cell its scalar parameters name.
    let pair_body = json!({"op": "faq", "args": [], "output_idx": [],
        "ranges": {"i": {"from": "ion"}}, "reduce": "+",
        "expr": {"op": "*", "args": [ix("tab", &["s", "i"]), ix("n", &["k", "b", "i"])]}});
    let pair = json!({"op": "apply_operator", "args": [], "name": "pair",
        "bindings": {"n": "n", "k": "k", "b": "b", "s": "s", "tab": "tab"}});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "cell_program", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN},
            "ion": {"kind": "interval", "size": 2},
            "salt": {"kind": "interval", "size": 2}
        },
        "models": {"M": {
            "operators": {"pair": {"params": ["n", "k", "b", "s", "tab"], "body": pair_body}},
            "variables": {
                "e": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"], "default": 0.5},
                "n": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "ion"], "default": 1.0},
                "aw": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.7},
                "gas": {"type": "unknown", "units": "1", "shape": ["lev"], "default": 2.0},
                "elec": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"]},
                "poor": {"type": "unknown", "units": "1", "shape": ["lev", "bin"]},
                "dz": {"type": "parameter", "units": "1", "shape": ["lev"],
                       "default": [1.0, 1.5, 2.25, 3.0, 4.5]},
                "tab": {"type": "parameter", "units": "1", "shape": ["salt", "ion"],
                        "default": [[1.0, 2.0], [0.5, 3.0]]}
            },
            "equations": [
                {"lhs": "elec", "rhs": faq(&["k", "b", "s"], kbs.clone(), pair)},
                {"lhs": "poor", "rhs": {"op": "ifelse", "args": [
                    {"op": ">", "args": ["aw", 0.5]}, 1.0, 0.0]}},
                deq("e", &["k", "b", "s"], kbs.clone(), e_rate),
                deq("n", &["k", "b", "i"], kbi, json!({"op": "*", "args": [
                    -0.1, ix("n", &["k", "b", "i"]), ix("dz", &["k"])]})),
                deq("aw", &["k", "b"], kb, json!({"op": "-", "args": [
                    ix("poor", &["k", "b"]), ix("aw", &["k", "b"])]})),
                {"lhs": {"op": "D", "args": ["gas"], "wrt": "t"},
                 "rhs": {"op": "makearray", "args": [], "regions": [[[1, NLEV]]], "values": [0.0]}}
            ]
        }}
    })
}

/// `D(e)[k, b, s] = elec dz[k] − e poor`: the reference, the hoisted
/// level read and the whole-array observed, all at the cell.
fn e_rate() -> Value {
    json!({"op": "-", "args": [
        {"op": "*", "args": [ix("elec", &["k", "b", "s"]), ix("dz", &["k"])]},
        {"op": "*", "args": [ix("e", &["k", "b", "s"]), ix("poor", &["k", "b"])]}
    ]})
}

fn program(d: &Value) -> RhsProgram {
    program_with(d, false)
}

/// The program, with array parameters as runtime inputs (forcing slots)
/// when `arrays`.
fn program_with(d: &Value, arrays: bool) -> RhsProgram {
    let prob = esm_problem(
        d,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            runtime_array_parameters: arrays.into(),
            ..Default::default()
        },
    )
    .expect("builds");
    rhs_program(&prob).expect("program")
}

fn sets() -> Vec<String> {
    vec!["lev".to_string(), "bin".to_string()]
}

/// A state vector of distinct, irregular values.
fn varied(n: usize) -> Vec<f64> {
    (0..n)
        .map(|k| 0.1 + ((k * 7919) % 101) as f64 / 101.0)
        .collect()
}

struct Case {
    prog: RhsProgram,
    u: Vec<f64>,
    aux: Vec<f64>,
    p: Vec<f64>,
    whole: Vec<f64>,
}

fn case() -> Case {
    let prog = program(&doc(e_rate()));
    let u = varied(prog.layout().u_len);
    evaluated_case(prog, u)
}

fn evaluated_case(prog: RhsProgram, u: Vec<f64>) -> Case {
    let aux = vec![0.0; prog.layout().aux_len];
    evaluated_case_with_aux(prog, u, aux)
}

fn evaluated_case_with_aux(prog: RhsProgram, u: Vec<f64>, aux: Vec<f64>) -> Case {
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let mut whole = vec![f64::NAN; u.len()];
    let mut ws = prog.new_workspace();
    prog.eval_into(
        &u,
        &aux,
        &p,
        0.0,
        &prog.default_forcing(),
        &mut whole,
        &mut ws,
    )
    .expect("whole-domain eval");
    Case {
        prog,
        u,
        aux,
        p,
        whole,
    }
}

/// The slots of the whole-domain layout on `cell` of each state that carries
/// both cell sets.
fn slots_on(prog: &RhsProgram, cell: (i32, i32)) -> Vec<usize> {
    let mut out = Vec::new();
    for b in &prog.layout().u {
        let (Some(dk), Some(db)) = (
            b.sets.iter().position(|s| s == "lev"),
            b.sets.iter().position(|s| s == "bin"),
        ) else {
            continue;
        };
        for slot in b.base..b.base + b.len() {
            let mut rem = slot - b.base;
            let mut g = Vec::with_capacity(b.storage.len());
            for (lo, hi) in &b.storage {
                let n = (hi - lo + 1) as usize;
                g.push(lo + (rem % n) as i64);
                rem /= n;
            }
            if g[dk] == i64::from(cell.0) && g[db] == i64::from(cell.1) {
                out.push(slot);
            }
        }
    }
    out
}

fn eval_at(c: &Case, cp: &CellProgram, cells: &[(i32, i32)]) -> Vec<f64> {
    let flat: Vec<i32> = cells.iter().flat_map(|&(k, b)| [k, b]).collect();
    let mut du = vec![f64::NAN; c.u.len()];
    let mut ws = cp.new_workspace();
    cp.eval_cells_into(
        &c.u,
        &c.aux,
        &c.p,
        0.0,
        &c.prog.default_forcing(),
        &flat,
        &mut du,
        &mut ws,
    )
    .expect("cell eval");
    du
}

#[test]
fn every_listed_cell_is_the_whole_domain_value_bit_for_bit() {
    let c = case();
    for capacity in [1, 2, 4, 64] {
        let cp = c
            .prog
            .cell_program(&sets(), capacity)
            .expect("cell program");
        assert_eq!(cp.sets(), sets().as_slice());
        // Cells in no particular order, more than one batch, one twice.
        let cells = [(3, 2), (1, 1), (5, 3), (2, 3), (3, 2), (4, 1)];
        let du = eval_at(&c, &cp, &cells);
        let mut listed = std::collections::HashSet::new();
        for &cell in &cells {
            for s in slots_on(&c.prog, cell) {
                assert_eq!(
                    du[s].to_bits(),
                    c.whole[s].to_bits(),
                    "capacity {capacity}, cell {cell:?}, slot {s}"
                );
                listed.insert(s);
            }
        }
        // Every other element is left as it was, `gas` (over `lev` alone)
        // included.
        for (s, v) in du.iter().enumerate() {
            if !listed.contains(&s) {
                assert!(v.is_nan(), "capacity {capacity}: slot {s} was written");
            }
        }
    }
}

/// `smaller_batches`: a program of capacity 16 called with 1 to 15 cells
/// (every cell of the grid) runs each batch at the smallest of 4 and 1 that
/// holds it, with the bits of the full batch (the pass off) and of the
/// whole domain.
#[test]
fn a_batch_smaller_than_the_capacity_runs_at_a_smaller_capacity() {
    let d = doc(e_rate());
    let build = |on: bool| {
        let prob = esm_problem(
            &d,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                passes: PassSwitches::new()
                    .with("smaller_batches", on)
                    .expect("a pass"),
                ..Default::default()
            },
        )
        .expect("builds");
        rhs_program(&prob).expect("program")
    };
    let prog = build(true);
    let u = varied(prog.layout().u_len);
    let c = evaluated_case(prog, u);
    let off = build(false);
    let cp = c.prog.cell_program(&sets(), 16).expect("cell program");
    let cp_off = off.cell_program(&sets(), 16).expect("cell program");
    let fired = |cp: &CellProgram| {
        let r = cp
            .passes()
            .iter()
            .find(|r| r.name == "smaller_batches")
            .expect("a record");
        (r.ran, r.fired)
    };
    assert_eq!(fired(&cp), (true, 2), "capacities 4 and 1");
    assert_eq!(fired(&cp_off), (false, 0));
    let all: Vec<(i32, i32)> = (1..=NLEV)
        .flat_map(|k| (1..=NBIN).map(move |b| (k, b)))
        .collect();
    for n in 1..=all.len() {
        // A different cell first each time.
        let cells: Vec<_> = all.iter().cycle().skip(n).take(n).copied().collect();
        let du = eval_at(&c, &cp, &cells);
        let du_off = eval_at(&c, &cp_off, &cells);
        for &cell in &cells {
            for s in slots_on(&c.prog, cell) {
                assert_eq!(du[s].to_bits(), c.whole[s].to_bits(), "{n} cells, {cell:?}");
                assert_eq!(du[s].to_bits(), du_off[s].to_bits(), "{n} cells, {cell:?}");
            }
        }
    }
}

#[test]
fn padding_uses_the_active_cells_state_for_strict_subscripts() {
    // An inactive lane initialized to zero would read outside this table.
    let rate = json!({"op": "index", "args": [
        "tab", "s", {"op": "floor", "args": [{"op": "*", "args": [
            ix("aw", &["k", "b"]), ix("A.factor", &["k", "b"])
        ]}]}
    ]});
    let mut d = doc(rate);
    d["models"]["A"] = json!({
        "variables": {
            "factor": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 1.0}
        },
        "equations": [deq("factor", &["k", "b"],
            json!({"k": {"from": "lev"}, "b": {"from": "bin"}}), json!(1.0))]
    });
    let prog = program(&d)
        .select(&RhsSelection {
            writes: Some(["M.e", "M.n", "M.aw", "M.gas"].map(str::to_owned).to_vec()),
            terms: Some(vec![TermOrigin::Component {
                component: "M".into(),
            }]),
        })
        .expect("selected operator");
    assert_eq!(prog.layout().aux_len, (NLEV * NBIN) as usize);
    let u = vec![1.0; prog.layout().u_len];
    let mut aux = vec![1.0; prog.layout().aux_len];
    aux[(2 + NLEV) as usize] = 2.0; // Cell (3, 2) uses a different table entry.
    let case = evaluated_case_with_aux(prog, u, aux);
    let cp = case.prog.cell_program(&sets(), 3).unwrap();
    let du = eval_at(&case, &cp, &[(3, 2), (1, 1)]);
    let batch = [3, 2, 1, 1];
    let slots = cp.lane_slots(&batch).unwrap();
    assert_eq!(slots.capacity, 3);
    assert_eq!(slots.aux, [(2 + NLEV) as usize, 0, (2 + NLEV) as usize]);
    let mut filled = vec![f64::NAN; case.u.len()];
    cp.eval_batch_filled(
        &batch,
        &case.p,
        0.0,
        &case.prog.default_forcing(),
        &mut filled,
        &mut cp.new_workspace(),
        |lu, la| {
            for (dst, &slot) in lu.iter_mut().zip(&slots.u) {
                if slot != usize::MAX {
                    *dst = case.u[slot];
                }
            }
            for (dst, &slot) in la.iter_mut().zip(&slots.aux) {
                if slot != usize::MAX {
                    *dst = case.aux[slot];
                }
            }
        },
    )
    .expect("padding repeats the first lane's state and auxiliary input");
    assert!(
        filled
            .iter()
            .zip(&du)
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    for s in slots_on(&case.prog, (3, 2)) {
        assert_eq!(du[s].to_bits(), case.whole[s].to_bits());
    }
}

#[test]
fn foreign_cell_workspace_is_rejected_before_copying() {
    let c = case();
    let small = c.prog.cell_program(&sets(), 1).unwrap();
    let large = c.prog.cell_program(&sets(), 2).unwrap();
    let mut du = vec![23.0; c.u.len()];
    let err = large
        .eval_cells_into(
            &c.u,
            &c.aux,
            &c.p,
            0.0,
            &c.prog.default_forcing(),
            &[1, 1, 2, 2],
            &mut du,
            &mut small.new_workspace(),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        RhsError::ForeignProgram { what: "workspace" }
    ));
    assert!(du.iter().all(|&v| v == 23.0));
}

#[test]
fn repeated_nested_references_keep_distinct_scalar_bindings_and_lane_indices() {
    let mut d = doc(e_rate());
    let m = &mut d["models"]["M"];
    let params = json!(["n", "k", "b", "s", "tab", "__lane"]);
    let pair = &mut m["operators"]["pair"];
    pair["params"] = params.clone();
    pair["body"] = json!({"op": "+", "args": [pair["body"].take(), "__lane"]});
    let call = |name: &str, extra: Value| {
        json!({"op": "apply_operator", "args": [], "name": name,
            "bindings": {"n": "n", "k": "k", "b": "b", "s": "s", "tab": "tab", "__lane": extra}})
    };
    let mut name = "pair".to_string();
    for i in 0..8 {
        let next = format!("pair_{i}");
        m["operators"][&next] = json!({"params": params, "body": {"op": "+", "args": [
            call(&name, json!("__lane")), call(&name, json!(2.0))
        ]}});
        name = next;
    }
    m["equations"][0]["rhs"]["expr"] = call(&name, json!(1.0));
    let prog = program(&d);
    let u = varied(prog.layout().u_len);
    let c = evaluated_case(prog, u);
    let cp = c.prog.cell_program(&sets(), 4).unwrap();
    let listed = [(3, 2), (1, 1), (5, 3)];
    let du = eval_at(&c, &cp, &listed);
    for cell in listed {
        for s in slots_on(&c.prog, cell) {
            assert_eq!(du[s].to_bits(), c.whole[s].to_bits());
        }
    }
}

#[test]
fn all_cells_write_every_carried_state_element() {
    let c = case();
    let cp = c.prog.cell_program(&sets(), 4).expect("cell program");
    let mut cells = Vec::new();
    for b in 1..=NBIN {
        for k in 1..=NLEV {
            cells.push((k, b));
        }
    }
    let du = eval_at(&c, &cp, &cells);
    let gas = c.prog.layout().block("M.gas").expect("gas block");
    for (s, v) in du.iter().enumerate() {
        if (gas.base..gas.base + gas.len()).contains(&s) {
            assert!(v.is_nan(), "gas slot {s} was written");
        } else {
            assert_eq!(v.to_bits(), c.whole[s].to_bits(), "slot {s}");
        }
    }
}

#[test]
fn a_read_of_another_cell_is_refused() {
    // e[k, b, s] reads aw at the level below (the first level its own).
    let below = json!({"op": "index", "args": ["aw",
        {"op": "max", "args": [{"op": "-", "args": ["k", 1]}, 1]}, "b"]});
    let rate = json!({"op": "*", "args": [ix("e", &["k", "b", "s"]), below]});
    let prog = program(&doc(rate));
    let err = prog
        .cell_program(&sets(), 4)
        .expect_err("a read of another cell is refused")
        .to_string();
    assert!(err.contains("lane"), "unexpected error: {err}");
}

/// A named intermediate `m[k, b, e]`, read by a derivative observed that
/// declares no shape and runs over part of `salt2` by the range `[1, 3]`:
/// `D(w)[k, b] = Σ_{j ≤ 3} d[k, b, j]`, `d = inv(m, level, section, j)`, the
/// operator's body reading `m`, through another operator, at the cell its
/// parameters name.
fn named_intermediate(level: Value, section: Value) -> Value {
    let (lev, bin) = (json!({"from": "lev"}), json!({"from": "bin"}));
    let kb = json!({"k": lev, "b": bin});
    let kbe = json!({"k": lev, "b": bin, "e": {"from": "salt2"}});
    let kbj = json!({"k": lev, "b": bin, "j": [1, 3]});
    let inv = json!({"op": "apply_operator", "args": [], "name": "inv",
        "bindings": {"m": "m", "k": level, "b": section, "j": "j"}});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "named_intermediate", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN},
            "salt2": {"kind": "interval", "size": 4}
        },
        "models": {"M": {
            "operators": {"inv": {"params": ["m", "k", "b", "j"],
                "body": {"op": "/", "args": [1.0, {"op": "apply_operator", "args": [], "name": "at",
                    "bindings": {"x": "m", "p": "k", "q": "b", "r": "j"}}]}},
                "at": {"params": ["x", "p", "q", "r"], "body": ix("x", &["p", "q", "r"])}},
            "variables": {
                "a": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.7},
                "w": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.5},
                "m": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt2"]},
                "d": {"type": "unknown", "units": "1"}
            },
            "equations": [
                {"lhs": "m", "rhs": faq(&["k", "b", "e"], kbe, json!({"op": "*", "args": [
                    ix("a", &["k", "b"]), {"op": "exp", "args": [{"op": "*", "args": [0.01, "e"]}]}]}))},
                {"lhs": "d", "rhs": faq(&["k", "b", "j"], kbj.clone(), inv)},
                deq("a", &["k", "b"], kb.clone(), json!({"op": "-", "args": [ix("a", &["k", "b"])]})),
                deq("w", &["k", "b"], kb, json!({"op": "faq", "args": [], "output_idx": [],
                    "ranges": {"j": [1, 3]}, "expr": ix("d", &["k", "b", "j"])}))
            ]
        }}
    })
}

/// An observed without a declared shape runs along the sets it reads its
/// output indices along inside an operator's body, when one of its ranges is a
/// literal: read at the lane's own cell, it has a cell program, with the whole
/// domain's bits.
#[test]
fn an_axis_read_only_in_an_operators_body_has_its_set() {
    let prog = program(&named_intermediate(json!("k"), json!("b")));
    let u = varied(prog.layout().u_len);
    let c = evaluated_case(prog, u);
    for sets in [sets(), vec!["lev".to_string()]] {
        let cp = c.prog.cell_program(&sets, 1).expect("cell program");
        let cell: Vec<i32> = [3, 2][..sets.len()].to_vec();
        let mut du = vec![f64::NAN; c.u.len()];
        cp.eval_cells_into(
            &c.u,
            &c.aux,
            &c.p,
            0.0,
            &c.prog.default_forcing(),
            &cell,
            &mut du,
            &mut cp.new_workspace(),
        )
        .expect("cell eval");
        for s in slots_on(&c.prog, (3, 2)) {
            assert_eq!(du[s].to_bits(), c.whole[s].to_bits(), "{sets:?}: slot {s}");
        }
    }
}

/// The same observed reading `m` at another level or section, or along an
/// index that runs over the sections where the levels are meant, stays refused.
#[test]
fn an_operators_read_of_another_cell_is_refused() {
    let below = json!({"op": "max", "args": [{"op": "-", "args": ["k", 1]}, 1]});
    for (level, section) in [
        (below, json!("b")),
        (json!(2), json!("b")),
        (json!("b"), json!("b")),
        (json!("k"), json!(1)),
        (json!("j"), json!("b")),
    ] {
        let prog = program(&named_intermediate(level.clone(), section.clone()));
        let err = prog
            .cell_program(&sets(), 1)
            .expect_err("a read of another cell is refused")
            .to_string();
        assert!(
            err.contains("off its own lane's cell"),
            "{level} {section}: {err}"
        );
    }
}

#[test]
fn a_cell_outside_its_set_is_refused() {
    let c = case();
    let cp = c.prog.cell_program(&sets(), 4).expect("cell program");
    let mut du = vec![0.0; c.u.len()];
    let mut ws = cp.new_workspace();
    let err = cp.eval_cells_into(
        &c.u,
        &c.aux,
        &c.p,
        0.0,
        &c.prog.default_forcing(),
        &[NLEV + 1, 1],
        &mut du,
        &mut ws,
    );
    assert!(err.is_err());
}

#[test]
fn cell_programs_are_send_and_sync() {
    fn check<T: Send + Sync + Clone>() {}
    check::<CellProgram>();
}

/// A data-dependent read along a non-cell axis of an observed over part of
/// the cell sets, at the lane's own level: `tab2[k, j]` at `j = jdx[k, b]`,
/// with `jdx` computed from the state. Each lane reads its own row and its
/// own index.
#[test]
fn a_computed_subscript_reads_each_lanes_own_index() {
    let mut d = doc(e_rate());
    let m = &mut d["models"]["M"];
    m["variables"]["tab2"] = json!({"type": "unknown", "units": "1", "shape": ["lev", "salt"]});
    m["variables"]["jdx"] = json!({"type": "unknown", "units": "1", "shape": ["lev", "bin"]});
    let ks = json!({"k": {"from": "lev"}, "s": {"from": "salt"}});
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let eqs = m["equations"].as_array_mut().unwrap();
    // tab2[k, s] = dz[k] * s (depends on the level), jdx[k, b] = 1 or 2 by aw.
    eqs.push(json!({"lhs": "tab2", "rhs": faq(&["k", "s"], ks,
        json!({"op": "*", "args": [ix("dz", &["k"]), "s"]}))}));
    eqs.push(json!({"lhs": "jdx", "rhs": faq(&["k", "b"], kb,
        json!({"op": "ifelse", "args": [{"op": ">", "args": [ix("aw", &["k", "b"]), 0.5]}, 2, 1]}))}));
    // D(aw)[k, b] gains tab2[k, jdx[k, b]].
    let read = json!({"op": "index", "args": ["tab2", "k", ix("jdx", &["k", "b"])]});
    eqs[4] = deq(
        "aw",
        &["k", "b"],
        json!({"k": {"from": "lev"}, "b": {"from": "bin"}}),
        json!({"op": "+", "args": [read, {"op": "-", "args": [ix("poor", &["k", "b"]), ix("aw", &["k", "b"])]}]}),
    );
    let prog = program(&d);
    let mut u = varied(prog.layout().u_len);
    // aw over 0.5 at some cells, under at others.
    let aw = prog.layout().block("M.aw").expect("aw").clone();
    for (k, slot) in (aw.base..aw.base + aw.len()).enumerate() {
        u[slot] = if k % 3 == 0 { 0.9 } else { 0.2 };
    }
    let aux = vec![0.0; prog.layout().aux_len];
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut whole = vec![f64::NAN; u.len()];
    prog.eval_into(
        &u,
        &aux,
        &p,
        0.0,
        &fs,
        &mut whole,
        &mut prog.new_workspace(),
    )
    .expect("whole");
    let cp = prog.cell_program(&sets(), 4).expect("cell program");
    let mut all = Vec::new();
    for b in 1..=NBIN {
        for k in 1..=NLEV {
            all.extend([k, b]);
        }
    }
    let mut du = vec![f64::NAN; u.len()];
    cp.eval_cells_into(
        &u,
        &aux,
        &p,
        0.0,
        &fs,
        &all,
        &mut du,
        &mut cp.new_workspace(),
    )
    .expect("cells");
    for slot in aw.base..aw.base + aw.len() {
        assert_eq!(du[slot].to_bits(), whole[slot].to_bits(), "aw slot {slot}");
    }
}

/// Declares `act[lev, bin, el]`.
fn d_el(m: &mut Value) {
    m["variables"]["act"] = json!({"type": "unknown", "units": "1", "shape": ["lev", "bin", "el"]});
}

/// An observed that combines a lane array with a whole-domain observed over
/// part of the cell sets read along another axis,
/// `prod[k, b, s] = act[k, b, s] tabk[k, s]`, with `tabk` state-free (each
/// lane reads its own level's row of it).
#[test]
fn an_observed_combines_a_lane_array_with_a_whole_domain_row() {
    let mut d = doc(e_rate());
    let m = &mut d["models"]["M"];
    m["variables"]["tabk"] = json!({"type": "unknown", "units": "1", "shape": ["lev", "salt"]});
    m["variables"]["prod"] =
        json!({"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"]});
    let ks = json!({"k": {"from": "lev"}, "s": {"from": "salt"}});
    let kbs = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "s": {"from": "salt"}});
    let eqs = m["equations"].as_array_mut().unwrap();
    eqs.push(json!({"lhs": "tabk", "rhs": faq(&["k", "s"], ks,
        json!({"op": "+", "args": [ix("dz", &["k"]), {"op": "*", "args": [0.25, "s"]}]}))}));
    // `act` over `el` (longer than `salt`), read at `s` by position.
    d_el(m);
    let eqs = m["equations"].as_array_mut().unwrap();
    eqs.push(json!({"lhs": "act", "rhs": faq(&["k", "b", "l"],
        json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "l": {"from": "el"}}),
        json!({"op": "*", "args": [ix("aw", &["k", "b"]), "l"]}))}));
    eqs.push(json!({"lhs": "prod", "rhs": faq(&["k", "b", "s"], kbs.clone(),
        json!({"op": "*", "args": [
            {"op": "ifelse", "args": [{"op": "==", "args": ["s", 2]}, 0, ix("act", &["k", "b", "s"])]},
            ix("tabk", &["k", "s"])]}))}));
    eqs[2] = deq(
        "e",
        &["k", "b", "s"],
        kbs,
        json!({"op": "-", "args": [
        ix("prod", &["k", "b", "s"]), ix("e", &["k", "b", "s"])]}),
    );
    d["index_sets"]["el"] = json!({"kind": "interval", "size": 3});
    let prog = program(&d);
    let u = varied(prog.layout().u_len);
    let aux = vec![0.0; prog.layout().aux_len];
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut whole = vec![f64::NAN; u.len()];
    prog.eval_into(
        &u,
        &aux,
        &p,
        0.0,
        &fs,
        &mut whole,
        &mut prog.new_workspace(),
    )
    .expect("whole");
    let e = prog.layout().block("M.e").expect("e").clone();
    for capacity in [1, 4] {
        let cp = prog.cell_program(&sets(), capacity).expect("cell program");
        let mut all = Vec::new();
        for b in 1..=NBIN {
            for k in 1..=NLEV {
                all.extend([k, b]);
            }
        }
        let mut du = vec![f64::NAN; u.len()];
        cp.eval_cells_into(
            &u,
            &aux,
            &p,
            0.0,
            &fs,
            &all,
            &mut du,
            &mut cp.new_workspace(),
        )
        .expect("cells");
        for slot in e.base..e.base + e.len() {
            assert_eq!(
                du[slot].to_bits(),
                whole[slot].to_bits(),
                "capacity {capacity}, e slot {slot}: whole {} cells {}",
                whole[slot],
                du[slot]
            );
        }
    }
}

/// The same combination at a production column's extents (59 levels, 8
/// sections, 19 electrolytes read at 15 salts), 16 cells a batch.
#[test]
fn an_observed_combines_a_lane_array_with_a_row_at_column_extents() {
    let (nlev, nbin, nel, nsalt) = (59i32, 8i32, 19i32, 15i32);
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let kbs = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "s": {"from": "salt"}});
    let kbl = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "l": {"from": "el"}});
    let ks = json!({"k": {"from": "lev"}, "s": {"from": "salt"}});
    let dz: Vec<f64> = (0..nlev).map(|k| 1.0 + 0.01 * f64::from(k)).collect();
    let d = json!({
        "esm": "2.0.0",
        "metadata": {"name": "cell_program_column", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": nlev},
            "bin": {"kind": "interval", "size": nbin},
            "el": {"kind": "interval", "size": nel},
            "salt": {"kind": "interval", "size": nsalt}
        },
        "models": {"M": {
            "variables": {
                "aw": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.7},
                "e": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"], "default": 0.5},
                "act": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "el"]},
                "tabk": {"type": "unknown", "units": "1", "shape": ["lev", "salt"]},
                "prod": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"]},
                "dz": {"type": "parameter", "units": "1", "shape": ["lev"], "default": dz}
            },
            "equations": [
                {"lhs": "act", "rhs": faq(&["k", "b", "l"], kbl,
                    json!({"op": "*", "args": [ix("aw", &["k", "b"]), "l"]}))},
                {"lhs": "tabk", "rhs": faq(&["k", "s"], ks,
                    json!({"op": "+", "args": [ix("dz", &["k"]), {"op": "*", "args": [0.25, "s"]}]}))},
                {"lhs": "prod", "rhs": faq(&["k", "b", "s"], kbs.clone(),
                    json!({"op": "*", "args": [ix("act", &["k", "b", "s"]), ix("tabk", &["k", "s"])]}))},
                deq("e", &["k", "b", "s"], kbs, json!({"op": "-", "args": [
                    ix("prod", &["k", "b", "s"]), ix("e", &["k", "b", "s"])]})),
                deq("aw", &["k", "b"], kb, json!({"op": "*", "args": [json!({"op": "index", "args": ["act", "k", "b", 19]}), ix("aw", &["k", "b"])]}))
            ]
        }}
    });
    for arrays in [false, true] {
        let prog = program_with(&d, arrays);
        let u = varied(prog.layout().u_len);
        let aux = vec![0.0; prog.layout().aux_len];
        let p = prog
            .parameter_vector(&Default::default())
            .expect("defaults");
        let fs = prog.default_forcing();
        let mut whole = vec![f64::NAN; u.len()];
        prog.eval_into(
            &u,
            &aux,
            &p,
            0.0,
            &fs,
            &mut whole,
            &mut prog.new_workspace(),
        )
        .expect("whole");
        let cp = prog.cell_program(&sets(), 16).expect("cell program");
        let mut all = Vec::new();
        for b in 1..=nbin {
            for k in 1..=nlev {
                all.extend([k, b]);
            }
        }
        let mut du = vec![f64::NAN; u.len()];
        cp.eval_cells_into(
            &u,
            &aux,
            &p,
            0.0,
            &fs,
            &all,
            &mut du,
            &mut cp.new_workspace(),
        )
        .expect("cells");
        let e = prog.layout().block("M.e").expect("e").clone();
        let bad = (e.base..e.base + e.len())
            .filter(|&s| du[s].to_bits() != whole[s].to_bits())
            .count();
        assert_eq!(
            bad,
            0,
            "arrays {arrays}: {bad} of {} elements of e differ",
            e.len()
        );
    }
}

/// MESA's `sat0 = activity / keq` at a column's extents: `keq[lev, salt]` is
/// state-free, built from whole-array elementwise observeds over `lev`
/// (`temp = max(theta exner, 190)`), and `activity` is a branch between two
/// lane observeds over another set (`el`), read at the salts.
#[test]
fn mesas_saturation_ratio_at_column_extents() {
    let (nlev, nbin, nel, nsalt) = (59i32, 8i32, 19i32, 15i32);
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let kbs = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "s": {"from": "salt"}});
    let kbl = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "l": {"from": "el"}});
    let ks = json!({"k": {"from": "lev"}, "s": {"from": "salt"}});
    let theta: Vec<f64> = (0..nlev).map(|k| 290.0 + 0.5 * f64::from(k)).collect();
    let exner: Vec<f64> = (0..nlev).map(|k| 1.0 - 0.01 * f64::from(k)).collect();
    let d = json!({
        "esm": "2.0.0",
        "metadata": {"name": "cell_program_mesa", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": nlev},
            "bin": {"kind": "interval", "size": nbin},
            "el": {"kind": "interval", "size": nel},
            "salt": {"kind": "interval", "size": nsalt}
        },
        "models": {"M": {
            "variables": {
                "aw": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.7},
                "e": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"], "default": 0.5},
                "gp": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "el"]},
                "gr": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "el"]},
                "act": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "el"]},
                "tt": {"type": "unknown", "units": "1", "shape": ["lev"]},
                "temp": {"type": "unknown", "units": "1", "shape": ["lev"]},
                "keq": {"type": "unknown", "units": "1", "shape": ["lev", "salt"]},
                "sat": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"]},
                "theta": {"type": "parameter", "units": "1", "shape": ["lev"], "default": theta},
                "exner": {"type": "parameter", "units": "1", "shape": ["lev"], "default": exner}
            },
            "equations": [
                {"lhs": "gp", "rhs": faq(&["k", "b", "l"], kbl.clone(),
                    json!({"op": "*", "args": [ix("aw", &["k", "b"]), "l"]}))},
                {"lhs": "gr", "rhs": faq(&["k", "b", "l"], kbl.clone(),
                    json!({"op": "+", "args": [ix("aw", &["k", "b"]), "l"]}))},
                {"lhs": "act", "rhs": faq(&["k", "b", "l"], kbl,
                    json!({"op": "ifelse", "args": [{"op": ">", "args": [ix("aw", &["k", "b"]), 0.5]},
                        ix("gp", &["k", "b", "l"]), ix("gr", &["k", "b", "l"])]}))},
                {"lhs": "tt", "rhs": {"op": "*", "args": ["theta", "exner"]}},
                {"lhs": "temp", "rhs": {"op": "max", "args": ["tt", 190.0]}},
                {"lhs": "keq", "rhs": faq(&["k", "s"], ks,
                    json!({"op": "*", "args": [ix("temp", &["k"]), "s"]}))},
                {"lhs": "sat", "rhs": faq(&["k", "b", "s"], kbs.clone(), json!({"op": "/", "args": [
                    {"op": "ifelse", "args": [{"op": "==", "args": ["s", 8]}, 0, ix("act", &["k", "b", "s"])]},
                    ix("keq", &["k", "s"])]}))},
                deq("e", &["k", "b", "s"], kbs, json!({"op": "-", "args": [
                    ix("sat", &["k", "b", "s"]), ix("e", &["k", "b", "s"])]})),
                deq("aw", &["k", "b"], kb, json!({"op": "*", "args": [-1.0, ix("aw", &["k", "b"])]}))
            ]
        }}
    });
    for arrays in [false, true] {
        let prog = program_with(&d, arrays);
        let mut u = varied(prog.layout().u_len);
        let aw = prog.layout().block("M.aw").expect("aw").clone();
        for (k, slot) in (aw.base..aw.base + aw.len()).enumerate() {
            u[slot] = if k % 3 == 0 { 0.9 } else { 0.2 };
        }
        let aux = vec![0.0; prog.layout().aux_len];
        let p = prog
            .parameter_vector(&Default::default())
            .expect("defaults");
        let fs = prog.default_forcing();
        let mut whole = vec![f64::NAN; u.len()];
        prog.eval_into(
            &u,
            &aux,
            &p,
            0.0,
            &fs,
            &mut whole,
            &mut prog.new_workspace(),
        )
        .expect("whole");
        let cp = prog.cell_program(&sets(), 16).expect("cell program");
        let mut all = Vec::new();
        for b in 1..=nbin {
            for k in 1..=nlev {
                all.extend([k, b]);
            }
        }
        let e = prog.layout().block("M.e").expect("e").clone();
        for cells in [all.clone(), vec![10, 3, 54, 1]] {
            let mut du = vec![f64::NAN; u.len()];
            cp.eval_cells_into(
                &u,
                &aux,
                &p,
                0.0,
                &fs,
                &cells,
                &mut du,
                &mut cp.new_workspace(),
            )
            .expect("cells");
            let bad = (e.base..e.base + e.len())
                .filter(|&s| !du[s].is_nan() && du[s].to_bits() != whole[s].to_bits())
                .count();
            assert_eq!(bad, 0, "arrays {arrays}: {bad} elements of e differ");
        }
    }
}

/// Several observeds over the cells times a state-free row along another
/// set, fused into one group: `pz[k, b]` (one value a cell, broadcast along
/// the salts) times `tabk[k, s]`, beside the same product of a state.
#[test]
fn fused_products_of_cell_observeds_and_rows() {
    let (nlev, nbin, nsalt) = (59i32, 8i32, 15i32);
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let kbs = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "s": {"from": "salt"}});
    let ks = json!({"k": {"from": "lev"}, "s": {"from": "salt"}});
    let mut vars = serde_json::Map::new();
    vars.insert(
        "aw".into(),
        json!({"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.7}),
    );
    vars.insert(
        "e".into(),
        json!({"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"], "default": 0.5}),
    );
    vars.insert(
        "pz".into(),
        json!({"type": "unknown", "units": "1", "shape": ["lev", "bin"]}),
    );
    vars.insert(
        "qz".into(),
        json!({"type": "unknown", "units": "1", "shape": ["lev", "bin"]}),
    );
    vars.insert(
        "tabk".into(),
        json!({"type": "unknown", "units": "1", "shape": ["lev", "salt"]}),
    );
    let mut eqs = vec![
        json!({"lhs": "pz", "rhs": faq(&["k", "b"], kb.clone(), json!({"op": "ifelse", "args": [
            {"op": ">", "args": [ix("aw", &["k", "b"]), 0.5]}, 1.0, 0.0]}))}),
        json!({"lhs": "qz", "rhs": faq(&["k", "b"], kb.clone(), json!({"op": "*", "args": [
            ix("aw", &["k", "b"]), ix("pz", &["k", "b"])]}))}),
        json!({"lhs": "tabk", "rhs": faq(&["k", "s"], ks, json!({"op": "*", "args": [300.0, "s"]}))}),
    ];
    let mut rate = vec![json!({"op": "*", "args": [-1.0, ix("e", &["k", "b", "s"])]})];
    for (n, src) in [("p1", "pz"), ("p2", "qz"), ("p3", "aw")] {
        vars.insert(
            n.into(),
            json!({"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"]}),
        );
        eqs.push(
            json!({"lhs": n, "rhs": faq(&["k", "b", "s"], kbs.clone(), json!({"op": "*", "args": [
            ix(src, &["k", "b"]), ix("tabk", &["k", "s"])]}))}),
        );
        rate.push(ix(n, &["k", "b", "s"]));
    }
    eqs.push(deq(
        "e",
        &["k", "b", "s"],
        kbs,
        json!({"op": "+", "args": rate}),
    ));
    eqs.push(deq(
        "aw",
        &["k", "b"],
        kb,
        json!({"op": "*", "args": [-1.0, ix("aw", &["k", "b"])]}),
    ));
    let d = json!({
        "esm": "2.0.0",
        "metadata": {"name": "cell_program_fused", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": nlev},
            "bin": {"kind": "interval", "size": nbin},
            "salt": {"kind": "interval", "size": nsalt}
        },
        "models": {"M": {"variables": vars, "equations": eqs}}
    });
    let prog = program(&d);
    let mut u = varied(prog.layout().u_len);
    let aw = prog.layout().block("M.aw").expect("aw").clone();
    for (k, slot) in (aw.base..aw.base + aw.len()).enumerate() {
        u[slot] = if k % 3 == 0 { 0.9 } else { 0.2 };
    }
    let aux = vec![0.0; prog.layout().aux_len];
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut whole = vec![f64::NAN; u.len()];
    prog.eval_into(
        &u,
        &aux,
        &p,
        0.0,
        &fs,
        &mut whole,
        &mut prog.new_workspace(),
    )
    .expect("whole");
    let cp = prog.cell_program(&sets(), 16).expect("cell program");
    let mut all = Vec::new();
    for b in 1..=nbin {
        for k in 1..=nlev {
            all.extend([k, b]);
        }
    }
    let e = prog.layout().block("M.e").expect("e").clone();
    let mut du = vec![f64::NAN; u.len()];
    cp.eval_cells_into(
        &u,
        &aux,
        &p,
        0.0,
        &fs,
        &all,
        &mut du,
        &mut cp.new_workspace(),
    )
    .expect("cells");
    let bad = (e.base..e.base + e.len())
        .filter(|&s| du[s].to_bits() != whole[s].to_bits())
        .count();
    assert_eq!(bad, 0, "{bad} of {} elements of e differ", e.len());
}

/// A lane's own level used both as a value and as the subscript of a
/// state-free row in one fused group (`(act + k) * tabk[k, s]`): the row's
/// gather reads its subscripts at each lane, not past the lane's level
/// broadcast along the salts.
#[test]
fn a_lane_level_both_value_and_row_subscript() {
    let (nlev, nbin, nsalt) = (59i32, 8i32, 15i32);
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let kbs = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "s": {"from": "salt"}});
    let ks = json!({"k": {"from": "lev"}, "s": {"from": "salt"}});
    let d = json!({
        "esm": "2.0.0",
        "metadata": {"name": "cell_program_level", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": nlev},
            "bin": {"kind": "interval", "size": nbin},
            "salt": {"kind": "interval", "size": nsalt}
        },
        "models": {"M": {
            "variables": {
                "aw": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.7},
                "e": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"], "default": 0.5},
                "pz": {"type": "unknown", "units": "1", "shape": ["lev", "bin"]},
                "tabk": {"type": "unknown", "units": "1", "shape": ["lev", "salt"]},
                "q1": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"]},
                "q2": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "salt"]}
            },
            "equations": [
                {"lhs": "pz", "rhs": faq(&["k", "b"], kb.clone(), json!({"op": "ifelse", "args": [
                    {"op": ">", "args": [ix("aw", &["k", "b"]), 0.5]}, 1.0, 0.0]}))},
                {"lhs": "tabk", "rhs": faq(&["k", "s"], ks, json!({"op": "+", "args": [
                    {"op": "*", "args": [300.0, "s"]}, {"op": "*", "args": [7.0, "k"]}]}))},
                {"lhs": "q1", "rhs": faq(&["k", "b", "s"], kbs.clone(), json!({"op": "*", "args": [
                    {"op": "+", "args": [ix("pz", &["k", "b"]), "k"]}, ix("tabk", &["k", "s"])]}))},
                {"lhs": "q2", "rhs": faq(&["k", "b", "s"], kbs.clone(), json!({"op": "*", "args": [
                    ix("e", &["k", "b", "s"]), "k", ix("tabk", &["k", "s"])]}))},
                deq("e", &["k", "b", "s"], kbs, json!({"op": "+", "args": [
                    ix("q1", &["k", "b", "s"]), ix("q2", &["k", "b", "s"]),
                    {"op": "*", "args": [-1.0, ix("e", &["k", "b", "s"])]}]})),
                deq("aw", &["k", "b"], kb, json!({"op": "*", "args": [-1.0, ix("aw", &["k", "b"])]}))
            ]
        }}
    });
    let prog = program(&d);
    let mut u = varied(prog.layout().u_len);
    let aw = prog.layout().block("M.aw").expect("aw").clone();
    for (k, slot) in (aw.base..aw.base + aw.len()).enumerate() {
        u[slot] = if k % 3 == 0 { 0.9 } else { 0.2 };
    }
    let aux = vec![0.0; prog.layout().aux_len];
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut whole = vec![f64::NAN; u.len()];
    prog.eval_into(
        &u,
        &aux,
        &p,
        0.0,
        &fs,
        &mut whole,
        &mut prog.new_workspace(),
    )
    .expect("whole");
    let e = prog.layout().block("M.e").expect("e").clone();
    for capacity in [16, 4] {
        let cp = prog.cell_program(&sets(), capacity).expect("cell program");
        let mut all = Vec::new();
        for b in 1..=nbin {
            for k in 1..=nlev {
                all.extend([k, b]);
            }
        }
        let mut du = vec![f64::NAN; u.len()];
        cp.eval_cells_into(
            &u,
            &aux,
            &p,
            0.0,
            &fs,
            &all,
            &mut du,
            &mut cp.new_workspace(),
        )
        .expect("cells");
        let bad = (e.base..e.base + e.len())
            .filter(|&s| du[s].to_bits() != whole[s].to_bits())
            .count();
        assert_eq!(
            bad,
            0,
            "capacity {capacity}: {bad} of {} elements of e differ",
            e.len()
        );
    }
}

#[test]
fn indexed_makearray_can_have_fewer_axes_than_its_column_rule() {
    let kbi = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "i": {"from": "ion"}});
    for region_value in [ix("a", &["k"]), ix("x", &["k", "b", "i"])] {
        let read = json!({"op": "index", "args": [
            {"op": "makearray", "args": [], "regions": [[[1, 2]], [[2, 2]], [[4, 4]], [[101, 100]]],
             "values": [region_value, ix("upper", &["k"]), -1.0, "a"]},
            "i"
        ]});
        let doc = json!({
            "esm": "2.6.0",
            "metadata": {"name": "cell_program_makearray"},
            "index_sets": {
                "lev": {"kind": "interval", "size": NLEV},
                "bin": {"kind": "interval", "size": NBIN},
                "ion": {"kind": "interval", "size": 4}
            },
            "models": {"M": {
                "variables": {
                    "a": {"type": "parameter", "shape": ["lev"], "default": [6.0, 7.0, 8.0, 9.0, 10.0]},
                    "upper": {"type": "parameter", "shape": ["lev"], "default": [1.0, 2.0, 3.0, 4.0, 5.0]},
                    "m": {"type": "unknown", "shape": ["lev", "bin", "ion"]},
                    "x": {"type": "unknown", "shape": ["lev", "bin", "ion"], "default": 1.0}
                },
                "equations": [
                    {"lhs": "m", "rhs": faq(&["k", "b", "i"], kbi.clone(), read)},
                    deq("x", &["k", "b", "i"], kbi.clone(), ix("m", &["k", "b", "i"]))
                ]
            }}
        });
        check_level_cells(&doc);
    }
}

#[test]
fn an_unshaped_observed_with_an_anonymous_inner_axis_reads_its_own_level() {
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let kbi = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "i": {"from": "ion"}});
    let kbe = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "e": {"from": "species"}});
    let mut doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_unshaped"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN},
            "ion": {"kind": "interval", "size": 2},
            "species": {"kind": "interval", "size": 4}
        },
        "models": {"M": {
            "variables": {
                "z": {"type": "unknown", "shape": ["lev", "bin"], "default": 1.0},
                "aer": {"type": "unknown", "shape": ["lev", "bin", "ion"]},
                "camsa": {"type": "unknown"},
                "elec": {"type": "unknown"},
                "x": {"type": "unknown", "shape": ["lev", "bin", "species"], "default": 1.0}
            },
            "equations": [
                {"lhs": "aer", "rhs": faq(&["k", "b", "i"], kbi, json!({"op": "index", "args": [
                    {"op": "makearray", "args": [], "regions": [[[1, 1]], [[2, 2]]],
                     "values": [ix("z", &["k", "b"]), 0.0]}, "i"
                ]}))},
                {"lhs": "camsa", "rhs": faq(&["_r1", "_r2"], json!({"_r1": [1, NLEV], "_r2": [1, NBIN]}),
                    json!({"op": "index", "args": ["aer", "_r1", "_r2", 1]}))},
                {"lhs": "elec", "rhs": faq(&["k", "b", "e"], json!({"k": [1, NLEV], "b": [1, NBIN], "e": [1, 4]}),
                    json!({"op": "ifelse", "args": [
                        {"op": "==", "args": ["e", 1]}, ix("camsa", &["k", "b"]), 0.0
                    ]}))},
                deq("x", &["k", "b", "e"], kbe, ix("elec", &["k", "b", "e"])),
                deq("z", &["k", "b"], kb, json!(0.0))
            ]
        }}
    });
    check_level_cells(&doc);

    // With no state dependence these intermediates need no lane form.
    let model = &mut doc["models"]["M"];
    model["variables"]["aer"] =
        json!({"type": "parameter", "shape": ["lev", "bin", "ion"], "default": 1.0});
    model["equations"].as_array_mut().unwrap().remove(0);
    check_level_cells(&doc);
}

#[test]
fn mixed_time_columns_can_read_a_fixed_level_of_a_state_free_observed() {
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let kj = json!({"k": [1, NLEV], "j": [1, NBIN]});
    let fixed_level = json!({"op": "index", "args": ["a", 1, "b"]});
    let without_local = json!({
        "esm": "2.6.0",
        "metadata": {"name": "mixed_time_column"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN}
        },
        "models": {"M": {
            "variables": {
                "p": {"type": "parameter", "shape": ["lev"], "default": [1, 2, 3, 4, 5]},
                "a": {"type": "unknown"},
                "x": {"type": "unknown", "shape": ["lev", "bin"], "default": 1.0}
            },
            "equations": [
                {"lhs": "a", "rhs": faq(&["k", "j"], kj.clone(),
                    json!({"op": "+", "args": ["t", ix("p", &["k"]), "j"]}))},
                deq("x", &["k", "b"], kb.clone(), fixed_level.clone())
            ]
        }}
    });
    let mut with_local = without_local.clone();
    with_local["models"]["M"]["variables"]["local"] = json!({"type": "unknown"});
    let equations = with_local["models"]["M"]["equations"]
        .as_array_mut()
        .unwrap();
    equations[1] = deq(
        "x",
        &["k", "b"],
        kb,
        json!({"op": "+", "args": [fixed_level, ix("local", &["k", "b"])]}),
    );
    // This separate observed still needs its inferred level axis to read the
    // local state. Its bin axis is anonymous.
    equations.push(json!({"lhs": "local", "rhs": faq(&["k", "j"], kj,
        json!({"op": "+", "args": [{"op": "index", "args": ["x", "k", 1]}, "j"]}))}));

    for doc in [without_local, with_local] {
        let prog = program(&doc);
        let lanes = prog
            .lanes(
                LaneKind::Columns {
                    sets: vec!["lev".to_string()],
                },
                2,
            )
            .expect("column program");
        let u = varied(prog.layout().u_len);
        let p = prog
            .parameter_vector(&Default::default())
            .expect("defaults");
        let forcing = prog.default_forcing();
        let levels = [2, 5];
        let times = [0.25, 0.75];
        let whole_slot = |level, bin| (bin * NLEV + level - 1) as usize;
        let mut lane_u = Vec::new();
        for bin in 0..NBIN {
            lane_u.extend(levels.iter().map(|&level| u[whole_slot(level, bin)]));
        }
        let mut lane_du = vec![f64::NAN; lane_u.len()];
        lanes
            .eval_times_into(
                &lane_u,
                &[],
                &p,
                &times,
                &forcing,
                &levels,
                levels.len(),
                &mut lane_du,
                &mut lanes.new_workspace(),
            )
            .expect("columns at distinct times");

        let mut whole = vec![f64::NAN; u.len()];
        let mut ws = prog.new_workspace();
        for (lane, (&level, &time)) in levels.iter().zip(&times).enumerate() {
            prog.eval_into(&u, &[], &p, time, &forcing, &mut whole, &mut ws)
                .expect("whole-domain eval");
            for bin in 0..NBIN {
                assert_eq!(
                    lane_du[bin as usize * levels.len() + lane].to_bits(),
                    whole[whole_slot(level, bin)].to_bits()
                );
            }
        }
    }
}

/// A makearray region value that reads a shaped parameter at the cell, here
/// over (lev, bin), with the parameters folded in and as run-time inputs
/// (forcing loads): the lane program lowers it per cell and lands on the
/// whole-domain value.
#[test]
fn a_makearray_region_can_read_a_runtime_array_parameter() {
    let kbi = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "i": {"from": "ion"}});
    let read = json!({"op": "index", "args": [
        {"op": "makearray", "args": [], "regions": [[[1, 1]], [[2, 2]], [[3, 3]]],
         "values": [ix("x", &["k", "b", "i"]), ix("h", &["k", "b"]),
                    {"op": "*", "args": [ix("a", &["k"]), "c"]}]},
        "i"
    ]});
    let h: Vec<Vec<f64>> = (0..NLEV)
        .map(|k| {
            (0..NBIN)
                .map(|b| 0.5 + (k * NBIN + b) as f64 / 8.0)
                .collect()
        })
        .collect();
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_makearray_parameter"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN},
            "ion": {"kind": "interval", "size": 3}
        },
        "models": {"M": {
            "variables": {
                "a": {"type": "parameter", "shape": ["lev"], "default": [6.0, 7.0, 8.0, 9.0, 10.0]},
                "h": {"type": "parameter", "shape": ["lev", "bin"], "default": h},
                "c": {"type": "parameter", "default": 0.25},
                "m": {"type": "unknown", "shape": ["lev", "bin", "ion"]},
                "x": {"type": "unknown", "shape": ["lev", "bin", "ion"], "default": 1.0}
            },
            "equations": [
                {"lhs": "m", "rhs": faq(&["k", "b", "i"], kbi.clone(), read)},
                deq("x", &["k", "b", "i"], kbi, ix("m", &["k", "b", "i"]))
            ]
        }}
    });
    for arrays in [false, true] {
        check_level_cells_with(&doc, arrays);
    }
}

fn check_level_cells(doc: &Value) -> Vec<f64> {
    check_level_cells_with(doc, false)
}

/// [`check_level_cells`], with array parameters as runtime inputs when
/// `arrays`.
fn check_level_cells_with(doc: &Value, arrays: bool) -> Vec<f64> {
    let prog = program_with(doc, arrays);
    let u = varied(prog.layout().u_len);
    let c = evaluated_case(prog, u);
    let levels = [4, 1, 5, 1];
    for capacity in [1, 3] {
        let cp = c
            .prog
            .cell_program(&["lev".to_string()], capacity)
            .expect("cell program");
        let mut du = vec![f64::NAN; c.u.len()];
        cp.eval_cells_into(
            &c.u,
            &c.aux,
            &c.p,
            0.0,
            &c.prog.default_forcing(),
            &levels,
            &mut du,
            &mut cp.new_workspace(),
        )
        .expect("cells");
        for (slot, value) in du.iter().enumerate() {
            if levels.contains(&(slot as i32 % NLEV + 1)) {
                assert_eq!(value.to_bits(), c.whole[slot].to_bits(), "slot {slot}");
            } else {
                assert!(value.is_nan(), "slot {slot}");
            }
        }
    }
    c.whole
}

#[test]
fn a_select_reads_an_array_parameter_and_an_observed_of_the_state() {
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_select"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN}
        },
        "models": {"M": {
            "variables": {
                "code": {"type": "parameter", "shape": ["lev", "bin"], "default": [
                    [0.0, 2.0, 1.0], [2.0, 3.0, 2.0], [1.0, 1.0, 2.0], [2.0, 0.0, 3.0], [3.0, 2.0, 2.0]
                ]},
                "x": {"type": "unknown", "shape": ["lev", "bin"], "default": 1.0},
                "y": {"type": "unknown", "shape": ["lev", "bin"], "default": 1.0},
                "left": {"type": "unknown", "shape": ["lev", "bin"]},
                "kept": {"type": "unknown", "shape": ["lev", "bin"]}
            },
            "equations": [
                {"lhs": "left", "rhs": {"op": "max", "args": [0, {"op": "-", "args": ["x", "y"]}]}},
                {"lhs": "kept", "rhs": {"op": "ifelse", "args": [
                    {"op": "and", "args": [
                        {"op": ">", "args": ["code", 1.5]},
                        {"op": "<", "args": ["code", 2.5]}
                    ]}, 0, "left"
                ]}},
                deq("x", &["k", "b"], kb.clone(), ix("kept", &["k", "b"])),
                deq("y", &["k", "b"], kb, json!(0.0))
            ]
        }}
    });
    check_level_cells_with(&doc, false);
    check_level_cells_with(&doc, true);
}

#[test]
fn a_makearray_overwrites_part_of_a_region_with_an_unshaped_observed() {
    const NEL: i64 = 4;
    let kbe = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "e": {"from": "el"}});
    let whole = json!({"k": [1, NLEV], "b": [1, NBIN], "e": [1, NEL]});
    let tail = json!({"k": [1, NLEV], "b": [1, NBIN], "e": [NEL - 1, NEL]});
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_overwrite"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN},
            "el": {"kind": "interval", "size": NEL}
        },
        "models": {"M": {
            "variables": {
                "z": {"type": "unknown", "shape": ["lev", "bin", "el"], "default": 1.0},
                "rate": {"type": "unknown"},
                "picked": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "rate", "rhs": faq(&["k", "b", "e"], whole, json!({"op": "ifelse", "args": [
                    {"op": "==", "args": ["e", 2]}, 0, {"op": "*", "args": [2.0, ix("z", &["k", "b", "e"])]}
                ]}))},
                {"lhs": "picked", "rhs": faq(&["m1", "m2", "m3"], json!({"m1": [1, NLEV], "m2": [1, NBIN], "m3": [1, NEL]}), json!({"op": "index", "args": [
                    {"op": "makearray", "args": [],
                     "regions": [[[1, NLEV], [1, NBIN], [1, NEL]], [[1, NLEV], [1, NBIN], [NEL - 1, NEL]]],
                     "values": [0, faq(&["k", "b", "e"], tail, ix("rate", &["k", "b", "e"]))]},
                    "m1", "m2", "m3"
                ]}))},
                deq("z", &["k", "b", "e"], kbe, ix("picked", &["k", "b", "e"]))
            ]
        }}
    });
    check_level_cells(&doc);
}

/// g[k, s] = x[k, s] for s ≤ 2, else g[k, s − 2]/2 + `step`: a recurrence
/// along `seq` on a (lev, seq) grid, D(x) = −g.
fn recurrence_doc(step: Value) -> Value {
    const NSEQ: i64 = 7;
    let ks = json!({"k": {"from": "lev"}, "s": {"from": "seq"}});
    let body = json!({"op": "ifelse", "args": [
        {"op": "<=", "args": ["s", 2]},
        ix("x", &["k", "s"]),
        {"op": "+", "args": [
            {"op": "*", "args": [0.5, {"op": "index", "args": ["g", "k", {"op": "-", "args": ["s", 2]}]}]},
            step
        ]}
    ]});
    json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_recurrence"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "seq": {"kind": "interval", "size": NSEQ}
        },
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "shape": ["lev", "seq"], "default": 1.0},
                "g": {"type": "unknown", "shape": ["lev", "seq"]}
            },
            "equations": [
                {"lhs": "g", "rhs": faq(&["k", "s"], ks.clone(), body)},
                deq("x", &["k", "s"], ks, json!({"op": "-", "args": [ix("g", &["k", "s"])]}))
            ]
        }}
    })
}

#[test]
fn a_recurrence_along_another_axis_runs_in_each_lane() {
    // Each level folds along `seq` on its own.
    check_level_cells(&recurrence_doc(ix("x", &["k", "s"])));
}

/// A recurrence folding along the lane set itself reads other lanes' cells of
/// that set, so it has no lane form.
#[test]
fn a_recurrence_along_the_lane_set_is_refused() {
    let prog = program(&recurrence_doc(ix("x", &["k", "s"])));
    let err = prog
        .cell_program(&["seq".to_string()], 4)
        .expect_err("a recurrence along the lane set is refused")
        .to_string();
    assert!(
        err.contains("recurrence along the lane set"),
        "unexpected error: {err}"
    );
}

/// A recurrence along another axis whose body reads the level below reads a
/// neighbouring lane, so it is refused like any other read of another cell.
#[test]
fn a_recurrence_reading_a_neighbouring_lane_is_refused() {
    let below = json!({"op": "index", "args": ["x",
        {"op": "max", "args": [{"op": "-", "args": ["k", 1]}, 1]}, "s"]});
    let prog = program(&recurrence_doc(below));
    let err = prog
        .cell_program(&["lev".to_string()], 4)
        .expect_err("a recurrence reading a neighbouring lane is refused")
        .to_string();
    assert!(err.contains("lane"), "unexpected error: {err}");
}

/// A state-free observed may read other cells of a lane set, another
/// state-free observed's included (a vertical flux divergence of parameters on
/// the level interfaces, as EqWeFiC's `alpha_p`): its whole-domain value is
/// read at each lane's cell. Julia's
/// cell_program_test.jl runs the same document.
#[test]
fn a_state_free_observed_reads_other_levels() {
    let k = json!({"k": {"from": "lev"}});
    let up = |v: &str| json!({"op": "index", "args": [v, {"op": "+", "args": ["k", 1]}]});
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_levels"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "lev_nodes": {"kind": "interval", "size": NLEV + 1}
        },
        "models": {"M": {
            "variables": {
                "ze": {"type": "parameter", "shape": ["lev_nodes"], "default": [0.0, 1.0, 2.5, 4.0, 6.5, 9.0]},
                "F": {"type": "parameter", "shape": ["lev_nodes"], "default": [3.0, 2.0, 2.5, 1.0, 0.5, 0.25]},
                "dz": {"type": "unknown", "shape": ["lev"]},
                "flux": {"type": "unknown", "shape": ["lev"]},
                "x": {"type": "unknown", "shape": ["lev"], "default": 1.0}
            },
            "equations": [
                {"lhs": "dz", "rhs": faq(&["k"], k.clone(), json!({"op": "-", "args": [up("ze"), ix("ze", &["k"])]}))},
                {"lhs": "flux", "rhs": faq(&["k"], k.clone(), json!({"op": "/", "args": [
                    {"op": "-", "args": [up("F"), ix("F", &["k"])]},
                    // The thickness of the level below.
                    {"op": "index", "args": ["dz", {"op": "max", "args": [{"op": "-", "args": ["k", 1]}, 1]}]}
                ]}))},
                deq("x", &["k"], k, json!({"op": "*", "args": [ix("flux", &["k"]), ix("x", &["k"])]}))
            ]
        }}
    });
    check_level_cells(&doc);
}

/// An observed with no shape defined by an array `faq` over intervals (the
/// planner's Jacobian fields), one of whose axes the body reads along no index
/// set (the Jacobian's column, `e`): it is computed per lane, that axis left
/// anonymous. Julia's cell_program_test.jl runs the same document.
#[test]
fn an_unshaped_observed_with_an_anonymous_column_axis() {
    let mut doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_levels"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN}
        },
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "shape": ["lev", "bin"], "default": 1.0},
                "w": {"type": "parameter", "shape": ["lev", "bin"], "default": 2.0},
                "jac": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "jac", "rhs": faq(&["r1", "r2", "e"], json!({"r1": [1, NLEV], "r2": [1, NBIN], "e": [1, 4]}),
                    json!({"op": "*", "args": ["e", ix("w", &["r1", "r2"]), ix("x", &["r1", "r2"])]}))},
                deq("x", &["k", "b"], json!({"k": {"from": "lev"}, "b": {"from": "bin"}}),
                    json!({"op": "-", "args": [{"op": "index", "args": ["jac", "k", "b", 3]}]}))
            ]
        }}
    });
    check_level_cells(&doc);

    // The same, the state read through a template reference's bindings (as
    // the planner writes `zsr_water.d_a` with `a = Kelvin.aw[k, b]`), and read
    // by an observed whose name sorts before it.
    let model = &mut doc["models"]["M"];
    model["operators"] = json!({"scaled": {"params": ["a", "c"],
        "body": {"op": "*", "args": ["a", "c"]}}});
    model["equations"][0]["rhs"]["expr"]["args"][2] = json!({"op": "apply_operator", "args": [],
        "name": "scaled", "bindings": {"a": ix("x", &["r1", "r2"]), "c": 1.5}});
    model["variables"]["ajac"] = json!({"type": "unknown"});
    model["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"lhs": "ajac", "rhs": faq(
        &["q1", "q2", "q3"], json!({"q1": [1, NLEV], "q2": [1, NBIN], "q3": [1, 4]}),
        json!({"op": "*", "args": [2.0, {"op": "index", "args": ["jac", "q1", "q2", "q3"]}]}))}));
    model["equations"][1]["rhs"]["expr"]["args"][0] =
        json!({"op": "index", "args": ["ajac", "k", "b", 3]});
    check_level_cells(&doc);
}

/// An array `faq` read at an integer literal along an axis that is no lane
/// set is its body at that element. Julia's cell_program_test.jl runs the
/// same document.
#[test]
fn an_array_faq_read_at_a_fixed_element() {
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let inner = faq(
        &["o1", "o2"],
        json!({"o1": {"from": "lev"}, "o2": {"from": "bin"}}),
        json!({"op": "*", "args": [2.0, ix("x", &["o1", "o2"])]}),
    );
    let mut doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_levels"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN}
        },
        "models": {"M": {
            "variables": {"x": {"type": "unknown", "shape": ["lev", "bin"], "default": 1.0}},
            "equations": [
                deq("x", &["k", "b"], kb, json!({"op": "-", "args": [{"op": "index", "args": [inner, "k", 2]}]}))
            ]
        }}
    });
    check_level_cells(&doc);

    // The outer FAQ's second output index is already bound to 2 when the
    // inner FAQ uses it as a subscript.
    let rate = &mut doc["models"]["M"]["equations"][0]["rhs"]["expr"]["args"][0];
    rate["args"][0] = faq(
        &["lev_idx", "bin_idx"],
        json!({"lev_idx": {"from": "lev"}, "bin_idx": {"from": "bin"}}),
        json!({"op": "+", "args": [1, {"op": "index", "args": [rate["args"][0], "lev_idx", "bin_idx"]}]}),
    );
    check_level_cells(&doc);
}

/// A template reads an array passed whole at the lane's row, inside a
/// reduction whose `args` name its operand (as EqWeFiC's
/// `bracket_index_in_row` reads a cell's section volumes). Julia's
/// cell_program_test.jl runs the same document.
#[test]
fn a_template_reads_a_whole_array_at_the_lanes_row() {
    let count = json!({"op": "faq", "args": ["axis"], "output_idx": [],
    "ranges": {"j": [1, "n"]}, "reduce": "+",
    "expr": {"op": "ifelse", "args": [
        {"op": "<=", "args": [ix("axis", &["row", "j"]), "y"]}, 1, 0
    ]}});
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "cell_program_levels"},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN}
        },
        "models": {"M": {
            "operators": {"count": {"params": ["axis", "row", "y", "n"], "body": count}},
            "variables": {
                "x": {"type": "unknown", "shape": ["lev", "bin"], "default": 1.0},
                "w": {"type": "parameter", "shape": ["lev", "bin"], "default": 1.0},
                "v": {"type": "unknown", "shape": ["lev", "bin"]},
                "kk": {"type": "unknown", "shape": ["lev", "bin"]}
            },
            "equations": [
                {"lhs": "v", "rhs": faq(&["k", "b"], kb.clone(),
                    json!({"op": "*", "args": [ix("w", &["k", "b"]), ix("x", &["k", "b"])]}))},
                {"lhs": "kk", "rhs": faq(&["l", "i"], json!({"l": {"from": "lev"}, "i": {"from": "bin"}}),
                    json!({"op": "apply_operator", "args": [], "name": "count",
                        "bindings": {"axis": "v", "row": "l", "y": ix("x", &["l", "i"]), "n": NBIN}}))},
                deq("x", &["k", "b"], kb, json!({"op": "-", "args": [ix("kk", &["k", "b"])]}))
            ]
        }}
    });
    // x increases with bin on each row, so the counts are 1, 2, and 3.
    let expected: Vec<_> = [-1.0, -2.0, -3.0]
        .into_iter()
        .flat_map(|rate| [rate; NLEV as usize])
        .collect();
    assert_eq!(check_level_cells(&doc), expected);
}

/// An operator whose body reads an array parameter at a cell index it is
/// passed (`at(dz, k) = dz[k]`) reads it at the cell, as a direct read does,
/// with `dz` from the document and from the forcing buffer, at capacities
/// below and above the number of levels. The Julia binding's
/// cell_program_test.jl runs the same document.
#[test]
fn an_array_parameter_read_through_an_operator_is_read_at_the_cell() {
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let st = json!({"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 0.0});
    let at = json!({"op": "apply_operator", "args": [], "name": "at",
        "bindings": {"dz": "dz", "k": "k"}});
    let dz: Vec<f64> = (1..=NLEV).map(|k| 10.0 * f64::from(k)).collect();
    let d = json!({
        "esm": "2.0.0",
        "metadata": {"name": "operator_parameter_read", "authors": ["test"]},
        "index_sets": {"lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN}},
        "models": {"M": {
            "operators": {"at": {"params": ["dz", "k"], "body": ix("dz", &["k"])}},
            "variables": {"x": st, "y": st,
                "dz": {"type": "parameter", "units": "1", "shape": ["lev"], "default": dz}},
            "equations": [
                deq("x", &["k", "b"], kb.clone(), at),
                deq("y", &["k", "b"], kb.clone(), ix("dz", &["k"]))
            ]
        }}
    });
    let mut all = Vec::new();
    for b in 1..=NBIN {
        for k in 1..=NLEV {
            all.push((k, b));
        }
    }
    for arrays in [false, true] {
        let prog = program_with(&d, arrays);
        let n = prog.layout().u_len;
        let c = evaluated_case(prog, vec![0.0; n]);
        for capacity in [2, 4, 16] {
            let cp = c
                .prog
                .cell_program(&sets(), capacity)
                .expect("cell program");
            for cells in [vec![(3, 2)], vec![(5, 3), (1, 1)], all.clone()] {
                let du = eval_at(&c, &cp, &cells);
                for &cell in &cells {
                    for s in slots_on(&c.prog, cell) {
                        assert_eq!(
                            du[s].to_bits(),
                            c.whole[s].to_bits(),
                            "arrays {arrays} capacity {capacity} cell {cell:?} slot {s}"
                        );
                    }
                }
            }
        }
    }
}

/// `D(e)` as a read at one element of an elementwise operation:
/// `index(elec − 0.5 e e, k, b, s) − e poor`, or, `by_hand`, the same with
/// each operand read at the element.
fn e_rate_of_operation(by_hand: bool) -> Value {
    let kbs = ["k", "b", "s"];
    let operation = if by_hand {
        json!({"op": "-", "args": [ix("elec", &kbs),
            {"op": "*", "args": [0.5, ix("e", &kbs), ix("e", &kbs)]}]})
    } else {
        let mut args = vec![json!({"op": "-", "args": ["elec",
            {"op": "*", "args": [0.5, "e", "e"]}]})];
        args.extend(kbs.iter().map(|s| json!(s)));
        json!({"op": "index", "args": args})
    };
    json!({"op": "-", "args": [operation,
        {"op": "*", "args": [ix("e", &kbs), ix("poor", &["k", "b"])]}]})
}

/// A read at one element of an elementwise operation over arrays is the
/// operation of its operands at that element (esm-spec §4.3.4): the cell
/// program reads each array operand at the cell, the observed `elec` a
/// lane computes and the state `e` alike, and the scalar `0.5` as it is.
/// Every listed cell is the whole-domain value bit for bit, and the cell
/// program computes what the same rule written operand by operand does.
#[test]
fn an_elementwise_operation_read_at_the_cell() {
    let c = evaluated_case(
        program(&doc(e_rate_of_operation(false))),
        varied(program(&doc(e_rate())).layout().u_len),
    );
    let by_hand = program(&doc(e_rate_of_operation(true)));
    let whole_census = |p: &RhsProgram| p.tape_census().expect("a native census").operations;
    assert_eq!(whole_census(&c.prog), whole_census(&by_hand));
    for capacity in [1, 4] {
        let cp = c
            .prog
            .cell_program(&sets(), capacity)
            .expect("cell program");
        let cells = [(3, 2), (1, 1), (5, 3), (2, 3), (4, 1)];
        let du = eval_at(&c, &cp, &cells);
        for &cell in &cells {
            for s in slots_on(&c.prog, cell) {
                assert_eq!(
                    du[s].to_bits(),
                    c.whole[s].to_bits(),
                    "capacity {capacity}, cell {cell:?}, slot {s}"
                );
            }
        }
        let hand = by_hand
            .cell_program(&sets(), capacity)
            .expect("cell program of the rule operand by operand");
        assert_eq!(
            cp.tape_census().operations,
            hand.tape_census().operations,
            "capacity {capacity}"
        );
    }
}

/// A read one salt back, `index(elec + 0.5 e e + 1, k, b, s − 1)`: at
/// `s = 1` it is outside the operation's axes, where its value is the zero
/// ghost (esm-spec §4.3.3), while the operation of its operands read there
/// would be `0 + 0.5 · 0 · 0 + 1 = 1`. The cell program does not take such
/// a read apart: it is refused, naming the rule, while the whole-domain
/// program builds.
#[test]
fn an_elementwise_operation_read_off_its_axes_is_not_taken_apart() {
    let shifted = json!({"op": "index", "args": [
        {"op": "+", "args": ["elec", {"op": "*", "args": [0.5, "e", "e"]}, 1.0]},
        "k", "b", {"op": "-", "args": ["s", 1]}]});
    let prog = program(&doc(shifted));
    let err = prog
        .cell_program(&sets(), 1)
        .expect_err("refused")
        .to_string();
    assert!(
        err.contains("subscripts an array expression a lane cannot restrict"),
        "{err}"
    );
}

fn column_elementwise_program(rhs: Value) -> RhsProgram {
    let ranges = json!({"i": {"from": "lon"}, "j": {"from": "lev"}});
    let mut equation = deq("a", &["i", "j"], ranges, rhs.clone());
    if rhs["output_idx"] == json!(["i", "j"]) {
        equation["rhs"] = rhs;
    }
    program(&json!({
        "esm": "2.6.0",
        "metadata": {"name": "column_elementwise"},
        "index_sets": {
            "lon": {"kind": "interval", "size": 2},
            "lev": {"kind": "interval", "size": 3}
        },
        "models": {"M": {
            "variables": {"a": {"type": "unknown", "shape": ["lon", "lev"], "default": 0.5}},
            "equations": [equation]
        }}
    }))
}

fn check_elementwise_columns(prog: RhsProgram) {
    let c = evaluated_case(prog, varied(6));
    let lanes = c
        .prog
        .lanes(
            LaneKind::Columns {
                sets: vec!["lon".into()],
            },
            2,
        )
        .expect("column program");
    // Visit both columns in reverse order, including all three levels.
    let slots = [1, 0, 3, 2, 5, 4];
    let u = slots.map(|i| c.u[i]);
    let mut du = [f64::NAN; 6];
    lanes
        .eval_into(
            &u,
            &c.aux,
            &c.p,
            0.0,
            &c.prog.default_forcing(),
            &[2, 1],
            2,
            &mut du,
            &mut lanes.new_workspace(),
        )
        .expect("column evaluation");
    assert_eq!(du.map(f64::to_bits), slots.map(|i| c.whole[i].to_bits()));
}

#[test]
fn column_elementwise_read_keeps_the_bottom_level_zero_ghost() {
    let prog = column_elementwise_program(json!({"op": "index", "args": [
        {"op": "+", "args": ["a", 1]}, "i", {"op": "-", "args": ["j", 1]}
    ]}));
    let c = evaluated_case(prog, varied(6));
    assert_eq!(&c.whole[..2], &[0.0, 0.0]);
    assert_eq!(c.whole[2], c.u[0] + 1.0);
    let err = c
        .prog
        .lanes(
            LaneKind::Columns {
                sets: vec!["lon".into()],
            },
            2,
        )
        .expect_err("shifted read cannot be projected");
    assert!(
        err.to_string()
            .contains("subscripts an array expression a lane cannot restrict"),
        "{err}"
    );
}

#[test]
fn column_elementwise_read_projects_nested_operations() {
    let mut base = json!("a");
    for _ in 0..16 {
        base = json!({"op": "sin", "args": [base]});
    }
    check_elementwise_columns(column_elementwise_program(
        json!({"op": "index", "args": [base, "i", "j"]}),
    ));
}

#[test]
fn column_elementwise_read_accepts_explicit_broadcast() {
    for base in [
        json!({"op": "+", "args": ["a", 1]}),
        json!({"op": "broadcast", "fn": "+", "args": ["a", 1]}),
    ] {
        check_elementwise_columns(column_elementwise_program(
            json!({"op": "index", "args": [base, "i", "j"]}),
        ));
    }
}

#[test]
fn column_elementwise_read_accepts_scalar_coefficients() {
    check_elementwise_columns(column_elementwise_program(json!({"op": "index", "args": [
        {"op": "*", "args": [
            "a",
            {"op": "index", "args": [{"op": "const", "args": [], "value": [2, 3, 5]}, "j"]},
            {"op": "const", "args": [], "value": 0.25, "units": "1/s"}
        ]},
        "i", "j"
    ]})));
}

#[test]
fn column_elementwise_read_uses_static_contraction_bounds() {
    let term = json!({"op": "index", "args": [
        {"op": "+", "args": ["a", 1]}, "i", "k"
    ]});
    for reduction in [
        faq(&[], json!({"k": {"from": "lev"}}), term.clone()),
        faq(
            &["i", "j"],
            json!({
                "i": {"from": "lon"}, "j": {"from": "lev"}, "k": {"from": "lev"}
            }),
            term,
        ),
    ] {
        check_elementwise_columns(column_elementwise_program(reduction));
    }
}

#[test]
fn column_elementwise_read_uses_a_fixed_faq_output_index() {
    let array = faq(
        &["p", "q"],
        json!({"p": {"from": "lon"}, "q": {"from": "lev"}}),
        json!({"op": "index", "args": [{"op": "+", "args": ["a", 1]}, "p", "q"]}),
    );
    check_elementwise_columns(column_elementwise_program(
        json!({"op": "index", "args": [array, "i", 2]}),
    ));
}
