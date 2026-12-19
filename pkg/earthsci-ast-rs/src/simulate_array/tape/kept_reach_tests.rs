//! The backend pass `kept_reach` ([`super::kept_reach`]): after a change of
//! parameters, a warm executor runs again only the parts of the kept
//! sections a changed parameter reaches, and every call writes the per-cell
//! oracle's `dy` bit for bit, as the executor with the pass off does.

use super::super::ArrayCompiled;
use super::test_support::{
    AbOptions, Scratches, ab_harness, compile, d_eq_over, faq, fast_dy, ix, op, plus, scratch_with,
    seeded_state, superop_cfg,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const N: i64 = 6;

/// `D(u[k]) = d·u[k] − g[k]·u[k] + h·w[k]`, with `g[k] = exp(a·k / 7)`,
/// `h = sqrt(b + 1)` and `w[k] = k / 3` computed at build time, the first
/// from the parameter `a`, the second from `b` and the third from neither;
/// `d` is read only beside the state, and `c` by nothing.
fn two_parameters_doc() -> Value {
    let k = json!("k");
    let range = json!({"k": [1, N]});
    let g = faq(
        &["k"],
        range.clone(),
        op(
            "exp",
            vec![op(
                "/",
                vec![op("*", vec![json!("a"), k.clone()]), json!(7.0)],
            )],
        ),
    );
    let h = op("sqrt", vec![plus(json!("b"), json!(1.0))]);
    let w = faq(&["k"], range.clone(), op("/", vec![k.clone(), json!(3.0)]));
    let u = ix("u", vec![k.clone()]);
    let rhs = plus(
        op(
            "-",
            vec![
                op("*", vec![json!("d"), u.clone()]),
                op("*", vec![ix("g", vec![k.clone()]), u]),
            ],
        ),
        op("*", vec![json!("h"), ix("w", vec![k])]),
    );
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "kept_reach"},
        "index_sets": {"k": {"kind": "interval", "size": N}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["k"]},
                "g": {"type": "unknown", "shape": ["k"]},
                "h": {"type": "unknown"},
                "w": {"type": "unknown", "shape": ["k"]},
                "a": {"type": "parameter", "units": "1", "default": 0.5},
                "b": {"type": "parameter", "units": "1", "default": 2.0},
                "c": {"type": "parameter", "units": "1", "default": 3.0},
                "d": {"type": "parameter", "units": "1", "default": -0.25}
            },
            "equations": [
                {"lhs": "g", "rhs": g},
                {"lhs": "h", "rhs": h},
                {"lhs": "w", "rhs": w},
                d_eq_over("u", &["k"], range, rhs)
            ]
        }}
    })
}

fn params(a: f64, b: f64, c: f64, d: f64) -> HashMap<String, f64> {
    HashMap::from([
        ("M.a".to_string(), a),
        ("M.b".to_string(), b),
        ("M.c".to_string(), c),
        ("M.d".to_string(), d),
    ])
}

/// The executor's runs of the kept sections: whole runs (the parameter
/// sections, then the forcing section alone) and runs of the reached parts
/// (count, instructions), since `before`.
fn runs_since(before: ((u64, u64), (u64, u64))) -> ((u64, u64), (u64, u64)) {
    let (w, r) = (super::section_primes(), super::reach_runs());
    (
        (w.0 - before.0.0, w.1 - before.0.1),
        (r.0 - before.1.0, r.1 - before.1.1),
    )
}

fn now() -> ((u64, u64), (u64, u64)) {
    (super::section_primes(), super::reach_runs())
}

/// One warm scratch per switch setting, called in turn with each parameter
/// map; returns, per call, what the pass-on scratch ran again.
fn calls(
    compiled: &mut ArrayCompiled,
    maps: &[HashMap<String, f64>],
    fuse: bool,
) -> Vec<((u64, u64), (u64, u64))> {
    let none = HashSet::new();
    let mut scratches = Vec::new();
    for reach in [true, false] {
        let on = |b: bool| if b { "on" } else { "off" };
        compiled.passes = format!("kept_reach={},fuse={}", on(reach), on(fuse))
            .parse()
            .unwrap();
        // The tape executor's build (an unfused build is the XLA emitter's
        // input, which takes no tape-only pass).
        let (prog, report) = compiled.build_tape_opts(&none, Some(superop_cfg()));
        let prog = prog.expect("the fixture tapes");
        assert!(report.fallbacks.is_empty(), "{report}");
        assert_eq!(prog.kept_reach.is_some(), reach);
        scratches.push(scratch_with(compiled, prog));
    }
    let state = seeded_state(N as usize, 3, -1.0, 1.0);
    let mut out = Vec::new();
    let mut last: Option<Vec<f64>> = None;
    for (m, map) in maps.iter().enumerate() {
        let pv = compiled.debug_resolve_params(map);
        if let Some(l) = &last {
            assert_ne!(l, &pv, "call {m} changes the parameter vector");
        }
        let want = compiled.debug_eval_rhs(&state, 0.5, map).0;
        let before = now();
        let on = fast_dy(compiled, &mut scratches[0], &state, 0.5, &pv);
        out.push(runs_since(before));
        let off = fast_dy(compiled, &mut scratches[1], &state, 0.5, &pv);
        for (k, ((a, b), w)) in on.iter().zip(&off).zip(&want).enumerate() {
            assert_eq!(a.to_bits(), w.to_bits(), "call {m}: dy[{k}] with the pass");
            assert_eq!(
                b.to_bits(),
                w.to_bits(),
                "call {m}: dy[{k}] without the pass"
            );
        }
        last = Some(pv);
    }
    out
}

#[test]
fn a_changed_parameter_runs_again_only_what_it_reaches() {
    let maps = [
        params(0.5, 2.0, 3.0, -0.25),
        params(0.75, 2.0, 3.0, -0.25),
        params(0.75, 5.0, 3.0, -0.25),
        params(-0.5, 1.5, 3.0, -0.25),
    ];
    for fuse in [false, true] {
        let mut compiled = compile(two_parameters_doc());
        let runs = calls(&mut compiled, &maps, fuse);
        // The first call runs the kept sections whole.
        assert_eq!(runs[0], ((1, 0), (0, 0)), "fuse {fuse}");
        let (a_only, b_only, both) = (runs[1].1, runs[2].1, runs[3].1);
        for r in &runs[1..] {
            assert_eq!(r.0, (0, 0), "fuse {fuse}");
        }
        assert_eq!((a_only.0, b_only.0, both.0), (1, 1, 1), "fuse {fuse}");
        let prog = compiled
            .build_tape_opts(&HashSet::new(), Some(superop_cfg()))
            .0
            .unwrap();
        let kept = (prog.n_const + prog.n_segment) as u64;
        // `a` and `b` each reach some of the kept instructions; the call
        // with both changed runs what each would (a part both reach, such as
        // one whose recycled input the other's parts also read, runs once),
        // and, unfused, `w`, which reads neither, is never run again (fused,
        // `w` may share a group with `g`, and a group runs as one).
        assert!(a_only.1 > 0 && b_only.1 > 0, "fuse {fuse}");
        assert!(both.1 >= a_only.1.max(b_only.1), "fuse {fuse}");
        assert!(both.1 <= a_only.1 + b_only.1, "fuse {fuse}");
        assert!(both.1 <= kept, "fuse {fuse}: {both:?} of {kept}");
        if !fuse {
            assert!(both.1 < kept, "{both:?} of {kept}");
        }
    }
}

#[test]
fn a_parameter_only_the_call_reads_runs_nothing_again() {
    let mut compiled = compile(two_parameters_doc());
    let maps = [params(0.5, 2.0, 3.0, -0.25), params(0.5, 2.0, 3.0, 1.25)];
    for fuse in [false, true] {
        let runs = calls(&mut compiled, &maps, fuse);
        assert_eq!(runs[1], ((0, 0), (0, 0)), "fuse {fuse}");
    }
}

#[test]
fn a_parameter_nothing_reads_runs_nothing_again() {
    let mut compiled = compile(two_parameters_doc());
    let maps = [params(0.5, 2.0, 3.0, -0.25), params(0.5, 2.0, -7.0, -0.25)];
    for fuse in [false, true] {
        let runs = calls(&mut compiled, &maps, fuse);
        assert_eq!(runs[1], ((0, 0), (0, 0)), "fuse {fuse}");
    }
}

/// The A/B harness, which keeps warm scratches across its parameter maps,
/// with the pass on and off.
#[test]
fn the_ab_harness_agrees_across_parameter_changes() {
    let maps = [
        params(0.5, 2.0, 3.0, -0.25),
        params(0.75, 2.0, 3.0, -0.25),
        params(0.75, 5.0, 3.0, 1.0),
        params(0.75, 5.0, -1.0, 1.0),
    ];
    for passes in ["", "kept_reach=off", "fuse=off", "fuse=off,kept_reach=off"] {
        let mut compiled = compile(two_parameters_doc());
        compiled.passes = passes.parse().unwrap();
        ab_harness(
            &compiled,
            &AbOptions {
                params: &maps,
                seeds: 2,
                lo: -1.0,
                hi: 1.0,
                times: &[0.0, 0.5],
                scratches: Scratches::Warm,
                row_major_and_split: true,
            },
        );
    }
}
