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
