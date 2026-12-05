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

use earthsci_ast::{CellProgram, Compiler, ProblemOptions, RhsProgram, esm_problem, rhs_program};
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
    let prob = esm_problem(
        d,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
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
    let aux = vec![0.0; prog.layout().aux_len];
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
