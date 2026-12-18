//! The select probe: a measuring tool that records, for one call, what the
//! condition of every select instruction held (see
//! `simulate_array::tape::census::select_census`).
//!
//! A probe is set on one executor for one call and taken back after it; an
//! executor without one runs as it always does. With a probe the call's
//! continuous instructions run through the same instruction loop, in pieces
//! that each end just after a select instruction a call runs once at the top
//! level of its instructions (outside every recurrence sweep and jump region);
//! after each piece the probe reads that select's condition, broadcast over
//! the select's result as the select itself reads it. A piece boundary
//! changes no value: the loop runs the same instructions in the same order,
//! and the condition is read before any later instruction can reuse its
//! storage. Selects inside fused groups and lane programs are not instructions
//! of their own, and a guarded region of the `taken_branch` pass may be
//! skipped, so a program to probe is built with the passes `fuse`, `reroll`
//! and `taken_branch` off.

use super::interp::run_range;
use super::resolve::{Rv, Slab, resolve_rv, resolve_scalar};
use super::*;
use crate::simulate_array::tape::census::CondSeen;

/// What one probed call saw: per top-level select it ran, its condition.
#[derive(Debug, Default)]
pub(crate) struct SelectProbe {
    pub(crate) seen: Vec<CondSeen>,
}

/// The positions in `range` of the select instructions a call runs once at
/// the top level: recurrence sweep bodies, jump regions and guarded regions
/// are stepped over.
fn top_level_selects(prog: &TapeProgram, range: std::ops::Range<usize>) -> Vec<usize> {
    let mut out = Vec::new();
    let mut pc = range.start;
    while pc < range.end {
        match &prog.instrs[pc] {
            Instr::Sweep { spec } => {
                pc += 1 + prog.tables.sweeps[*spec as usize].body_len as usize;
                continue;
            }
            Instr::JmpIfZero {
                n_true, n_false, ..
            } => {
                pc += 1 + *n_true as usize + *n_false as usize;
                continue;
            }
            Instr::Guard { n, .. } => {
                pc += 1 + *n as usize;
                continue;
            }
            Instr::Select { .. } => out.push(pc),
            _ => {}
        }
        pc += 1;
    }
    out
}

/// Run the continuous instructions `range` as [`run_range`] does, recording
/// in `probe` the condition of each top-level select.
pub(super) fn run_probed(
    env: &Env,
    range: std::ops::Range<usize>,
    exec: &mut TapeExec,
    dy: &mut [f64],
    probe: &mut SelectProbe,
) {
    let prog = env.prog;
    let mut at = range.start;
    for pc in top_level_selects(prog, range.clone()) {
        run_range(env, at..pc + 1, exec, dy);
        at = pc + 1;
        let Instr::Select { cond, out, .. } = &prog.instrs[pc] else {
            unreachable!("a top-level select")
        };
        let desc = &prog.tables.slots[*out as usize];
        let slab = Slab::new(
            &mut exec.slab[exec.frame_off..],
            &exec.slot_off,
            &prog.tables.slots,
        );
        let (shape, taken_true) = if desc.scalar {
            (Vec::new(), vec![resolve_scalar(cond, env, slab) != 0.0])
        } else {
            let shape: Vec<usize> = desc.shape.to_vec();
            let n: usize = shape.iter().product();
            let taken = match resolve_rv(cond, &shape, env, slab) {
                Rv::S(c) => vec![c != 0.0; n],
                Rv::V { ptr, strides } => {
                    // Row-major over the result's shape, each element at its
                    // strided offset.
                    let mut idx = vec![0usize; shape.len()];
                    let mut taken = Vec::with_capacity(n);
                    for _ in 0..n {
                        let off: i64 = idx
                            .iter()
                            .zip(strides.iter())
                            .map(|(&i, &s)| i as i64 * s)
                            .sum();
                        // SAFETY: the select just read these elements; the
                        // slot holds them until a later instruction runs.
                        taken.push(unsafe { *ptr.offset(off as isize) } != 0.0);
                        for d in (0..shape.len()).rev() {
                            idx[d] += 1;
                            if idx[d] < shape[d] {
                                break;
                            }
                            idx[d] = 0;
                        }
                    }
                    taken
                }
            };
            (shape, taken)
        };
        probe.seen.push(CondSeen {
            pc: pc as u32,
            shape,
            taken_true,
        });
    }
    run_range(env, at..range.end, exec, dy);
}
