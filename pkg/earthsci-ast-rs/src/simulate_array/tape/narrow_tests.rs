//! Narrow build-time values ([`super::narrow`]): a CONST value that varies
//! along fewer axes than its box is kept at its natural size and read with
//! stride 0, bit-identical to the full box on every executor.

use super::ir::*;
use super::narrow::{const_mask, variation_masks};
use super::test_support::{ab_check, d_eq_over, ix, op, plus};
use serde_json::json;

const NI: usize = 24;
const NK: usize = 6;

/// `w[k] = 0.5 + 0.01 k`, a build-time column, and `D(u[i, k]) = rhs`.
fn column_doc(
    name: &str,
    extra_vars: serde_json::Value,
    rhs: serde_json::Value,
) -> serde_json::Value {
    let mut vars = json!({
        "u": {"type": "unknown", "shape": ["i", "k"]},
        "w": {"type": "unknown", "shape": ["k"]}
    });
    for (k, v) in extra_vars.as_object().unwrap() {
        vars[k] = v.clone();
    }
    json!({
        "esm": "2.0.0",
        "metadata": {"name": name},
        "index_sets": {
            "i": {"kind": "interval", "size": NI},
            "k": {"kind": "interval", "size": NK}
        },
        "models": {"M": {
            "variables": vars,
            "equations": [
                {"lhs": "w", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                    "ranges": {"k": [1, NK]},
                    "expr": {"op": "+", "args": [0.5, {"op": "*", "args": [0.01, "k"]}]}}},
                d_eq_over("u", &["i", "k"], json!({"i": [1, NI], "k": [1, NK]}), rhs)
            ]
        }}
    })
}

/// Dedicated CONST storage, in elements: what the build-time section keeps
/// for the call.
fn const_dedicated(prog: &TapeProgram) -> usize {
    prog.slab
        .storages
        .iter()
        .filter(|s| s.dedicated && s.cadence != Cadence::Continuous)
        .map(|s| s.elems)
        .sum()
}

/// Arithmetic over the box on a broadcast column (`(2 w[k] + 1) u[i, k]`):
/// the build-time product `2 w[k] + 1` is computed over `[i, k]`, but only
/// its column is kept, and the call reads it through a folded broadcast.
#[test]
fn a_broadcast_column_read_by_arithmetic_keeps_only_its_column() {
    let wk = ix("w", vec![json!("k")]);
    let scaled = plus(op("*", vec![json!(2.0), wk]), json!(1.0));
    let rhs = op("*", vec![scaled, ix("u", vec![json!("i"), json!("k")])]);
    let prog = ab_check(column_doc("narrow_arith", json!({}), rhs), -2.0, 2.0);
    assert!(
        const_dedicated(&prog) < NI * NK,
        "no build-time box of [i, k] is kept for the call: {} elements",
        const_dedicated(&prog)
    );
}

/// The subscript of a computed-subscript read, `v[floor(4 w[k]), i]` over
/// every column, built at build time over `[i, k]`: the gather reads the column
/// with stride 0 along `i` instead of a kept box.
#[test]
fn a_broadcast_subscript_is_read_with_stride_zero() {
    let wk = ix("w", vec![json!("k")]);
    let sub = json!({"op": "floor", "args": [op("*", vec![json!(4.0), wk])]});
    let rhs = op(
        "*",
        vec![
            ix("v", vec![sub, json!("i")]),
            ix("u", vec![json!("i"), json!("k")]),
        ],
    );
    let extra = json!({"v": {"type": "unknown", "shape": ["r", "i"]}});
    let mut doc = column_doc("narrow_subscript", extra, rhs);
    doc["index_sets"]["r"] = json!({"kind": "interval", "size": 4});
    doc["models"]["M"]["equations"]
        .as_array_mut()
        .unwrap()
        .push(d_eq_over(
            "v",
            &["r", "i"],
            json!({"r": [1, 4], "i": [1, NI]}),
            json!(0),
        ));
    let prog = ab_check(doc, -2.0, 2.0);
    assert!(
        const_dedicated(&prog) < NI * NK,
        "no build-time subscript box is kept for the call: {} elements",
        const_dedicated(&prog)
    );
}

/// The analysis is exact for what it knows: a ramp varies along its axis
/// only, an inline array along the axes its elements differ along, a gather
/// broadcast along a fully covered axis not at all, and arithmetic along the
/// union of its operands' axes.
#[test]
fn variation_masks_follow_the_definitions() {
    let wk = ix("w", vec![json!("k")]);
    let rhs = op(
        "*",
        vec![
            plus(op("*", vec![json!(2.0), wk]), json!("i")),
            ix("u", vec![json!("i"), json!("k")]),
        ],
    );
    let prog = ab_check(column_doc("narrow_masks", json!({}), rhs), -2.0, 2.0);
    let cont = prog.section_range(Cadence::Continuous);
    let masks = variation_masks(&prog, prog.instrs.len());
    for (pc, ins) in prog.instrs.iter().enumerate().take(cont.start) {
        if let Instr::Ramp { axis, out, .. } = ins {
            assert_eq!(masks[*out as usize], 1 << axis, "ramp at {pc}");
        }
    }
    // `2 w[k] + i` varies along both axes: nothing to narrow, and it is
    // still bit-identical (checked by `ab_check`).
}

/// The per-axis bitwise scan agrees with a brute-force comparison of every
/// element against its predecessor along each axis.
#[test]
fn const_mask_matches_a_brute_force_scan() {
    let cases: Vec<(Vec<usize>, Box<dyn Fn(&[usize]) -> f64>)> = vec![
        (vec![3, 4], Box::new(|c| c[1] as f64)),
        (vec![2, 3, 2], Box::new(|c| 10.0 * c[0] as f64)),
        (vec![4, 1, 5], Box::new(|c| (c[0] * 7 + c[2]) as f64)),
        (vec![3, 3], Box::new(|_| 1.5)),
        (
            vec![2, 2, 3],
            Box::new(|c| if c == [1, 1, 2] { -0.0 } else { 0.0 }),
        ),
        // No elements: a zero extent past a varying-looking axis.
        (vec![3, 0], Box::new(|_| 1.0)),
        (vec![0, 4], Box::new(|_| 1.0)),
        (vec![2, 0, 3], Box::new(|_| 1.0)),
    ];
    for (shape, f) in cases {
        let n: usize = shape.iter().product();
        let coords = |mut k: usize| {
            let mut c = vec![0; shape.len()];
            for a in (0..shape.len()).rev() {
                c[a] = k % shape[a];
                k /= shape[a];
            }
            c
        };
        let values: Vec<f64> = (0..n).map(|k| f(&coords(k))).collect();
        let mut want = 0u32;
        for a in 0..shape.len() {
            let st: usize = shape[a + 1..].iter().product();
            if (0..n).any(|k| coords(k)[a] > 0 && values[k].to_bits() != values[k - st].to_bits()) {
                want |= 1 << a;
            }
        }
        let cd = ConstArrayData {
            shape: shape.iter().copied().collect(),
            values: std::sync::Arc::new(values),
        };
        assert_eq!(const_mask(&cd), want, "shape {shape:?}");
    }
}

