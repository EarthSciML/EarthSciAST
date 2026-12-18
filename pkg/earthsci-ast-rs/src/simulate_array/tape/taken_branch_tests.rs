//! The `taken_branch` pass ([`super::taken_branch`]): a program whose
//! selects' branches run in guarded regions writes the per-cell oracle's `dy`
//! bit for bit through every executor and layout the A/B harness runs, with
//! the pass on and off; a region no element takes is skipped, also where its
//! values would be NaN or infinite; and the regions nest as the selects do.

use super::ir::{Cadence, Instr};
use super::test_support::{
    AbOptions, Scratches, ab_harness, apply, compile, d_lhs, faq, ix, no_params, op, superop_cfg,
};
use crate::passes::PassSwitches;
use serde_json::{Value, json};
use std::collections::HashSet;

/// Levels of the fixture.
pub(super) const NLEV: i64 = 7;

/// Per level, with `s = exp(0.5 y)` read by both operands of the outer
/// select:
///
/// - `D(x) = ifelse(x > 0, ifelse(y > 0, log(x) sqrt(y) + s^1.5, log(x) s +
///   x^2.5), s y^3 - exp(x))`: nested selects, a shared value, and `log(x)`,
///   NaN where `x <= 0`, only in the operand those levels throw away;
/// - `D(y) = ifelse(x > 100, x^2.2 + log(y), ifelse(y > -100, exp(-x)
///   cube(1 + y^2) + 1, 0))`: an operand no level takes and one every level
///   takes, the second calling an operator definition.
pub(super) fn branches_doc() -> Value {
    let k = json!({"k": [1, NLEV]});
    let at = |v: &str| ix(v, vec![json!("k")]);
    let num = |x: f64| json!(x);
    let s = op("exp", vec![op("*", vec![num(0.5), at("y")])]);
    let dx = op(
        "ifelse",
        vec![
            op(">", vec![at("x"), num(0.0)]),
            op(
                "ifelse",
                vec![
                    op(">", vec![at("y"), num(0.0)]),
                    op(
                        "+",
                        vec![
                            op(
                                "*",
                                vec![op("log", vec![at("x")]), op("sqrt", vec![at("y")])],
                            ),
                            op("^", vec![s.clone(), num(1.5)]),
                        ],
                    ),
                    op(
                        "+",
                        vec![
                            op("*", vec![op("log", vec![at("x")]), s.clone()]),
                            op("^", vec![at("x"), num(2.5)]),
                        ],
                    ),
                ],
            ),
            op(
                "-",
                vec![
                    op("*", vec![s, op("^", vec![at("y"), num(3.0)])]),
                    op("exp", vec![at("x")]),
                ],
            ),
        ],
    );
    let cube = apply(
        "cube",
        json!({"v": op("+", vec![num(1.0), op("^", vec![at("y"), num(2.0)])])}),
    );
    let dy = op(
        "ifelse",
        vec![
            op(">", vec![at("x"), num(100.0)]),
            op(
                "+",
                vec![op("^", vec![at("x"), num(2.2)]), op("log", vec![at("y")])],
            ),
            op(
                "ifelse",
                vec![
                    op(">", vec![at("y"), num(-100.0)]),
                    op(
                        "+",
                        vec![
                            op("*", vec![op("exp", vec![op("-", vec![at("x")])]), cube]),
                            num(1.0),
                        ],
                    ),
                    num(0.0),
                ],
            ),
        ],
    );
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "taken_branch"},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "shape": ["lev"], "default": 0.5},
                "y": {"type": "unknown", "shape": ["lev"], "default": 0.5}
            },
            "operators": {
                "cube": {"params": ["v"], "body": op("*", vec![json!("v"), op("^", vec![json!("v"), num(2.0)])])}
            },
            "equations": [
                {"lhs": d_lhs("x", &["k"], k.clone()), "rhs": faq(&["k"], k.clone(), dx)},
                {"lhs": d_lhs("y", &["k"], k.clone()), "rhs": faq(&["k"], k, dy)}
            ]
        }}
    })
}

fn harness(compiled: &super::super::ArrayCompiled, lo: f64, hi: f64) {
    let opts = AbOptions {
        params: &no_params(),
        seeds: 4,
        lo,
        hi,
        times: &[0.0, 1.5],
        scratches: Scratches::Warm,
        row_major_and_split: true,
    };
    ab_harness(compiled, &opts);
}

/// The guards of the derivative part, as (position, region length, which
/// operand), and every guarded region inside the part.
fn guards(prog: &super::ir::TapeProgram) -> Vec<(usize, usize, bool)> {
    let cont = prog.section_range(Cadence::Continuous);
    let end = cont.start + prog.n_rhs as usize;
    let mut out = Vec::new();
    for pc in cont.start..end {
        if let Instr::Guard { guard, n } = prog.instrs[pc] {
            assert!(pc + 1 + n as usize <= end, "a region stays in the part");
            out.push((pc, n as usize, prog.guards[guard as usize].when));
        }
    }
    out
}

#[test]
fn guarded_regions_nest_and_fuse_inside() {
    let compiled = compile(branches_doc());
    let (prog, report) = compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()));
    let prog = prog.unwrap();
    let g = guards(&prog);
    let fired = report
        .passes
        .iter()
        .find(|r| r.name == "taken_branch")
        .unwrap();
    assert!(fired.ran);
    assert_eq!(fired.fired as usize, prog.guards.len());
    assert!(!g.is_empty(), "the fixture's branches are guarded");
    assert!(g.iter().all(|&(_, n, _)| n > 0));
    // A region holds a nested one: the inner select's operands under
    // `x > 0`.
    assert!(
        g.iter()
            .any(|&(p, n, _)| g.iter().any(|&(q, m, _)| q > p && q + m <= p + n)),
        "{g:?}"
    );
    // Fusion works inside a region.
    assert!(
        g.iter().any(|&(p, n, _)| prog.instrs[p + 1..p + 1 + n]
            .iter()
            .any(|i| matches!(i, Instr::Fused { .. }))),
        "{g:?}"
    );
    // The operator call sits in a guarded region.
    let calls: Vec<usize> = (0..prog.instrs.len())
        .filter(|&p| matches!(prog.instrs[p], Instr::Call { .. }))
        .collect();
    assert!(
        calls
            .iter()
            .all(|&c| g.iter().any(|&(p, n, _)| c > p && c <= p + n)),
        "{calls:?} {g:?}"
    );
}

#[test]
fn the_pass_off_guards_nothing() {
    let mut compiled = compile(branches_doc());
    compiled.passes = PassSwitches::new().with("taken_branch", false).unwrap();
    let (prog, report) = compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()));
    let prog = prog.unwrap();
    assert!(prog.guards.is_empty());
    assert!(!prog.instrs.iter().any(|i| matches!(i, Instr::Guard { .. })));
    let r = report
        .passes
        .iter()
        .find(|r| r.name == "taken_branch")
        .unwrap();
    assert!(!r.ran);
    assert_eq!(r.fired, 0);
}

#[test]
fn the_xla_input_has_no_guard() {
    // The build without fusion is the XLA emitter's input: it runs only the
    // passes that exist for `xla`, so it holds no guard and no record of the
    // pass, whatever the switch.
    for passes in ["", "taken_branch=on"] {
        let mut compiled = compile(branches_doc());
        compiled.passes = passes.parse().unwrap();
        let (prog, report) = compiled.build_tape_opts(&HashSet::new(), None);
        let prog = prog.unwrap();
        assert!(prog.guards.is_empty());
        assert!(!prog.instrs.iter().any(|i| matches!(i, Instr::Guard { .. })));
        assert!(report.passes.iter().all(|r| r.name != "taken_branch"));
    }
}

#[test]
fn mixed_levels_keep_the_oracle_bits() {
    // Levels on both sides of `x > 0` and `y > 0`: log(x) is NaN in the
    // operand the levels with `x <= 0` throw away.
    harness(&compile(branches_doc()), -2.0, 2.0);
}

#[test]
fn skipped_regions_keep_the_oracle_bits() {
    // Every level takes `x > 0` (and `y > 0`), so the outer false operand
    // and the inner false operand are skipped; then every level takes
    // `x <= 0`, and the whole outer true operand is skipped.
    harness(&compile(branches_doc()), 0.25, 2.0);
    harness(&compile(branches_doc()), -2.0, -0.25);
}

#[test]
fn each_switch_combination_keeps_the_oracle_bits() {
    for passes in [
        "taken_branch=off",
        "fuse=off",
        "fuse=off,taken_branch=off",
        "reroll=off,narrow=off,prune=off",
        "prune=off,fuse=off",
        "call_batching=off",
    ] {
        let mut compiled = compile(branches_doc());
        compiled.passes = passes.parse().unwrap();
        harness(&compiled, -2.0, 2.0);
    }
}

#[cfg(feature = "xla")]
#[test]
fn the_xla_emission_is_the_same_with_the_pass_on_and_off() {
    let emit = |passes: &str| {
        let mut compiled = compile(branches_doc());
        compiled.passes = passes.parse().unwrap();
        super::xla_emit::emit_rhs(&compiled)
            .expect("the fixture emits")
            .hlo_text()
            .unwrap()
    };
    let on = emit("");
    assert_eq!(on, emit("taken_branch=off"));
    assert_eq!(on, emit("taken_branch=on"));
}
