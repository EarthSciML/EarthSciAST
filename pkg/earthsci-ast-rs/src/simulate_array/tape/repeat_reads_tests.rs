//! Reads of a box that repeats along its leading axes
//! ([`super::ir::ChunkGather::repeat`]): laid out once per call and read as
//! windows of the layout, they give the bits of the per-element definition
//! whether or not the repeat divides the chunk length, and a read that only
//! looks like a repeat is not taken for one.

use super::ir::*;
use super::test_support::{ab_check, ab_check_at_times, d_eq_over, faq, ix, op, plus};
use serde_json::{Value, json};

const NI: i64 = 12;

/// `D(u[k, j, i])`, whose box the build stores with `k` innermost, reads
/// `w[k]` (repeats after `nk` elements), `a[j]` (after `nj nk`) and `b[k, i]`
/// (a row that repeats along `j` alone, with other values at each `i`).
fn doc(nk: i64, nj: i64) -> Value {
    let ranges = json!({"i": [1, NI], "j": [1, nj], "k": [1, nk]});
    let over = |out: &[&str], base: f64| {
        let r: serde_json::Map<String, Value> = out
            .iter()
            .map(|o| (o.to_string(), ranges[*o].clone()))
            .collect();
        // Another value at every element.
        let sum = out.iter().enumerate().fold(json!(base), |s, (n, o)| {
            plus(
                s,
                op("*", vec![json!(0.013 * 7f64.powi(n as i32)), json!(o)]),
            )
        });
        faq(out, Value::Object(r), sum)
    };
    let u = ix("u", vec![json!("k"), json!("j"), json!("i")]);
    let w = ix("w", vec![json!("k")]);
    let a = ix("a", vec![json!("j")]);
    let b = ix("b", vec![json!("k"), json!("i")]);
    let mul = |x: &Value, y: &Value| op("*", vec![x.clone(), y.clone()]);
    let rhs = plus(
        mul(&mul(&w, &u), &plus(a.clone(), u.clone())),
        op(
            "/",
            vec![plus(mul(&b, &u), mul(&a, &w)), plus(mul(&u, &u), w.clone())],
        ),
    );
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "repeat_reads"},
        "index_sets": {
            "i": {"kind": "interval", "size": NI},
            "j": {"kind": "interval", "size": nj},
            "k": {"kind": "interval", "size": nk}
        },
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["k", "j", "i"]},
                "w": {"type": "unknown", "shape": ["k"]},
                "a": {"type": "unknown", "shape": ["j"]},
                "b": {"type": "unknown", "shape": ["k", "i"]}
            },
            "equations": [
                {"lhs": "w", "rhs": over(&["k"], 0.25)},
                {"lhs": "a", "rhs": over(&["j"], 0.5)},
                {"lhs": "b", "rhs": over(&["k", "i"], 0.75)},
                d_eq_over("u", &["k", "j", "i"], ranges.clone(), rhs)
            ]
        }}
    })
}

/// The chunk-read gathers of `prog`'s fused groups, as (period, repeat).
fn reads(prog: &TapeProgram) -> Vec<(Option<usize>, usize)> {
    prog.fused
        .iter()
        .flat_map(|f| &f.inputs)
        .filter_map(|i| i.gather.as_deref().filter(|g| !g.whole))
        .map(|g| (g.period(), g.repeat))
        .collect()
}

#[test]
fn a_repeating_read_keeps_the_oracle_bits() {
    // Periods of 32, which divides the chunk length of 1024, and of 640, 59
    // and 236, which do not.
    for (nk, nj) in [(32, 20), (59, 4)] {
        let prog = ab_check(doc(nk, nj), 0.1, 2.0);
        let reads = reads(&prog);
        for p in [nk as usize, (nj * nk) as usize] {
            assert!(reads.contains(&(Some(p), p)), "period {p}: {reads:?}");
        }
        // `b[k, i]`, where fusion reads it through its plan: chunk by chunk.
        assert!(nj == 4 || reads.contains(&(None, 0)), "{reads:?}");
        assert!(reads.iter().all(|&(p, r)| r == 0 || p == Some(r)));
    }
}

#[test]
fn micro_ops_share_a_repeating_read_across_chunk_offsets() {
    let prog = ab_check_at_times(doc(59, 4), 0.1, 2.0, &[0.0]);
    // The same 59-element input feeds several micro-ops. Its start within
    // the preloaded period changes as the executor advances through the box.
    assert!(prog.fused.iter().any(|fs| {
        fs.inputs.iter().enumerate().any(|(i, inp)| {
            inp.gather.as_deref().is_some_and(|g| g.repeat == 59)
                && fs
                    .micro
                    .iter()
                    .filter(|op| {
                        let mut op = (*op).clone();
                        let mut reads_input = false;
                        super::fuse::for_each_operand_mut(&mut op, |r| {
                            reads_input |= *r == MRef::In(i as GroupIx);
                        });
                        reads_input
                    })
                    .count()
                    > 1
        })
    }));
}

/// A period longer than a chunk is not laid out, nor one in a box too short
/// to be read in several chunks.
#[test]
fn a_long_period_or_a_short_box_is_gathered_by_chunk() {
    let long = reads(&ab_check(doc(59, 20), 0.1, 2.0));
    assert!(long.contains(&(Some(59), 59)), "{long:?}");
    assert!(long.contains(&(Some(1180), 0)), "{long:?}");
    let short = reads(&ab_check(doc(40, 2), 0.1, 2.0));
    assert!(short.iter().all(|&(_, r)| r == 0), "{short:?}");
    assert!(short.iter().any(|&(p, _)| p.is_some()), "{short:?}");
}

/// [`doc`] with `w[k]` and `a[j]` constant tables instead of variables the
/// build computes.
fn const_doc(nk: i64, nj: i64) -> Value {
    let table = |n: i64, base: f64| {
        let v: Vec<f64> = (1..=n).map(|x| base + 0.013 * x as f64).collect();
        json!({"op": "const", "args": [], "value": v})
    };
    let (wt, at) = (table(nk, 0.25), table(nj, 0.5));
    let mut d = doc(nk, nj);
    let model = &mut d["models"]["M"];
    model["variables"].as_object_mut().unwrap().remove("w");
    model["variables"].as_object_mut().unwrap().remove("a");
    let eqs = model["equations"].as_array().unwrap().clone();
    let w = super::test_support::idx(wt, &[json!("k")]);
    let a = super::test_support::idx(at, &[json!("j")]);
    // Swap every read of `w[k]` and `a[j]` for its table.
    fn swap(v: &mut Value, w: &Value, a: &Value) {
        if *v == ix("w", vec![json!("k")]) {
            *v = w.clone();
        } else if *v == ix("a", vec![json!("j")]) {
            *v = a.clone();
        } else if let Some(xs) = v.as_array_mut() {
            xs.iter_mut().for_each(|x| swap(x, w, a));
        } else if let Some(o) = v.as_object_mut() {
            o.values_mut().for_each(|x| swap(x, w, a));
        }
    }
    let mut kept: Vec<Value> = eqs
        .into_iter()
        .filter(|e| e["lhs"] != "w" && e["lhs"] != "a")
        .collect();
    kept.iter_mut().for_each(|e| swap(e, &w, &a));
    model["equations"] = json!(kept);
    d
}

/// A repeating read of a constant table is laid out from the table where
/// the program holds it: nothing is copied into the slab, the layout is the
/// worker's own chunk registers (one period and a chunk, whatever the number
/// of contexts), and the bits are the oracle's and the copying build's.
#[test]
fn a_repeating_read_of_a_constant_table_reads_it_in_place() {
    use super::test_support::{compile, fast_dy, scratch_with, seeded_state, superop_cfg};
    use std::collections::HashSet;

    let (nk, nj) = (59, 20);
    let (prog, build) = super::exec::measure_frames(|| ab_check(const_doc(nk, nj), 0.1, 2.0));
    // Fold the narrow copy without materializing even one full broadcast.
    assert!(build.gathered_at_build >= nk as usize, "{build:?}");
    assert!(
        build.gathered_at_build < (nk * nj * NI) as usize,
        "{build:?}"
    );
    let repeating: Vec<usize> = prog
        .fused
        .iter()
        .flat_map(|f| &f.inputs)
        .filter(|i| matches!(i.src, SrcRef::Const(_)))
        .filter_map(|i| i.gather.as_deref().map(|g| g.repeat))
        .filter(|&r| r != 0)
        .collect();
    // `w[k]`'s narrow copy (`super::narrow`) is a payload of its own, laid
    // out per window from where the program holds it.
    assert!(repeating.contains(&(nk as usize)), "{repeating:?}");
    let run = |switches: &str| {
        let mut compiled = compile(const_doc(nk, nj));
        compiled.passes = switches.parse().unwrap();
        let prog = super::taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
        let n = compiled.state_variable_names().len();
        let state = seeded_state(n, 7, 0.1, 2.0);
        let params = compiled.debug_resolve_params(&Default::default());
        let mut scratch = scratch_with(&compiled, prog);
        super::exec::measure_frames(|| fast_dy(&compiled, &mut scratch, &state, 0.0, &params))
    };
    let (want, off) = run("shared_constants=off");
    let (got, on) = run("");
    super::test_support::assert_bits_eq(&got, &want, "repeating constant reads");
    assert!(off.const_copied >= (nk + nj) as usize, "{off:?}");
    assert_eq!(on.const_copied, 0, "{on:?}");
}

#[test]
fn folded_rotations_preserve_zero_signs_and_share_equal_bits() {
    use super::test_support::{
        assert_bits_eq, compile, d_eq, fast_dy, idx, scratch_with, superop_cfg, wrap,
    };
    let table = json!({"op":"const","args":[],"value":[0.0,-0.0,0.0,-0.0]});
    let eq = |name: &str, shift| {
        let sub = wrap(plus(json!("i"), json!(shift)), 1, 4);
        d_eq(
            name,
            4,
            op(
                "*",
                vec![idx(table.clone(), &[sub]), ix(name, vec![json!("i")])],
            ),
        )
    };
    let doc = json!({
        "esm":"2.0.0","metadata":{"name":"rotations"},
        "index_sets":{"i":{"kind":"interval","size":4}},
        "models":{"M":{"variables":{
            "u":{"type":"unknown","shape":["i"]},
            "v":{"type":"unknown","shape":["i"]}
        },"equations":[eq("u",1),eq("v",-1)]}}
    });
    let run = |switches: &str| {
        let mut compiled = compile(doc.clone());
        compiled.passes = switches.parse().unwrap();
        let prog =
            super::taped(compiled.build_tape_opts(&Default::default(), Some(superop_cfg()))).0;
        let rotated = prog
            .tables
            .const_data
            .iter()
            .filter(|c| c.values[0].is_sign_negative())
            .count();
        let params = compiled.debug_resolve_params(&Default::default());
        let mut scratch = scratch_with(&compiled, prog);
        (
            fast_dy(&compiled, &mut scratch, &[1.0; 8], 0.0, &params),
            rotated,
        )
    };
    let (want, _) = run("shared_constants=off");
    let (got, rotated) = run("");
    assert_bits_eq(&got, &want, "rotated zero signs");
    assert_eq!(rotated, 1);
}

#[test]
fn narrowing_a_periodic_broadcast_avoids_rescanning_segments() {
    use smallvec::smallvec;

    // Read table[i, 2] with period two, broadcast over j, then keep j = 1.
    let n = 4096;
    let broadcast = GatherPlan {
        fixed_desc: smallvec![(1, 1)],
        perm: smallvec![0],
        mapped: smallvec![true, false],
        segs: smallvec![
            (0..n).step_by(2).map(|i| (i, 2, 0)).collect(),
            smallvec![(0, n, 0)],
        ],
        shape: smallvec![n, n],
        origin: smallvec![1, 1],
        src_shape: smallvec![2, n],
        src_origin: smallvec![1, 1],
    };
    let narrow = GatherPlan {
        fixed_desc: smallvec![(1, 0)],
        perm: smallvec![0],
        mapped: smallvec![true],
        segs: smallvec![smallvec![(0, n, 0)]],
        shape: smallvec![n],
        origin: smallvec![1],
        src_shape: broadcast.shape.clone(),
        src_origin: broadcast.origin.clone(),
    };
    let mut table = vec![0.0; 2 * n];
    table[1] = 3.0;
    table[n + 1] = 5.0;
    let (values, stats) =
        super::exec::measure_frames(|| super::exec::gather_values(&[&narrow, &broadcast], &table));
    assert_eq!(values, [3.0, 5.0].repeat(n / 2));
    assert!(stats.segment_probes > 0, "{stats:?}");
    assert!(
        stats.segment_probes <= n * (n.ilog2() as usize + 3),
        "{stats:?}"
    );
}
