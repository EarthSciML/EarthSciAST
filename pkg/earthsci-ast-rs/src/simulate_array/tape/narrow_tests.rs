//! Narrow build-time values ([`super::narrow`]): a CONST value that varies
//! along fewer axes than its box is kept at its natural size and read with
//! stride 0, bit-identical to the full box on every executor.

use super::super::ArrayCompiled;
use super::ir::*;
use super::narrow::{const_mask, narrow_const_broadcasts, variation_masks};
use super::refexec::run_reference;
use super::taped;
use super::test_support::{
    ab_check, assert_bits_eq, compile, d_eq_over, fast_dy, idx, ix, lit, op, plus, scratch_with,
    seeded_state, superop_cfg,
};
use crate::precision::Precision;
use ndarray::{ArrayD, IxDyn};
use serde_json::json;
use std::collections::{HashMap, HashSet};

const NI: usize = 24;
const NK: usize = 6;

/// `w[k] = 0.5 + 0.01 k`, a build-time column, and `D(u[i, k]) = rhs`.
pub(super) fn column_doc(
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

/// `floor(4 w[k])`, a build-time subscript computed over the `[i, k]` box.
fn band_sub() -> serde_json::Value {
    let wk = ix("w", vec![json!("k")]);
    json!({"op": "floor", "args": [op("*", vec![json!(4.0), wk])]})
}

/// `D(v[vsets]) = 0` beside [`column_doc`]'s `u`, with `r` and `s` of size 4 and
/// `rhs` reading `v`.
fn with_v(name: &str, vsets: &[&str], rhs: serde_json::Value) -> serde_json::Value {
    let extra = json!({"v": {"type": "unknown", "shape": vsets}});
    let mut doc = column_doc(name, extra, rhs);
    doc["index_sets"]["r"] = json!({"kind": "interval", "size": 4});
    doc["index_sets"]["s"] = json!({"kind": "interval", "size": 4});
    let ranges: serde_json::Map<String, serde_json::Value> = vsets
        .iter()
        .map(|s| {
            let n = match *s {
                "r" | "s" => 4,
                "i" => NI,
                _ => NK,
            };
            (s.to_string(), json!([1, n]))
        })
        .collect();
    doc["models"]["M"]["equations"]
        .as_array_mut()
        .unwrap()
        .push(d_eq_over("v", vsets, json!(ranges), json!(0)));
    doc
}

/// The CONST storages of exactly the `[i, k]` box kept for the call.
fn const_boxes(prog: &TapeProgram) -> usize {
    prog.slab
        .storages
        .iter()
        .filter(|s| s.dedicated && s.cadence != Cadence::Continuous && s.elems == NI * NK)
        .count()
}

/// The subscript of a computed-subscript read, `v[floor(4 w[k]), i, k]` over
/// every column, built at build time over `[i, k]`: the gather (not one
/// fusion folds, with two affine source axes) reads the column with stride 0
/// along `i` instead of a kept box.
#[test]
fn a_broadcast_subscript_is_read_with_stride_zero() {
    let rhs = op(
        "*",
        vec![
            ix("v", vec![band_sub(), json!("i"), json!("k")]),
            ix("u", vec![json!("i"), json!("k")]),
        ],
    );
    let prog = ab_check(with_v("narrow_subscript", &["r", "i", "k"], rhs), -2.0, 2.0);
    let narrow_subs = prog
        .instrs
        .iter()
        .filter(|i| {
            matches!(i, Instr::IndexGather { idx: Operand::Slot(s), .. }
            if prog.tables.slots[*s as usize].elems() == NK)
        })
        .count();
    assert_eq!(narrow_subs, 1, "the gather reads the narrow column");
    assert_eq!(const_boxes(&prog), 0, "no build-time subscript box is kept");
}

/// A subscript fusion folds into its box's group as an aligned input,
/// `v[floor(4 w[k]), i]` (a rank-1 data read along the box's innermost
/// axis): it keeps reading the full box, and the gather still fuses instead
/// of running on its own and writing its box on every call.
#[test]
fn a_folded_subscript_still_fuses() {
    let rhs = op(
        "*",
        vec![
            ix("v", vec![band_sub(), json!("i")]),
            ix("u", vec![json!("i"), json!("k")]),
        ],
    );
    let prog = ab_check(
        with_v("narrow_folded_subscript", &["r", "i"], rhs),
        -2.0,
        2.0,
    );
    assert!(
        !prog
            .instrs
            .iter()
            .any(|i| matches!(i, Instr::IndexGather { .. })),
        "the gather is folded into a fused group: {:?}",
        prog.instrs
    );
    assert_eq!(
        const_boxes(&prog),
        1,
        "its subscript box is kept for the group"
    );
}

/// A computed-subscript read with two data subscripts, `v[floor(4 w[k]),
/// floor(2 w[k]), i]`: the `DataGather`'s subscripts (a copy of its spec)
/// read the narrow column.
#[test]
fn a_data_gather_reads_its_subscripts_narrow() {
    let wk = ix("w", vec![json!("k")]);
    let sub2 = json!({"op": "floor", "args": [op("*", vec![json!(2.0), wk])]});
    let rhs = op(
        "*",
        vec![
            ix("v", vec![band_sub(), sub2, json!("i")]),
            ix("u", vec![json!("i"), json!("k")]),
        ],
    );
    let doc = with_v("narrow_data_gather", &["r", "s", "i"], rhs);
    let (before, after) = narrowed(&compile(doc.clone()), &HashSet::new());
    let subs_of = |p: &TapeProgram| -> Vec<Vec<usize>> {
        p.instrs
            .iter()
            .filter_map(|i| match i {
                Instr::DataGather { spec, .. } => Some(
                    p.tables.data_gathers[*spec as usize]
                        .subs
                        .iter()
                        .filter_map(|o| match o {
                            Operand::Slot(s) => Some(p.tables.slots[*s as usize].elems()),
                            _ => None,
                        })
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    };
    // Both data subscripts and the ramp of the affine axis, over the box;
    // then the columns and the ramp's row.
    let sorted = |mut v: Vec<Vec<usize>>| {
        v.iter_mut().for_each(|x| x.sort_unstable());
        v
    };
    assert_eq!(
        sorted(subs_of(&before)),
        vec![vec![NI * NK; 3]],
        "{:?}",
        before.instrs
    );
    assert_eq!(
        sorted(subs_of(&after)),
        vec![vec![NK, NK, NI]],
        "{:?}",
        after.instrs
    );
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(const_boxes(&prog), 0, "no build-time subscript box is kept");
}

/// The unfused program of `compiled` before and after the narrow pass, the
/// narrowed one checked bit for bit against the oracle by the reference
/// executor.
fn narrowed(compiled: &ArrayCompiled, discrete: &HashSet<String>) -> (TapeProgram, TapeProgram) {
    let before = taped(compiled.build_tape_opts(discrete, None)).0;
    let mut after = taped(compiled.build_tape_opts(discrete, None)).0;
    narrow_const_broadcasts(&mut after);
    check_reference(compiled, &after);
    (before, after)
}

fn check_reference(compiled: &ArrayCompiled, prog: &TapeProgram) {
    let n = compiled.state_variable_names().len();
    let params = HashMap::new();
    let pv = compiled.debug_resolve_params(&params);
    for seed in 0..3 {
        let state = seeded_state(n, seed, -2.0, 2.0);
        for t in [0.0, 0.7] {
            let (oracle, _) = compiled.debug_eval_rhs(&state, t, &params);
            let mut dy = vec![0.0; n];
            run_reference(prog, compiled, &state, &pv, t, &mut dy);
            assert_bits_eq(
                &dy,
                &oracle,
                &format!("seed {seed} t {t}: narrowed reference"),
            );
        }
    }
}

/// The CONTINUOUS arithmetic readers of a full CONST box, by position, with
/// the slot they read.
fn box_readers(prog: &TapeProgram) -> Vec<(usize, SlotId)> {
    let cont = prog.section_range(Cadence::Continuous);
    let mut out = Vec::new();
    for pc in cont {
        if let Instr::Bin { a, b, .. } = &prog.instrs[pc] {
            for o in [a, b] {
                if let Operand::Slot(s) = o {
                    let d = &prog.tables.slots[*s as usize];
                    if d.cadence == Cadence::Const && !d.scalar && d.elems() == NI * NK {
                        out.push((pc, *s));
                    }
                }
            }
        }
    }
    out
}

/// How many CONTINUOUS instructions read slot `s` as an operand.
fn cont_reads(prog: &TapeProgram, s: SlotId) -> usize {
    let tables = prog.slot_tables();
    prog.section_range(Cadence::Continuous)
        .filter(|&pc| {
            let mut hit = false;
            prog.instrs[pc].for_each_read(&tables, |u| hit |= u == s);
            hit
        })
        .count()
}

/// `(2 w[k] + 1)` read by two arithmetic instructions of the call: each
/// reads its own broadcast of the one narrow column (a shared one would be
/// written whole at the first and kept live to the last), and no box is kept.
#[test]
fn every_arithmetic_reader_gets_its_own_broadcast() {
    let wk = ix("w", vec![json!("k")]);
    let scaled = plus(op("*", vec![json!(2.0), wk]), json!(1.0));
    let uik = ix("u", vec![json!("i"), json!("k")]);
    let rhs = plus(
        op("*", vec![scaled.clone(), uik.clone()]),
        op(
            "/",
            vec![scaled, plus(op("*", vec![uik.clone(), uik]), json!(1.0))],
        ),
    );
    let doc = column_doc("narrow_two_readers", json!({}), rhs);
    let (before, after) = narrowed(&compile(doc.clone()), &HashSet::new());
    let readers = box_readers(&before);
    assert_eq!(readers.len(), 2, "{:?}", before.instrs);
    assert_eq!(readers[0].1, readers[1].1, "one value, two readers");
    assert_eq!(cont_reads(&after, readers[0].1), 0, "{:?}", after.instrs);
    // Each reader now reads a broadcast gather of the same narrow column,
    // one per reader.
    let cont = after.section_range(Cadence::Continuous);
    let mut gathers: Vec<(SlotId, SlotId)> = Vec::new();
    for pc in 0..cont.start {
        if let Instr::Gather {
            src: SrcRef::Slot(src),
            out,
            ..
        } = after.instrs[pc]
            && after.tables.slots[src as usize].elems() == NK
            && after.tables.slots[src as usize].shape.len() == 2
            && after.tables.slots[out as usize].elems() == NI * NK
        {
            gathers.push((src, out));
        }
    }
    assert_eq!(gathers.len(), 2, "{:?}", after.instrs);
    assert_eq!(gathers[0].0, gathers[1].0);
    assert_ne!(gathers[0].1, gathers[1].1);
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(
        const_boxes(&prog),
        0,
        "no build-time box is kept for the call"
    );
}

/// A reader at another precision than the value (whose broadcast fusion
/// would not fold into its group) keeps reading the full value; the same
/// reader at the value's precision is rewritten.
#[test]
fn a_reader_fusion_would_not_fold_keeps_the_full_value() {
    let wk = ix("w", vec![json!("k")]);
    let scaled = plus(op("*", vec![json!(2.0), wk]), json!(1.0));
    let rhs = op("*", vec![scaled, ix("u", vec![json!("i"), json!("k")])]);
    let compiled = compile(column_doc("narrow_precision", json!({}), rhs));
    for split in [false, true] {
        let mut prog = taped(compiled.build_tape_opts(&HashSet::new(), None)).0;
        let readers = box_readers(&prog);
        assert_eq!(readers.len(), 1, "{:?}", prog.instrs);
        prog.precision = vec![Precision::Float64; prog.instrs.len()];
        if split {
            prog.precision[readers[0].0] = Precision::Float32;
        }
        narrow_const_broadcasts(&mut prog);
        assert_eq!(
            cont_reads(&prog, readers[0].1),
            usize::from(split),
            "split {split}: {:?}",
            prog.instrs
        );
    }
}

/// A value of the SEGMENT section (a discretely forced column, broadcast
/// over the box) is narrowed in its own section, and the fused program is
/// bit-identical to the oracle.
#[test]
fn a_segment_value_is_narrowed_in_its_section() {
    let fed = json!({"kind": "data", "source": "met", "from": {"file_variable": "bc"}});
    let bk = ix("bc", vec![json!("k")]);
    let rhs = op(
        "*",
        vec![
            plus(op("*", vec![json!(2.0), bk]), json!(1.0)),
            ix("u", vec![json!("i"), json!("k")]),
        ],
    );
    let mut doc = column_doc(
        "narrow_segment",
        json!({"bc": {"type": "parameter", "units": "1", "shape": ["k"], "update": fed}}),
        rhs,
    );
    doc["data_sources"] =
        json!({"met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}});
    let compiled = compile(doc);
    compiled.forcing_handle().borrow_mut().insert(
        "M.bc".into(),
        ArrayD::from_shape_vec(
            IxDyn(&[NK]),
            (0..NK).map(|k| 0.3 + 0.17 * k as f64).collect(),
        )
        .unwrap(),
    );
    let discrete: HashSet<String> = ["M.bc".to_string()].into();
    let (_, after) = narrowed(&compiled, &discrete);
    let seg = after.section_range(Cadence::Segment);
    let narrow_in_seg = seg
        .clone()
        .filter(|&pc| {
            matches!(after.instrs[pc], Instr::Gather { out, .. }
            if after.tables.slots[out as usize].elems() == NK
                && after.tables.slots[out as usize].shape.len() == 2
                && after.tables.slots[out as usize].cadence == Cadence::Segment)
        })
        .count();
    assert_eq!(narrow_in_seg, 1, "{seg:?}: {:?}", after.instrs);
    let prog = taped(compiled.build_tape_opts(&discrete, Some(superop_cfg()))).0;
    let seg_boxes = prog
        .slab
        .storages
        .iter()
        .filter(|s| s.dedicated && s.cadence == Cadence::Segment && s.elems == NI * NK)
        .count();
    assert_eq!(seg_boxes, 0, "no SEGMENT box of [i, k] is kept");
    check_reference(&compiled, &prog);
    let n = compiled.state_variable_names().len();
    let pv = compiled.debug_resolve_params(&HashMap::new());
    let mut scratch = scratch_with(&compiled, prog);
    for seed in 0..3 {
        let state = seeded_state(n, seed, -2.0, 2.0);
        let (oracle, _) = compiled.debug_eval_rhs(&state, 0.4, &HashMap::new());
        let dy = fast_dy(&compiled, &mut scratch, &state, 0.4, &pv);
        assert_bits_eq(&dy, &oracle, &format!("seed {seed}: fast executor"));
    }
}

/// The analysis is exact for what it knows: a ramp varies along its axis
/// only, an inline array along the axes its elements differ along, a gather
/// broadcast along a fully covered axis not at all, and arithmetic along the
/// union of its operands' axes.
#[test]
fn variation_masks_follow_the_definitions() {
    let wk = ix("w", vec![json!("k")]);
    let ck = idx(lit(&[1.0, 2.0, 2.0, 3.0, 5.0, 8.0]), &[json!("k")]);
    let rhs = op(
        "*",
        vec![
            plus(plus(op("*", vec![json!(2.0), wk]), json!("i")), ck),
            ix("u", vec![json!("i"), json!("k")]),
        ],
    );
    let doc = column_doc("narrow_masks", json!({}), rhs);
    let prog = taped(compile(doc.clone()).build_tape_opts(&HashSet::new(), None)).0;
    let cont = prog.section_range(Cadence::Continuous);
    let masks = variation_masks(&prog, prog.instrs.len());
    let box_rank = 2;
    let (mut ramps, mut arrays, mut bcasts, mut sums) = (0, 0, 0, 0);
    for (pc, ins) in prog.instrs.iter().enumerate().take(cont.start) {
        match ins {
            Instr::Ramp { axis, out, .. } => {
                assert_eq!(masks[*out as usize], 1 << axis, "ramp at {pc}");
                ramps += 1;
            }
            Instr::ConstArray { data, out } => {
                let want = const_mask(&prog.tables.const_data[*data as usize]);
                assert_eq!(want, 1, "the inline column differs along its axis");
                assert_eq!(masks[*out as usize], want, "inline array at {pc}");
                arrays += 1;
            }
            Instr::Gather {
                src: SrcRef::Slot(src),
                plan,
                out,
            } => {
                // A rank-1 column broadcast over the box: it varies along
                // the axis its column maps to, never the broadcast one.
                let p = &prog.tables.plans[*plan as usize];
                assert_eq!(p.shape.len(), box_rank, "gather at {pc}");
                assert_eq!(masks[*src as usize], 1, "its column varies");
                let mapped: u32 = (0..box_rank)
                    .filter(|&a| p.mapped[a])
                    .map(|a| 1u32 << a)
                    .sum();
                assert_ne!(mapped, 0b11, "gather at {pc} broadcasts");
                assert_eq!(masks[*out as usize], mapped, "gather at {pc}");
                bcasts += 1;
            }
            Instr::Bin { a, b, out, .. } => {
                let om = |o: &Operand| match o {
                    Operand::Slot(s) => masks[*s as usize],
                    _ => 0,
                };
                assert_eq!(masks[*out as usize], om(a) | om(b), "arithmetic at {pc}");
                if prog.tables.slots[*out as usize].shape.len() == box_rank {
                    sums += 1;
                }
            }
            _ => {}
        }
    }
    assert!(
        ramps >= 2 && arrays == 1 && bcasts == 2 && sums >= 3,
        "every kind is covered ({ramps} ramps, {arrays} inline arrays, {bcasts} \
         broadcasts, {sums} box sums): {:?}",
        prog.instrs
    );
    // `2 w[k] + i + c[k]` varies along both axes: nothing to narrow, and it
    // is still bit-identical.
    let last = (0..cont.start)
        .rev()
        .find_map(|pc| match prog.instrs[pc] {
            Instr::Bin { out, .. } => Some(out),
            _ => None,
        })
        .unwrap();
    assert_eq!(masks[last as usize], 0b11);
    ab_check(doc, -2.0, 2.0);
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
