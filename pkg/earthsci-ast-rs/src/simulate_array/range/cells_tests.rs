//! A cell program gathers only the lane blocks its lane program may read.

use super::*;
use crate::precision::Precision;
use crate::{Compiler, ProblemOptions, esm_problem};
use serde_json::{Value, json};

const NLEV: i64 = 4;
const NBIN: i64 = 3;

fn ix(v: &str, subs: &[&str]) -> Value {
    let mut args = vec![json!(v)];
    args.extend(subs.iter().map(|s| json!(s)));
    json!({"op": "index", "args": args})
}

fn faq(out: &[&str], ranges: Value, expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": out, "ranges": ranges, "expr": expr})
}

/// `x[lev, bin]` decays; `y[lev, bin, ion]` grows with `x` and is never
/// read, as a Jacobian document's entries are written and never read.
fn program(precision: Precision) -> RhsProgram {
    let kb = json!({"k": {"from": "lev"}, "b": {"from": "bin"}});
    let kbi = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "i": {"from": "ion"}});
    let deq = |var: &str, out: &[&str], ranges: &Value, rhs: Value| {
        json!({
            "lhs": faq(out, ranges.clone(), json!({"op": "D", "args": [ix(var, out)], "wrt": "t"})),
            "rhs": faq(out, ranges.clone(), rhs)
        })
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "unread_block", "authors": ["test"]},
        "domain": {"element_type": precision.element_type()},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN},
            "ion": {"kind": "interval", "size": 3}
        },
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "shape": ["lev", "bin"], "default": 1.0},
                "y": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "ion"], "default": 0.0},
                "rate": {"type": "parameter", "units": "1", "default": -0.5}
            },
            "equations": [
                deq("x", &["k", "b"], &kb, json!({"op": "*", "args": ["rate", ix("x", &["k", "b"])]})),
                deq("y", &["k", "b", "i"], &kbi, json!({"op": "*", "args": [
                    {"op": "+", "args": ["i", 1]}, ix("x", &["k", "b"])]}))
            ]
        }}
    });
    let prob = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("builds");
    crate::rhs_program(&prob).expect("program")
}

#[test]
fn a_block_the_lane_program_never_reads_is_not_gathered() {
    let prog = program(Precision::Float64);
    let lay = prog.layout().clone();
    let y = lay.block("M.y").expect("y's block").clone();
    let u: Vec<f64> = (0..lay.u_len).map(|k| 0.25 + k as f64 / 16.0).collect();
    let aux = vec![0.0; lay.aux_len];
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let forcing = prog.default_forcing();
    let mut whole = vec![f64::NAN; lay.u_len];
    let mut ws = prog.new_workspace();
    prog.eval_into(&u, &aux, &p, 0.0, &forcing, &mut whole, &mut ws)
        .expect("whole-domain eval");
    // `y`'s values poisoned in the source of the cell calls.
    let mut poisoned = u.clone();
    poisoned[y.base..y.base + y.len()].fill(f64::NAN);
    let sets = vec!["lev".to_string(), "bin".to_string()];
    // Three cells: a capacity-4 batch carries a padding lane. At capacity
    // 16, smaller_batches dispatches to a capacity-4 batch instead.
    let cells = [3, 2, 1, 1, 4, 3];
    for capacity in [1, 4, 16] {
        let cp = prog.cell_program(&sets, capacity).expect("cell program");
        // Only `x`, one element per cell, is gathered; `y` is still
        // written back.
        let gathered: usize = cp.u.iter().chain(&cp.aux).map(|c| c.column.len()).sum();
        assert_eq!(gathered, 1, "capacity {capacity}");
        let scattered: usize = cp.du.iter().map(|c| c.column.len()).sum();
        assert_eq!(scattered, 1 + 3, "capacity {capacity}");
        let mut cws = cp.new_workspace();
        let mut du = vec![f64::NAN; lay.u_len];
        cp.eval_cells_into(
            &poisoned, &aux, &p, 0.0, &forcing, &cells, &mut du, &mut cws,
        )
        .expect("cell eval");
        let batch_ws = if capacity == 16 {
            let batches = cp.smaller.built.get().expect("smaller batch plans");
            for batch in batches {
                let gathered: usize = batch
                    .u
                    .iter()
                    .chain(&batch.aux)
                    .map(|c| c.column.len())
                    .sum();
                assert_eq!(gathered, 1, "smaller capacity {}", batch.lanes.capacity());
            }
            let ws = cws.smaller[0].as_ref().expect("capacity-4 workspace");
            let x = batches[0].lanes.layout().block("M.x").unwrap().offset * 4;
            assert_eq!(ws.u[x + 3], ws.u[x], "padding must repeat the first lane");
            ws
        } else {
            &cws.main
        };
        assert!(
            batch_ws.u.iter().chain(&batch_ws.aux).all(|v| !v.is_nan()),
            "capacity {capacity}: a NaN was gathered"
        );
        assert!(
            batch_ws.ws.state.iter().all(|v| !v.is_nan()),
            "capacity {capacity}: a NaN reached the lane state"
        );
        let mut written = 0;
        for (s, v) in du.iter().enumerate() {
            if !v.is_nan() {
                assert_eq!(
                    v.to_bits(),
                    whole[s].to_bits(),
                    "capacity {capacity}, slot {s}"
                );
                written += 1;
            }
        }
        assert_eq!(written, 3 * (1 + 3), "capacity {capacity}");
    }
}

#[test]
fn lane_read_ranges_respect_block_boundaries() {
    let prog = program(Precision::Float64);
    let sets = vec!["lev".to_string(), "bin".to_string()];
    let cp = prog.cell_program(&sets, 4).expect("cell program");
    let lanes = &cp.lanes;
    let x = lanes.layout().block("M.x").unwrap().offset * 4;
    let y = lanes.layout().block("M.y").unwrap().offset * 4;
    assert!(lanes.reads_any(x..x + 1));
    assert!(lanes.reads_any(x + 3..x + 4));
    assert!(!lanes.reads_any(y..y + 12));
    assert!(!lanes.reads_any(x + 1..x + 1));
    assert!(!lanes.reads_any(lanes.layout().u_len..lanes.layout().u_len + 1));
}

#[test]
fn lane_eval_stages_only_read_slots_at_the_document_precision() {
    let sets = vec!["lev".to_string(), "bin".to_string()];
    for precision in [Precision::Float64, Precision::Float32] {
        let prog = program(precision);
        let cp = prog.cell_program(&sets, 1).expect("cell program");
        let lanes = &cp.lanes;
        let lay = lanes.layout();
        let x = lay.block("M.x").unwrap().offset;
        let y = lay.block("M.y").unwrap().offset;
        let mut u = vec![f64::NAN; lay.u_len];
        let aux = vec![0.0; lay.aux_len];
        u[x] = 1.0 + 2.0_f64.powi(-25);
        let p = [-0.5 - 2.0_f64.powi(-27)];
        let mut ws = lanes.new_workspace();
        let mut du = vec![f64::NAN; lay.u_len];
        ws.state[y..y + 3].fill(42.0);
        lanes
            .eval_into(
                &u,
                &aux,
                &p,
                0.0,
                &prog.default_forcing(),
                &[1, 1],
                1,
                &mut du,
                &mut ws,
            )
            .expect("lane eval");
        assert_eq!(ws.state[y..y + 3], [42.0; 3]);
        assert_eq!(ws.state[x], precision.round(u[x]));
        assert_eq!(
            du[x],
            precision.round(precision.round(p[0]) * precision.round(u[x]))
        );
        assert!(ws.ingress.u.is_empty() && ws.ingress.aux.is_empty());
        if precision.is_f32() {
            assert_eq!(ws.ingress.params, [precision.round(p[0])]);
        }
    }
}

#[test]
fn a_batch_filled_from_its_lane_slots_is_the_cell_evaluation() {
    let prog = program(Precision::Float64);
    let lay = prog.layout().clone();
    let u: Vec<f64> = (0..lay.u_len).map(|k| 0.25 + k as f64 / 16.0).collect();
    let aux: Vec<f64> = (0..lay.aux_len).map(|k| 1.5 + k as f64).collect();
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let forcing = prog.default_forcing();
    let sets = vec!["lev".to_string(), "bin".to_string()];
    // One to six cells, out of order: padding lanes, and at capacity 16
    // the smaller batches.
    let all = [3, 2, 1, 1, 4, 3, 2, 2, 1, 3, 4, 1];
    for capacity in [1, 4, 16] {
        let cp = prog.cell_program(&sets, capacity).expect("cell program");
        for n in 1..=capacity.min(6) {
            let batch = &all[..2 * n];
            let mut want = vec![f64::NAN; lay.u_len];
            let mut ws = cp.new_workspace();
            cp.eval_cells_into(&u, &aux, &p, 0.0, &forcing, batch, &mut want, &mut ws)
                .expect("cell eval");
            let slots = cp.lane_slots(batch).expect("lane slots");
            assert_eq!(slots.capacity, cp.batch_parts(n).0.capacity());
            let mut got = vec![f64::NAN; lay.u_len];
            let mut ws = cp.new_workspace();
            cp.eval_batch_filled(batch, &p, 0.0, &forcing, &mut got, &mut ws, |lu, la| {
                for (dst, &slot) in lu.iter_mut().zip(&slots.u) {
                    if slot != usize::MAX {
                        *dst = u[slot];
                    }
                }
                for (dst, &slot) in la.iter_mut().zip(&slots.aux) {
                    if slot != usize::MAX {
                        *dst = aux[slot];
                    }
                }
            })
            .expect("filled batch");
            for (s, (a, b)) in want.iter().zip(&got).enumerate() {
                assert_eq!(
                    a.to_bits(),
                    b.to_bits(),
                    "capacity {capacity}, {n} cells, slot {s}"
                );
            }
        }
        // More cells than a batch holds is refused.
        if capacity < 6 {
            assert!(cp.lane_slots(&all[..2 * (capacity + 1)]).is_err());
        }
    }
}

#[test]
fn lane_slots_into_reuses_storage_and_resets_unread_slots() {
    let prog = program(Precision::Float64);
    let sets = vec!["lev".to_string(), "bin".to_string()];
    let cp = prog.cell_program(&sets, 16).unwrap();
    let mut slots = LaneSlots::default();
    cp.lane_slots_into(&[3, 2, 1, 1, 4, 3, 2, 2, 1, 3], &mut slots)
        .unwrap();
    assert_eq!(slots.capacity, 16);
    let storage = slots.u.capacity();
    assert_eq!(
        slots.u.iter().filter(|&&slot| slot == usize::MAX).count(),
        3 * 16
    );

    // A different batch also changes the lane layout. The map must replace
    // stale data, including entries now belonging to the write-only block.
    slots.u.fill(0);
    let batch = [4, 3, 2, 2, 3, 1];
    cp.lane_slots_into(&batch, &mut slots).unwrap();
    assert_eq!(slots.capacity, 4);
    assert_eq!(slots.u.capacity(), storage);
    assert_eq!(slots, cp.lane_slots(&batch).unwrap());
    assert_eq!(
        slots.u.iter().filter(|&&slot| slot == usize::MAX).count(),
        3 * 4
    );
}

#[test]
fn filled_evaluation_rejects_bad_coordinates_before_filling() {
    let prog = program(Precision::Float64);
    let sets = vec!["lev".to_string(), "bin".to_string()];
    let cp = prog.cell_program(&sets, 4).unwrap();
    let mut du = vec![23.0; prog.layout().u_len];
    let err = cp
        .eval_batch_filled(
            &[1, 1, 2, NBIN as i32 + 1],
            &prog.parameter_vector(&Default::default()).unwrap(),
            0.0,
            &prog.default_forcing(),
            &mut du,
            &mut cp.new_workspace(),
            |_, _| panic!("invalid coordinates reached the fill callback"),
        )
        .unwrap_err();
    assert_eq!(err, shape("cells (a cell outside its index set)", 3, 4));
    assert!(du.iter().all(|&v| v == 23.0));
}
