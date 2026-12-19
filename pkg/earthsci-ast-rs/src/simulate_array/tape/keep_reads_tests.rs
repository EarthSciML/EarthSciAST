//! Reads kept across calls ([`super::fuse::mark_invariant_reads`]): a fused
//! group's whole read of a build-time or segment value is kept from
//! one call to the next, and read again after those sections run again, so
//! a call with other parameters reads the new values, bit for bit as a cold
//! scratch does.

use super::ir::*;
use super::test_support::{
    ab_check, assert_bits_eq, compile, d_eq_over, fast_dy, ix, op, plus, scratch_with,
    seeded_state, superop_cfg,
};
use serde_json::{Value, json};
use std::collections::HashSet;

// More than eight runs of a broadcast read, each shorter than 64 elements,
// and rows shorter than twelve: fusion reads such a box whole.
const NI: i64 = 6;
const NK: i64 = 10;

/// `s` a parameter, `v[i] = s (0.5 + 0.01 i)` and `w[k] = s (0.25 + 0.02 k)`
/// build-time values, and `D(u[i, k]) = rhs`.
pub(super) fn doc_with(name: &str, rhs: Value) -> Value {
    let scaled = |base: f64, step: f64, ax: &str| {
        op(
            "*",
            vec![
                json!("s"),
                plus(json!(base), op("*", vec![json!(step), json!(ax)])),
            ],
        )
    };
    json!({
        "esm": "2.0.0",
        "metadata": {"name": name},
        "index_sets": {
            "i": {"kind": "interval", "size": NI},
            "k": {"kind": "interval", "size": NK}
        },
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i", "k"]},
                "v": {"type": "unknown", "shape": ["i"]},
                "w": {"type": "unknown", "shape": ["k"]},
                "s": {"type": "parameter", "default": 1.0}
            },
            "equations": [
                {"lhs": "v", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, NI]}, "expr": scaled(0.5, 0.01, "i")}},
                {"lhs": "w", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                    "ranges": {"k": [1, NK]}, "expr": scaled(0.25, 0.02, "k")}},
                d_eq_over("u", &["i", "k"], json!({"i": [1, NI], "k": [1, NK]}), rhs)
            ]
        }}
    })
}

/// Fixtures whose fused groups read build-time values over the `[i, k]`
/// box in different ways.
pub(super) fn fixtures() -> Vec<(&'static str, Value)> {
    let u = ix("u", vec![json!("i"), json!("k")]);
    let v = ix("v", vec![json!("i")]);
    let w = ix("w", vec![json!("k")]);
    vec![
        ("inner broadcast", op("*", vec![v.clone(), u.clone()])),
        ("outer broadcast", op("*", vec![w.clone(), u.clone()])),
        (
            "both broadcasts",
            plus(op("*", vec![v, u.clone()]), op("*", vec![w, u])),
        ),
    ]
}

fn marked(prog: &TapeProgram) -> usize {
    prog.fused
        .iter()
        .flat_map(|f| &f.inputs)
        .filter(|i| i.gather.as_deref().is_some_and(|g| g.invariant))
        .count()
}

/// What the build marks on each fixture, for the record.
#[test]
fn fusion_marks_whole_reads_of_build_time_values_only() {
    let mut total = 0;
    for (label, rhs) in fixtures() {
        let compiled = compile(doc_with("keep_reads", rhs));
        let prog = compiled
            .build_tape_opts(&HashSet::new(), Some(superop_cfg()))
            .0
            .expect("lowers");
        for fs in &prog.fused {
            for inp in &fs.inputs {
                let Some(g) = inp.gather.as_deref() else {
                    continue;
                };
                let setup = match inp.src {
                    SrcRef::Slot(s) => matches!(
                        prog.tables.slots[s as usize].cadence,
                        Cadence::Const | Cadence::Segment
                    ),
                    SrcRef::State(_) => false,
                };
                assert_eq!(g.invariant, g.whole && setup, "{label}");
            }
        }
        eprintln!("{label}: {} kept whole reads", marked(&prog));
        total += marked(&prog);
    }
    assert!(
        total > 0,
        "no fixture has a whole read of a build-time value"
    );
}

/// On one warm scratch, calls with the parameter changing between them
/// give a cold scratch's bits at every call.
#[test]
fn a_kept_read_follows_a_changed_parameter() {
    for (label, rhs) in fixtures() {
        let compiled = compile(doc_with("keep_reads_params", rhs));
        let build = || {
            compiled
                .build_tape_opts(&HashSet::new(), Some(superop_cfg()))
                .0
                .expect("lowers")
        };
        let n = (NI * NK) as usize;
        let mut warm = scratch_with(&compiled, build());
        for (call, s) in [1.0, 2.5, 2.5, 1.0, -0.75].into_iter().enumerate() {
            let state = seeded_state(n, call as u64 + 1, -2.0, 2.0);
            let got = fast_dy(&compiled, &mut warm, &state, 0.37, &[s]);
            let mut cold = scratch_with(&compiled, build());
            let want = fast_dy(&compiled, &mut cold, &state, 0.37, &[s]);
            assert_bits_eq(&got, &want, &format!("{label}, call {call}"));
        }
    }
}

/// Every fixture through the executors and layouts of the A/B harness.
#[test]
fn kept_reads_keep_the_oracle_bits() {
    for (_, rhs) in fixtures() {
        ab_check(doc_with("keep_reads_ab", rhs), -2.0, 2.0);
    }
}
