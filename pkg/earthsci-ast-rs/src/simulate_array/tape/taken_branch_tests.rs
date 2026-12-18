//! The `taken_branch` pass ([`super::taken_branch`]): a program whose fused
//! groups skip the spans of a select's operand that no element of a chunk
//! takes writes the per-cell oracle's `dy` bit for bit through every
//! executor and layout the A/B harness runs, with the pass on and off, also
//! where a skipped operand would be NaN or infinite; the spans nest as the
//! selects do; and the build report records the pass.

use super::ir::{FusedSpec, MicroOp};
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

/// The fixture compiled with the pass switched on (it is off by default).
fn compile_on(doc: serde_json::Value) -> super::super::ArrayCompiled {
    let mut compiled = compile(doc);
    compiled.passes = "taken_branch=on".parse().unwrap();
    compiled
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

/// Every group's spans are well formed: in ascending order, inside the
/// group, each followed by its select, nested ones inside their outer span.
fn check_spans(fs: &FusedSpec) {
    let n = fs.micro.len() as u32;
    for (i, k) in fs.skips.iter().enumerate() {
        assert!(k.len > 0 && k.at + k.len < n, "{k:?} in {n} micro-ops");
        let MicroOp::Select { cond, .. } = &fs.micro[(k.at + k.len) as usize..]
            .iter()
            .find(|m| matches!(m, MicroOp::Select { cond, .. } if *cond == k.cond))
            .expect("a select reading the span's condition follows it")
        else {
            unreachable!()
        };
        assert_eq!(*cond, k.cond);
        if let Some(prev) = i.checked_sub(1).map(|j| fs.skips[j]) {
            assert!(prev.at <= k.at);
            // Disjoint, or the later inside the earlier.
            assert!(k.at >= prev.at + prev.len || k.at + k.len <= prev.at + prev.len);
        }
    }
}

#[test]
fn spans_nest_and_the_report_counts_them() {
    let compiled = compile_on(branches_doc());
    let (prog, report) = compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()));
    let prog = prog.unwrap();
    let rec = report
        .passes
        .iter()
        .find(|r| r.name == "taken_branch")
        .unwrap();
    assert!(rec.ran);
    let n: usize = prog.fused.iter().map(|fs| fs.skips.len()).sum();
    assert!(n > 0, "the fixture's branches are spans");
    assert_eq!(rec.fired as usize, n);
    assert_eq!(prog.fuse_stats.n_branch_skips, n);
    for fs in &prog.fused {
        check_spans(fs);
    }
    // A span holds another: the inner select's operands under `x > 0`.
    assert!(
        prog.fused.iter().any(|fs| fs.skips.iter().any(|a| fs
            .skips
            .iter()
            .any(|b| b.at >= a.at && b.at + b.len <= a.at + a.len && b.len < a.len))),
        "nested spans"
    );
}

#[test]
fn the_pass_off_or_fusion_off_makes_no_span() {
    // Off by default, off when switched off, and with nothing to act on
    // when fusion is off.
    for (passes, ran) in [
        ("", false),
        ("taken_branch=off", false),
        ("fuse=off", false),
        // It acts while `fuse` finishes a group: with no fusion it does not run.
        ("fuse=off,taken_branch=on", false),
    ] {
        let mut compiled = compile(branches_doc());
        compiled.passes = PassSwitches::parse(passes).unwrap();
        let (prog, report) = compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()));
        let prog = prog.unwrap();
        assert!(prog.fused.iter().all(|fs| fs.skips.is_empty()), "{passes}");
        let r = report
            .passes
            .iter()
            .find(|r| r.name == "taken_branch")
            .unwrap();
        assert_eq!((r.ran, r.fired), (ran, 0), "{passes}");
    }
}

#[test]
fn the_xla_input_has_no_record_of_the_pass() {
    // The build without fusion is the XLA emitter's input: it runs only the
    // passes that exist for `xla`, whatever the switch.
    for passes in ["", "taken_branch=on"] {
        let mut compiled = compile(branches_doc());
        compiled.passes = passes.parse().unwrap();
        let (prog, report) = compiled.build_tape_opts(&HashSet::new(), None);
        assert!(prog.unwrap().fused.is_empty());
        assert!(report.passes.iter().all(|r| r.name != "taken_branch"));
    }
}

#[test]
fn mixed_levels_keep_the_oracle_bits() {
    // Levels on both sides of `x > 0` and `y > 0`: log(x) is NaN in the
    // operand the levels with `x <= 0` throw away.
    harness(&compile_on(branches_doc()), -2.0, 2.0);
}

#[test]
fn skipped_spans_keep_the_oracle_bits() {
    // Every level takes `x > 0` (and `y > 0`), so the outer false operand
    // and the inner false operand are skipped; then every level takes
    // `x <= 0`, and the whole outer true operand (with the NaN `log(x)`) is
    // skipped.
    harness(&compile_on(branches_doc()), 0.25, 2.0);
    harness(&compile_on(branches_doc()), -2.0, -0.25);
}

#[test]
fn each_switch_combination_keeps_the_oracle_bits() {
    for passes in [
        "",
        "taken_branch=off",
        "taken_branch=on",
        "fuse=off,taken_branch=on",
        "fuse=off,taken_branch=off",
        "taken_branch=on,reroll=off,narrow=off,prune=off",
        "taken_branch=on,reroll=off",
        "taken_branch=on,narrow=off",
        "taken_branch=on,prune=off",
        "taken_branch=off,reroll=off,narrow=off,prune=off",
        "taken_branch=on,call_batching=off",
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
