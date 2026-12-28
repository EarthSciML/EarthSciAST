//! Recurrence groups (esm-spec §4.3.1.2) whose members have unlike bodies:
//! every executor, and every pass that walks or moves a program, handles one
//! body per member ([`super::ir::SweepSpec::bodies`]).

use super::ir::{Instr, Operand, TapeProgram};
use super::kept_reach_tests::calls;
use super::taped;
use super::test_support::*;
use crate::passes::PassSwitches;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const NI: i64 = 4;
const NJ: i64 = 6;

fn at(v: &str, j: Value) -> Value {
    ix(v, vec![json!("i"), j])
}

fn before() -> Value {
    minus(json!("j"), json!(1))
}

/// Four members over `i`, `j`, folding along `j`, swept as `a, b, c, d`:
/// - `a` is `base` at the first cell and reads `b` and `c` one step back after it;
/// - `b` reads `a` at its own cell beside a parameter's exponential;
/// - `c` chooses by `a`'s value between a read of `d` one step back and the
///   difference of its two peers;
/// - `d` is `c` at its own cell, with no operation of its own.
///
/// The state's derivative reads `b` and `d` at the last step.
pub(super) fn unlike_members_doc(base: Value) -> Value {
    let first = || op("<=", vec![json!("j"), json!(1)]);
    let choose = |c: Value, a: Value, b: Value| op("ifelse", vec![c, a, b]);
    let times = |a: Value, b: Value| op("*", vec![a, b]);
    let (a, b) = (|| at("a", json!("j")), || at("b", json!("j")));
    let bodies = [
        (
            "a",
            choose(
                first(),
                base,
                plus(
                    times(json!(0.5), at("b", before())),
                    times(json!(0.1), at("c", before())),
                ),
            ),
        ),
        (
            "b",
            plus(
                times(json!(0.75), a()),
                times(op("exp", vec![json!("p")]), op("sin", vec![json!("j")])),
            ),
        ),
        (
            "c",
            choose(
                first(),
                json!(0.25),
                choose(
                    op(">", vec![a(), json!(0)]),
                    times(at("d", before()), json!(1.25)),
                    minus(b(), a()),
                ),
            ),
        ),
        ("d", at("c", json!("j"))),
    ];
    let mut vars = json!({
        "u": {"type": "unknown", "shape": ["i"]},
        "p": {"type": "parameter", "default": -0.5},
        "q": {"type": "parameter", "default": 0.75}
    });
    let mut eqs = Vec::new();
    for (name, body) in bodies {
        vars[name] = json!({"type": "unknown", "shape": ["i", "j"]});
        let rhs = faq(&["i", "j"], json!({"i": [1, NI], "j": [1, NJ]}), body);
        eqs.push(json!({"lhs": name, "rhs": rhs}));
    }
    let last = |v: &str| at(v, json!(NJ));
    let rhs = times(json!(-0.01), plus(last("b"), last("d")));
    eqs.push(d_eq_over("u", &["i"], json!({"i": [1, NI]}), rhs));
    doc(vars, eqs)
}

fn from_state() -> Value {
    unlike_members_doc(ix("u", vec![json!("i")]))
}

fn build(passes: &str) -> TapeProgram {
    let mut compiled = compile(from_state());
    compiled.passes = passes.parse::<PassSwitches>().expect("pass switches");
    taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0
}

/// The one sweep's position and its members' instructions.
fn bodies(prog: &TapeProgram) -> (usize, Vec<std::ops::Range<usize>>) {
    let pc = prog
        .instrs
        .iter()
        .position(|i| matches!(i, Instr::Sweep { .. }))
        .expect("a sweep");
    let sw = &prog.tables.sweeps[0];
    let at = |b: usize| {
        let r = sw.body(b).0;
        pc + 1 + r.start..pc + 1 + r.end
    };
    (pc, (0..sw.bodies.len()).map(at).collect())
}

/// Each member has its own body, one after another, and nothing chooses
/// between them: no instruction reads the member axis's coordinate.
#[test]
fn members_are_lowered_one_body_each() {
    let prog = build("");
    let (_, at) = bodies(&prog);
    let sw = &prog.tables.sweeps[0];
    assert_eq!(at.len(), 4);
    assert!(at.windows(2).all(|w| w[0].end == w[1].start));
    assert_eq!(sw.bodies[3].end, sw.body_len);
    assert_eq!(at[3].len(), 1, "a member that is another's value reads it");
    let member = *sw.coords.last().expect("the member axis");
    let tables = prog.slot_tables();
    for pc in at[0].start..at[3].end {
        // A causal read's own cell names every coordinate.
        if !matches!(prog.instrs[pc], Instr::ScalarRead { .. }) {
            prog.instrs[pc].for_each_read(&tables, |s| assert_ne!(s, member, "at {pc}"));
        }
    }
}

/// Storage: a member's result keeps its storage to the sweep's end, and a
/// value of one member never takes that of a value read in another. Every
/// executor, fused and not, agrees with the per-cell reference.
#[test]
fn storage_is_kept_across_bodies() {
    let prog = ab_check(from_state(), -2.0, 2.0);
    let (_, at) = bodies(&prog);
    let sw = &prog.tables.sweeps[0];
    let off = |s: u32| prog.tables.slots[s as usize].storage;
    let tables = prog.slot_tables();
    let mut outside = HashSet::new();
    let mut inside = HashSet::new();
    for pc in at[0].start..at[3].end {
        prog.instrs[pc].for_each_def(&tables, |s| {
            inside.insert(s);
        });
    }
    for pc in at[0].start..at[3].end {
        prog.instrs[pc].for_each_read(&tables, |s| {
            if !inside.contains(&s) {
                outside.insert(off(s));
            }
        });
    }
    assert!(inside.iter().all(|&s| !outside.contains(&off(s))));
    for (b, r) in sw.bodies.iter().zip(&at) {
        if let Operand::Slot(s) = b.result {
            for pc in r.end..at[3].end {
                prog.instrs[pc].for_each_def(&tables, |d| assert_ne!(off(d), off(s)));
            }
        }
    }
}

/// Fusion copies the bodies as they are, at the positions the sweep names.
#[test]
fn fusion_leaves_the_bodies_in_place() {
    let (on, off) = (build(""), build("fuse=off"));
    let kinds = |p: &TapeProgram| -> Vec<Vec<&'static str>> {
        let (_, at) = bodies(p);
        at.into_iter()
            .map(|r| p.instrs[r].iter().map(Instr::opcode).collect())
            .collect()
    };
    assert_eq!(kinds(&on), kinds(&off));
    assert!(kinds(&on).iter().flatten().all(|k| *k != "Fused"));
}

/// The program's count takes each body at its member's cells alone.
#[test]
fn the_count_takes_each_body_at_its_own_cells() {
    let prog = build("");
    let (_, at) = bodies(&prog);
    let reads = prog.instrs[at[0].start..at[3].end]
        .iter()
        .filter(|i| matches!(i, Instr::ScalarRead { .. }))
        .count();
    let census = super::tape_census(&prog);
    assert_eq!(
        census.instructions["ScalarRead"],
        reads as u64 * (NI * NJ) as u64
    );
}

/// A group in the kept sections runs again whole when a parameter one of its
/// members reads changes, and not when another does.
#[test]
fn a_kept_group_runs_again_when_a_member_is_reached() {
    let params = |p: f64, q: f64, r: f64| {
        HashMap::from([
            ("M.p".to_string(), p),
            ("M.q".to_string(), q),
            ("M.r".to_string(), r),
        ])
    };
    let mut doc = unlike_members_doc(json!("q"));
    doc["models"]["M"]["variables"]["r"] = json!({"type": "parameter", "default": 1.0});
    let rhs = doc["models"]["M"]["equations"][4]["rhs"]["expr"].take();
    doc["models"]["M"]["equations"][4]["rhs"]["expr"] = plus(
        rhs,
        op(
            "*",
            vec![op("exp", vec![json!("r")]), ix("u", vec![json!("i")])],
        ),
    );
    let maps = [
        params(-0.5, 0.75, 1.0),
        params(0.25, 0.75, 1.0),
        params(0.25, -1.5, 1.0),
        params(0.25, -1.5, 2.0),
    ];
    for fuse in [false, true] {
        let mut compiled = compile(doc.clone());
        let runs = calls(&mut compiled, &maps, fuse);
        let prog = compiled
            .build_tape_opts(&HashSet::new(), Some(superop_cfg()))
            .0
            .expect("the group tapes");
        let (pc, at) = bodies(&prog);
        assert!(
            at[3].end <= (prog.n_const + prog.n_segment) as usize,
            "the group is kept"
        );
        let whole = (at[3].end - pc) as u64;
        assert!(runs[1].1.1 >= whole, "fuse {fuse}: `p`: {runs:?}");
        assert!(runs[2].1.1 >= whole, "fuse {fuse}: `q`: {runs:?}");
        assert!(runs[3].1.1 < whole, "fuse {fuse}: `r`: {runs:?}");
    }
}
