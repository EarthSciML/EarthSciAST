//! Evaluating only the taken branch of a select: the `taken_branch` backend
//! pass of the tape executor.
//!
//! A select over an array (`ifelse` in the document) computes both of its
//! operands for every element and then picks one per element; the other is
//! thrown away. Inside a fused group ([`FusedSpec`]) the operands are
//! micro-ops the group runs one chunk of elements at a time. This pass finds,
//! when a group is built, the micro-ops whose every use leads through one
//! operand of one select of the group (the operand's exclusive cone, which
//! nests as the selects do), places them in one contiguous span just before
//! the select, after the select's condition, and records the span in the
//! group's [`FusedSpec::skips`]. The executor runs a span only when some
//! element of the chunk takes that operand; otherwise it steps over it. A
//! chunk in which no element takes a branch skips the branch whole; a chunk
//! in which some do computes it over the whole chunk, as without the pass.
//!
//! **Why inside the groups.** The column's documents keep most of their
//! arithmetic in fused groups, and a branch is mostly a handful of micro-ops
//! of one. Guarding branches as instruction ranges before fusion was tried
//! first: every range ends a group, and the extra groups, slab round trips
//! and dispatches cost more than the skipped branches saved (5 to 50 percent
//! slower per call on the column's documents). A span inside a group keeps
//! the group whole and costs one test of the condition per chunk.
//!
//! **Same bits.** Moving a micro-op changes no value: the group is a pure
//! dataflow program, and every micro-op still follows the micro-ops it
//! reads. A skipped span defines only registers its select alone reads, and
//! the select reads them only at elements that take that operand, of which
//! the chunk has none: what a skipped register holds is never picked, so a
//! NaN or an infinity the thrown branch would produce is never seen. No span
//! holds a live-out of the group, and no value of a span is read anywhere
//! else. An executor that ignores [`FusedSpec::skips`] (the recurrence-frame
//! and lane executors) computes every span and gives the same bits.
//!
//! **Which branches.** A branch is given a span when its cone, nested
//! branches included, holds at least [`MIN_WORK`] units of work per element,
//! a `pow`, `exp` or `log` counting as [`COSTLY`] units: the test of the
//! condition reads the chunk once, which smaller branches do not repay.
//!
//! **Where it runs.** In `fuse`, as each group is finished: after its
//! micro-ops are collected and before they are merged into two-operation
//! superops and given registers. A superop never joins a micro-op of a span
//! to one outside it (a single-use producer lies in its consumer's span), so
//! the spans survive the merge. Groups with a scan or an absorbed reduction
//! are left as they are. With `fuse` off there are no groups and the pass
//! does nothing; `reroll`, `narrow` and `prune` change which instructions
//! reach a group, not how the pass treats one, and every combination of
//! switches gives the same bits.
//!
//! **Backends.** The pass exists for the tape executor alone. The XLA
//! emitter builds without fusion and without this pass, so an accelerator
//! program keeps every select as a select and has no control flow that
//! depends on data.

use super::fuse::{for_each_operand, for_each_operand_mut, micro_out, set_micro_out};
use super::ir::*;
use crate::simulate_array::{BinCode, UnCode};

/// Units of work per element a branch must compute to be given a span (see
/// the module documentation).
pub(super) const MIN_WORK: u64 = 4;

/// The units of work a `pow`, `exp` or `log` micro-op counts for.
pub(super) const COSTLY: u64 = 16;

/// Which operand of its user a value is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Plain,
    True,
    False,
}

/// The units of work of micro-op `op` per element.
fn work(op: &MicroOp) -> u64 {
    let bin = |op: &BinCode| if *op == BinCode::Pow { COSTLY } else { 1 };
    match op {
        MicroOp::Bin { op, .. } => bin(op),
        MicroOp::Un {
            op: UnCode::Exp | UnCode::Ln | UnCode::Log10,
            ..
        } => COSTLY,
        MicroOp::Bin2 { op1, op2, .. } => bin(op1) + bin(op2),
        MicroOp::Mov { .. } => 0,
        _ => 1,
    }
}

/// One span of a group's micro-ops that only one operand of one select
/// reads, in the micro-op numbering of the group at the time.
#[derive(Clone, Copy, Debug)]
pub(super) struct Span {
    /// The first micro-op of the span.
    pub start: usize,
    /// One past the last micro-op of the span.
    pub end: usize,
    /// The select the span's values are an operand of.
    pub select: usize,
    /// The operand: `true` for the one the select takes where its condition
    /// is nonzero.
    pub when: bool,
}

/// Reorder the SSA micro-program `micro` of one group (micro-op `i` defines
/// register `i`; `outputs` its live-outs) so that each select's operand worth
/// skipping is one contiguous span just before the select, and return the
/// spans, outer spans before the spans they hold. Renumbers the registers to
/// the new order; values are unchanged.
pub(super) fn order_branches(
    micro: &mut Vec<MicroOp>,
    outputs: &mut [(GroupIx, SlotId)],
) -> Vec<Span> {
    let n = micro.len();
    if !micro.iter().any(|m| matches!(m, MicroOp::Select { .. })) {
        return Vec::new();
    }
    // Per micro-op, its readers and which operand of them it is.
    let mut uses: Vec<Vec<(u32, Side)>> = vec![Vec::new(); n];
    for (j, op) in micro.iter().enumerate() {
        let mut regs: Vec<(GroupIx, Side)> = Vec::new();
        if let MicroOp::Select { cond, a, b, .. } = op {
            for (m, side) in [(cond, Side::Plain), (a, Side::True), (b, Side::False)] {
                if let MRef::Reg(r) = m {
                    match regs.iter_mut().find(|(q, _)| q == r) {
                        // A register read as two operands is a plain use.
                        Some(e) => e.1 = Side::Plain,
                        None => regs.push((*r, side)),
                    }
                }
            }
        } else {
            for_each_operand(op, |m| {
                if let MRef::Reg(r) = m
                    && !regs.iter().any(|(q, _)| q == r)
                {
                    regs.push((*r, Side::Plain));
                }
            });
        }
        for (r, side) in regs {
            uses[r as usize].push((j as u32, side));
        }
    }
    // A live-out, a value nothing reads, and a load through a data subscript
    // stay at the group's top level.
    let mut root = vec![false; n];
    for &(r, _) in outputs.iter() {
        root[r as usize] = true;
    }
    for (i, op) in micro.iter().enumerate() {
        if uses[i].is_empty() || matches!(op, MicroOp::Load { .. } | MicroOp::Scan { .. }) {
            root[i] = true;
        }
    }

    // Regions: 0 is the group's top level; every other is one operand of one
    // select, inside the region of the select itself. A micro-op lies in the
    // innermost region holding all its uses.
    let mut parent: Vec<u32> = vec![0];
    let mut depth: Vec<u32> = vec![0];
    let mut region = vec![0u32; n];
    let mut branches = vec![(0u32, 0u32); n];
    let lca = |mut a: u32, mut b: u32, parent: &[u32], depth: &[u32]| {
        while depth[a as usize] > depth[b as usize] {
            a = parent[a as usize];
        }
        while depth[b as usize] > depth[a as usize] {
            b = parent[b as usize];
        }
        while a != b {
            a = parent[a as usize];
            b = parent[b as usize];
        }
        a
    };
    for u in (0..n).rev() {
        let mut r: Option<u32> = root[u].then_some(0);
        for &(user, side) in &uses[u] {
            let re = match side {
                Side::Plain => region[user as usize],
                Side::True => branches[user as usize].0,
                Side::False => branches[user as usize].1,
            };
            r = Some(match r {
                None => re,
                Some(r) => lca(r, re, &parent, &depth),
            });
        }
        let r = r.unwrap_or(0);
        region[u] = r;
        if matches!(micro[u], MicroOp::Select { .. }) {
            let d = depth[r as usize] + 1;
            parent.extend([r, r]);
            depth.extend([d, d]);
            let a = (parent.len() - 2) as u32;
            branches[u] = (a, a + 1);
        }
    }
    let n_regions = parent.len();
    // Each region's work, its nested regions' included (a nested region has
    // a larger number than the region it lies in).
    let mut weight = vec![0u64; n_regions];
    for u in 0..n {
        weight[region[u] as usize] += work(&micro[u]);
    }
    for r in (1..n_regions).rev() {
        let p = parent[r] as usize;
        weight[p] += weight[r];
    }
    let guarded: Vec<bool> = (0..n_regions)
        .map(|r| r != 0 && weight[r] >= MIN_WORK)
        .collect();
    if !guarded.iter().any(|&g| g) {
        return Vec::new();
    }
    // Each micro-op's nearest guarded region (the top level when none).
    let mut members: Vec<Vec<u32>> = vec![Vec::new(); n_regions];
    for u in 0..n {
        let mut r = region[u];
        while r != 0 && !guarded[r as usize] {
            r = parent[r as usize];
        }
        members[r as usize].push(u as u32);
    }

    // Lay out each region: its own micro-ops in their order, each select's
    // guarded operands placed just before it. A micro-op follows every
    // micro-op it reads: a value of an outer region read in a span is
    // defined before the select, so before the span.
    struct Layout<'a> {
        micro: &'a [MicroOp],
        members: &'a [Vec<u32>],
        branches: &'a [(u32, u32)],
        guarded: &'a [bool],
        order: Vec<u32>,
        spans: Vec<(usize, usize, u32, bool)>,
    }
    impl Layout<'_> {
        fn region(&mut self, r: usize) {
            for &u in &self.members[r] {
                if matches!(self.micro[u as usize], MicroOp::Select { .. }) {
                    let (t, f) = self.branches[u as usize];
                    for (b, when) in [(t, true), (f, false)] {
                        let b = b as usize;
                        if !self.guarded[b] || self.members[b].is_empty() {
                            continue;
                        }
                        let k = self.spans.len();
                        let start = self.order.len();
                        self.spans.push((start, start, u, when));
                        self.region(b);
                        self.spans[k].1 = self.order.len();
                    }
                }
                self.order.push(u);
            }
        }
    }
    let mut lay = Layout {
        micro,
        members: &members,
        branches: &branches,
        guarded: &guarded,
        order: Vec::with_capacity(n),
        spans: Vec::new(),
    };
    lay.region(0);
    let Layout { order, spans, .. } = lay;
    debug_assert_eq!(order.len(), n, "every micro-op placed once");
    // Renumber the registers to the new order.
    let mut new_of = vec![0 as GroupIx; n];
    for (k, &u) in order.iter().enumerate() {
        new_of[u as usize] = k as GroupIx;
    }
    let mut reordered: Vec<MicroOp> = Vec::with_capacity(n);
    for &u in &order {
        let mut op = micro[u as usize].clone();
        for_each_operand_mut(&mut op, |m| {
            if let MRef::Reg(r) = m {
                *r = new_of[*r as usize];
            }
        });
        let out = new_of[micro_out(&op) as usize];
        set_micro_out(&mut op, out);
        reordered.push(op);
    }
    for (r, _) in outputs.iter_mut() {
        *r = new_of[*r as usize];
    }
    *micro = reordered;
    spans
        .into_iter()
        .filter(|s| s.1 > s.0)
        .map(|(start, end, select, when)| Span {
            start,
            end,
            select: new_of[select as usize] as usize,
            when,
        })
        .collect()
}
