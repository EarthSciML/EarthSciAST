//! The straight-line instructions of a program as one stream.
//!
//! An instruction names its operands through tables: its slots, their
//! offsets and strides, a gather's plan, a group's inputs, runs, pieces and
//! micro-ops, each a separate allocation. A large program is read once per
//! call and thousands of programs are called in turn, so little of that is
//! in the cache when it is read, and reading it took more memory traffic
//! than the values. Here a run of such instructions is decoded once, for
//! one slot layout, into the words the executor needs, in the order it
//! needs them: every operand an address, every fixed list of positions
//! arithmetic sequences, every micro-op its kernel and its registers. The
//! executor reads the words front to back and opens no table.
//!
//! Three things remain of the instructions: copies of sequences of elements
//! ([`Encoder::moves`]), copies through a list of positions, and fused groups
//! over small boxes, whose kernels are those of [`super::short`]. An
//! instruction that is none of these ends the run, and the instruction loop
//! runs it as before.
//!
//! Every value is computed by the same kernel from the same operands, in the
//! same order, as the instruction loop computes it.

use super::super::ir::*;
use super::super::positions::copy_run;
use super::super::prepared::Prepared;
use super::fused::OutputAt;
use super::interp::{ScalarCode, ScalarSrc, scalar_src};
use super::resolve::Slab;
use super::resolve::bcast_strides;
use super::short::{self, At, BLOCK, FoldKernel, InputAt, Kernel, NONE, SHORT, ShortCode};
use super::{Env, NOT_MIRRORED};
use smallvec::SmallVec;

/// What an address is relative to: its top byte.
mod space {
    pub(super) const SLAB: u64 = 0;
    pub(super) const STATE: u64 = 1;
    pub(super) const MIRROR: u64 = 2;
    pub(super) const PARAMS: u64 = 3;
    pub(super) const DY: u64 = 4;
    /// The boxes of whole-read gathers.
    pub(super) const WHOLE: u64 = 5;
    /// The register file: the shared values, a block each, the registers of
    /// the micro-ops and the copies of inputs that do not end with a block.
    pub(super) const REGS: u64 = 6;
    pub(super) const TIME: u64 = 7;
    /// The stream's literals.
    pub(super) const LITS: u64 = 8;
    /// The first constant payload read in place.
    pub(super) const FIRST_FREE: u64 = 9;
    pub(super) const MOST: u64 = 255;
}

const SPACE_SHIFT: u32 = 56;
/// Set in the address of an input that is one value for the whole run.
const SHARED: u64 = 1 << 55;
const OFFSET: u64 = SHARED - 1;

/// An address: a space and an offset in it, in elements.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Addr(u64);

impl Addr {
    fn new(space: u64, off: usize) -> Addr {
        debug_assert!(off as u64 <= OFFSET);
        Addr(space << SPACE_SHIFT | off as u64)
    }

    /// `n` elements further on.
    fn plus(self, n: i64) -> Addr {
        let off = (self.0 & OFFSET) as i64 + n;
        debug_assert!(off >= 0);
        Addr(self.0 & !OFFSET | off as u64)
    }
}

// Operation codes, the low byte of an operation's first word.
const MOVES: u64 = 0;
const READ_LIST: u64 = 1;
const WRITE_LIST: u64 = 2;
const GROUP: u64 = 3;

/// The bits of a sequence's length and of each of its steps in a move.
const LEN_BITS: u32 = 24;
const STEP_BITS: u32 = 20;

/// The registers and operands of a micro-op, 12 bits each.
const FIELD: u32 = 12;
const FIELD_MASK: u64 = (1 << FIELD) - 1;
const NO_DIRECT: u64 = FIELD_MASK;

/// The most elements of an instruction decoded here: over a large box the
/// time goes into the elements, and its instruction has loops for them.
const MAX_ELEMS: usize = 1024;

/// What a stream was decoded for: the slot-layout generation and the table
/// of derivative placements, by address (it is immutable).
type Key = (u64, usize);

/// What the stream holds at an instruction.
#[derive(Clone, Copy)]
enum Entry {
    /// No stream form, or not where the instruction loop gets to.
    None,
    Span(Span),
}

/// The decoded instructions of one program for one slot layout.
#[derive(Default)]
pub(super) struct Stream {
    key: Option<Key>,
    at: Vec<Entry>,
    words: Vec<u64>,
    lits: Vec<f64>,
    /// The constant payloads read in place, by space from
    /// [`space::FIRST_FREE`].
    consts: Vec<u32>,
    /// The most inputs and shared values of a group, which fix where the
    /// operand table holds what (see [`Tables`]).
    n_in: usize,
    n_shared: usize,
    n_regs: usize,
    whole: Vec<f64>,
    tables: Tables,
    #[cfg(test)]
    runs: usize,
    #[cfg(test)]
    run_starts: Option<Vec<u32>>,
}

/// The operands the micro-ops name: the inputs of the piece being run, then
/// the shared values, then the registers. Only the inputs change from piece
/// to piece. An entry points into the register file of the run that wrote
/// it, so a run writes those its groups name before it reads them.
#[derive(Default)]
struct Tables {
    at: Vec<At>,
    /// Where the spaces start: first those of a call, which each run writes,
    /// then the program's constant payloads, written as they are decoded.
    bases: Bases,
}

// SAFETY: the pointers a run reads are its own, written by the thread that
// runs it, or point to constant payloads, which nothing writes.
unsafe impl Send for Tables {}

/// A span of [`Stream::words`].
#[derive(Clone, Copy)]
pub(super) struct Span {
    /// One past the last instruction decoded.
    pub(super) end: usize,
    words: (u32, u32),
    groups: Option<Used>,
}

/// The entries of the operand table the groups of a span name: the most
/// shared values and the most registers of one group.
#[derive(Clone, Copy, Default)]
struct Used {
    shared: u32,
    regs: u32,
}

/// What decoding reads beside the program.
pub(super) struct Layout<'a> {
    pub(super) slot_off: &'a [usize],
    pub(super) mirror: &'a [usize],
    pub(super) dy_home: &'a [usize],
}

/// A source of elements: the address of its first and its strides over the
/// consumer's box.
struct View {
    at: Addr,
    strides: super::super::super::DimI,
}

struct Encoder<'a> {
    s: &'a mut Stream,
    prog: &'a TapeProgram,
    prep: &'a Prepared,
    lay: &'a Layout<'a>,
    /// The open [`MOVES`] operation, to which adjacent copies are added.
    open: Option<usize>,
    /// What the groups decoded so far use.
    groups: Option<Used>,
}

impl Stream {
    /// The span starting at instruction `pc`. The first evaluation, and the
    /// first for another slot layout, decodes the whole program: a later one
    /// decodes nothing, whatever branches it takes, and so makes no allocator
    /// call here.
    #[inline]
    pub(super) fn span(
        &mut self,
        prog: &TapeProgram,
        lay: &Layout,
        scalar: &ScalarCode,
        generation: u64,
        pc: usize,
    ) -> Option<Span> {
        let key = (generation, lay.dy_home.as_ptr() as usize);
        if self.key != Some(key) {
            self.decode(prog, lay, scalar);
            self.key = Some(key);
        }
        match self.at[pc] {
            Entry::Span(s) => Some(s),
            Entry::None => None,
        }
    }

    /// Decode a span at every instruction the loop can get to outside the
    /// scalar code: where a section, a region or a branch starts or ends, and
    /// from there on behind each block, span or single instruction.
    fn decode(&mut self, prog: &TapeProgram, lay: &Layout, scalar: &ScalarCode) {
        self.begin(prog);
        let prep = prog.prepared();
        // The next instruction the loop gets to from the one before.
        let mut next = 0;
        for pc in 0..prog.instrs.len() {
            if pc != next && !prep.block_cuts[pc] {
                continue;
            }
            next = scalar.block_end(pc).unwrap_or_else(|| {
                let Some(s) = self.build(prog, prep, lay, pc) else {
                    return pc + 1;
                };
                self.at[pc] = Entry::Span(s);
                s.end
            });
        }
    }

    fn clear(&mut self) {
        self.words.clear();
        self.lits.clear();
        self.lits.extend([0.0; BLOCK]);
        self.consts.clear();
        self.whole.clear();
        (self.n_in, self.n_shared, self.n_regs) = (0, 0, 0);
    }

    /// Fix the operand table for the groups of `prog` a stream may hold, before the
    /// first is decoded.
    fn begin(&mut self, prog: &TapeProgram) {
        self.clear();
        self.at.clear();
        self.at.resize(prog.instrs.len(), Entry::None);
        for fs in prog
            .fused
            .iter()
            .filter(|fs| ShortCode::cached(fs).is_some())
        {
            self.n_in = self.n_in.max(fs.inputs.len());
            self.n_shared = self.n_shared.max(fs.scalars.len() + fs.inputs.len());
            self.n_regs = self
                .n_regs
                .max(fs.n_regs as usize + fs.n_load_regs as usize);
        }
        let none = At {
            ptr: std::ptr::null(),
            step: 0,
        };
        let t = &mut self.tables;
        t.at.clear();
        t.at.resize(self.n_in + self.n_shared + self.n_regs, none);
        t.bases.0.clear();
        t.bases
            .0
            .resize(space::FIRST_FREE as usize, std::ptr::null_mut());
    }

    /// Decode the instructions from `start` up to the first that has no
    /// stream form or the next of `cuts`, or `None` when `start` has none.
    fn build(
        &mut self,
        prog: &TapeProgram,
        prep: &Prepared,
        lay: &Layout,
        start: usize,
    ) -> Option<Span> {
        let from = self.words.len();
        let mut e = Encoder {
            s: self,
            prog,
            prep,
            lay,
            open: None,
            groups: None,
        };
        let mut pc = start;
        while pc < prog.instrs.len() && !(pc > start && prep.block_cuts[pc]) {
            let (words, open) = (e.s.words.len(), e.open);
            let (consts, lits) = (e.s.consts.len(), e.s.lits.len());
            let groups = e.groups;
            let head = open.map(|o| e.s.words[o]);
            if e.instr(&prog.instrs[pc]).is_none() {
                // Take back what a refused instruction had written.
                e.s.words.truncate(words);
                e.s.consts.truncate(consts);
                e.s.lits.truncate(lits);
                e.groups = groups;
                if let (Some(o), Some(h)) = (open, head) {
                    e.s.words[o] = h;
                }
                break;
            }
            pc += 1;
        }
        if pc == start {
            return None;
        }
        let groups = e.groups;
        let placed = self.tables.bases.0.len() - space::FIRST_FREE as usize;
        for &d in &self.consts[placed..] {
            let values = prog.tables.const_data[d as usize].values.as_ptr();
            self.tables.bases.0.push(values.cast_mut());
        }
        Some(Span {
            end: pc,
            words: (from as u32, self.words.len() as u32),
            groups,
        })
    }

    /// Elements of register file [`Self::run`] needs.
    fn regs_len(&self) -> usize {
        self.n_shared * BLOCK + (self.n_regs + self.n_in) * SHORT
    }
}

impl Encoder<'_> {
    fn slot(&self, s: SlotId) -> Option<Addr> {
        let off = self.lay.slot_off[s as usize];
        (off != usize::MAX).then(|| Addr::new(space::SLAB, off))
    }

    /// The payload `d` in place.
    fn constant(&mut self, d: u32) -> Option<Addr> {
        let k = self
            .s
            .consts
            .iter()
            .position(|&c| c == d)
            .unwrap_or(self.s.consts.len());
        let s = space::FIRST_FREE + k as u64;
        if s > space::MOST {
            return None;
        }
        if k == self.s.consts.len() {
            self.s.consts.push(d);
        }
        Some(Addr::new(s, 0))
    }

    fn state(&self, ix: u32) -> Option<Addr> {
        super::resolve::debug_assert_state_read(self.prog, ix);
        let sv = &self.prog.state_vars[ix as usize];
        Some(match self.lay.mirror[ix as usize] {
            NOT_MIRRORED => Addr::new(space::STATE, sv.flat_offset),
            off => Addr::new(space::MIRROR, off),
        })
    }

    fn source(&mut self, src: &SrcRef) -> Option<Addr> {
        match *src {
            SrcRef::Slot(s) => self.slot(s),
            SrcRef::State(ix) => self.state(ix),
            SrcRef::Const(d) => self.constant(d),
        }
    }

    fn literal(&mut self, v: f64) -> Addr {
        let k = self.s.lits.len();
        self.s.lits.push(v);
        Addr::new(space::LITS, k)
    }

    fn scalar(&mut self, o: &Operand) -> Option<Addr> {
        Some(match scalar_src(self.prog, o, self.lay.slot_off)? {
            ScalarSrc::Slot(off) => Addr::new(space::SLAB, off),
            ScalarSrc::Lit(v) => self.literal(v),
            ScalarSrc::Param(p) => Addr::new(space::PARAMS, p as usize),
            ScalarSrc::Time => Addr::new(space::TIME, 0),
            ScalarSrc::State(off) => Addr::new(space::STATE, off),
        })
    }

    /// `o` over the box `shape`, as `resolve::resolve_rv` resolves it.
    fn view(&mut self, o: &Operand, shape: &[usize]) -> Option<View> {
        let own = |src: &[usize], rm: &super::super::super::DimI| {
            if src == shape {
                rm.clone()
            } else {
                bcast_strides(src, shape)
            }
        };
        let (prog, prep) = (self.prog, self.prep);
        match *o {
            Operand::Slot(s) if !prog.tables.slots[s as usize].scalar => Some(View {
                strides: own(
                    &prog.tables.slots[s as usize].shape,
                    &prep.slot_rm[s as usize],
                ),
                at: self.slot(s)?,
            }),
            Operand::State(ix) if !prog.state_vars[ix as usize].shape.is_empty() => Some(View {
                strides: prep.state_rm[ix as usize].clone(),
                at: self.state(ix)?,
            }),
            Operand::Const(d) => Some(View {
                strides: own(
                    &prog.tables.const_data[d as usize].shape,
                    &prep.const_rm[d as usize],
                ),
                at: self.constant(d)?,
            }),
            _ => Some(View {
                at: self.scalar(o)?,
                strides: super::super::super::DimI::from_elem(0, shape.len()),
            }),
        }
    }

    /// Copy `len` elements from `src` on, `sstep` apart, to `dst` on, `dstep`
    /// apart, after everything decoded before.
    fn moves(&mut self, dst: Addr, dstep: i64, src: Addr, sstep: i64, len: usize) -> Option<()> {
        if len == 0 {
            return Some(());
        }
        let half = 1i64 << (STEP_BITS - 1);
        let fits = |s: i64| (-half..half).contains(&s);
        // One element has no step.
        let (dstep, sstep) = if len == 1 { (1, 1) } else { (dstep, sstep) };
        if len >= 1 << LEN_BITS || !fits(dstep) || !fits(sstep) {
            return None;
        }
        let at = match self.open {
            Some(at) => at,
            None => {
                self.s.words.push(MOVES);
                *self.open.insert(self.s.words.len() - 1)
            }
        };
        self.s.words[at] += 1 << 8;
        let step = |s: i64| (s + half) as u64;
        self.s.words.extend([
            dst.0,
            src.0,
            len as u64 | step(dstep) << LEN_BITS | step(sstep) << (LEN_BITS + STEP_BITS),
        ]);
        Some(())
    }

    /// Copy element `s` of `src` to element `d` of `dst` for each `(d, s)` of
    /// `at`, in order.
    fn pairs(&mut self, dst: Addr, src: Addr, at: &[(i64, i64)]) -> Option<()> {
        let step = |k: usize| {
            let (a, b) = (at[k], *at.get(k + 1)?);
            Some((b.0 - a.0, b.1 - a.1))
        };
        let mut seqs: SmallVec<[(usize, usize, (i64, i64)); 16]> = SmallVec::new();
        let mut k = 0;
        while k < at.len() {
            let mut n = 1;
            let s = step(k);
            if let Some(s) = s {
                n = 2;
                while step(k + n - 1) == Some(s) {
                    n += 1;
                }
                // The second of two may start a longer sequence.
                if n == 2 && step(k + 1).is_some() && step(k + 1) == at.get(k + 3).and(step(k + 2))
                {
                    n = 1;
                }
            }
            seqs.push((k, n, s.unwrap_or((1, 1))));
            k += n;
        }
        // Lists where the sequences are short and one side is contiguous.
        if seqs.len() * 4 > at.len() && at.len() >= 4 {
            let list = |f: fn(&(i64, i64)) -> i64| -> Option<(i64, Vec<u32>)> {
                let low = at.iter().map(f).min()?;
                let l = at.iter().map(|p| u32::try_from(f(p) - low).ok());
                Some((low, l.collect::<Option<_>>()?))
            };
            let unit = |f: fn(&(i64, i64)) -> i64| at.windows(2).all(|w| f(&w[1]) == f(&w[0]) + 1);
            let (code, (d0, s0), l) = if unit(|p| p.0) {
                let (low, l) = list(|p| p.1)?;
                (READ_LIST, (at[0].0, low), l)
            } else if unit(|p| p.1) {
                let (low, l) = list(|p| p.0)?;
                (WRITE_LIST, (low, at[0].1), l)
            } else {
                return self.sequences(dst, src, at, &seqs);
            };
            self.open = None;
            let (d, s) = (dst.plus(d0), src.plus(s0));
            self.s
                .words
                .extend([code | (l.len() as u64) << 8, d.0, s.0]);
            for c in l.chunks(2) {
                let hi = c.get(1).copied().unwrap_or(0);
                self.s.words.push(u64::from(c[0]) | u64::from(hi) << 32);
            }
            return Some(());
        }
        self.sequences(dst, src, at, &seqs)
    }

    fn sequences(
        &mut self,
        dst: Addr,
        src: Addr,
        at: &[(i64, i64)],
        seqs: &[(usize, usize, (i64, i64))],
    ) -> Option<()> {
        for &(k, n, s) in seqs {
            self.moves(dst.plus(at[k].0), s.0, src.plus(at[k].1), s.1, n)?;
        }
        Some(())
    }

    /// Copy the box `shape` from `src` to `dst` with strides `dstr`.
    fn copy_box(&mut self, dst: Addr, dstr: &[i64], src: &View, shape: &[usize]) -> Option<()> {
        let n: usize = shape.iter().product();
        if n > MAX_ELEMS {
            return None;
        }
        let mut at = Vec::with_capacity(n);
        for flat in 0..n {
            let (mut rest, mut d, mut s) = (flat, 0, 0);
            for a in (0..shape.len()).rev() {
                let i = (rest % shape[a]) as i64;
                rest /= shape[a];
                d += dstr[a] * i;
                s += src.strides[a] * i;
            }
            at.push((d, s));
        }
        self.pairs(dst, src.at, &at)
    }

    /// Copy the elements of `src` at `pos` to `dst` on.
    fn read_positions(&mut self, dst: Addr, src: Addr, pos: Vec<u32>) -> Option<()> {
        if pos.len() > MAX_ELEMS {
            return None;
        }
        let at: Vec<(i64, i64)> = (pos.iter().enumerate())
            .map(|(k, &p)| (k as i64, i64::from(p)))
            .collect();
        self.pairs(dst, src, &at)
    }

    /// Append `ins`, or return `None` when it has no stream form.
    fn instr(&mut self, ins: &Instr) -> Option<()> {
        let (prog, prep) = (self.prog, self.prep);
        let t = &prog.tables;
        match ins {
            Instr::Gather { src, plan, out } => {
                let pos = prep.plan_positions[*plan as usize].as_ref()?.list();
                let (src, dst) = (self.source(src)?, self.slot(*out)?);
                self.read_positions(dst, src, pos)
            }
            Instr::TableGather { src, table, out } => {
                let pos = prep.table_positions[*table as usize].as_ref()?.list();
                let (src, dst) = (self.source(src)?, self.slot(*out)?);
                self.read_positions(dst, src, pos)
            }
            Instr::Copy { a, out } => {
                let desc = &t.slots[*out as usize];
                let dst = self.slot(*out)?;
                if desc.scalar {
                    let src = self.scalar(a)?;
                    return self.moves(dst, 1, src, 1, 1);
                }
                let v = self.view(a, &desc.shape)?;
                self.copy_box(dst, &prep.slot_rm[*out as usize], &v, &desc.shape)
            }
            Instr::Assemble { table, out } => {
                let desc = &t.slots[*out as usize];
                let (dst, rm) = (self.slot(*out)?, &prep.slot_rm[*out as usize]);
                if !prep.asm_covered[*table as usize] {
                    let zero = self.literal(0.0);
                    self.moves(dst, 1, zero, 0, desc.elems())?;
                }
                for (src, region) in &t.assemblies[*table as usize].parts {
                    let r = &t.regions[*region as usize];
                    let lo: i64 = (0..desc.shape.len())
                        .map(|d| rm[d] * r.dest_lo[d] as i64)
                        .sum();
                    let v = self.view(src, &r.shape)?;
                    self.copy_box(dst.plus(lo), rm, &v, &r.shape)?;
                }
                Some(())
            }
            Instr::DyWrite { write } => {
                let w = &t.dy_writes[*write as usize];
                // Its fused group stores the slot into `dy`.
                if self.lay.dy_home[w.slot as usize] != usize::MAX {
                    return Some(());
                }
                let desc = &t.slots[w.slot as usize];
                let (src, dy) = (self.slot(w.slot)?, Addr::new(space::DY, 0));
                if let Some(pos) = &w.scatter {
                    if pos.len() > MAX_ELEMS {
                        return None;
                    }
                    let at: Vec<(i64, i64)> = (pos.iter().enumerate())
                        .map(|(k, &p)| (p as i64, k as i64))
                        .collect();
                    return self.pairs(dy, src, &at);
                }
                if let Some(flat) = w.scalar_flat {
                    return self.moves(dy.plus(flat as i64), 1, src, 1, 1);
                }
                let sv = &prog.state_vars[w.var as usize];
                let cm = prep.dy_strides(prog, w.var as usize);
                let lo: i64 = (0..sv.shape.len())
                    .map(|d| w.dest_lo[d] as i64 * cm[d])
                    .sum();
                let v = View {
                    at: src,
                    strides: prep.slot_rm[w.slot as usize].clone(),
                };
                self.copy_box(dy.plus(sv.flat_offset as i64 + lo), cm, &v, &desc.shape)
            }
            // Published only when a caller asks for exports, which the
            // stream is not used for.
            Instr::Export { .. } => Some(()),
            Instr::Fused { spec } => self.group(&prog.fused[*spec as usize]),
            _ => None,
        }
    }

    /// The register `r` of the micro-ops, in the register file.
    fn reg(&self, r: usize) -> Addr {
        Addr::new(space::REGS, self.s.n_shared * BLOCK + r * SHORT)
    }

    /// A fused group over a small box: what [`super::short::run_group`] does
    /// for it. The shared values and the reads through a plan come first;
    /// then the micro-ops; then, for each piece of a run, the copies its
    /// inputs need, where they are, and the outputs no micro-op stores.
    fn group(&mut self, fs: &FusedSpec) -> Option<()> {
        let code = ShortCode::cached(fs)?;
        let kept = |i: &FusedInput| i.gather.as_deref().is_some_and(|g| g.invariant);
        if fs.pre.is_some()
            || !fs.skips.is_empty()
            || fs.inputs.iter().any(|i| i.index.is_some() || kept(i))
        {
            return None;
        }
        let g = &code.group;
        let n_in = self.s.n_in;
        let (shared0, regs0) = (n_in, n_in + self.s.n_shared);
        if regs0 + self.s.n_regs >= NO_DIRECT as usize || fs.outputs.len() >= NO_DIRECT as usize {
            return None;
        }
        // A shared value fills its block.
        let shared = |k: usize| Addr::new(space::REGS, k * BLOCK);
        for (k, o) in fs.scalars.iter().enumerate() {
            let v = self.scalar(o)?;
            self.moves(shared(k), 1, v, 0, BLOCK)?;
        }
        let mut whole = 0;
        let mut bases: SmallVec<[Addr; 8]> = SmallVec::new();
        for (i, inp) in fs.inputs.iter().enumerate() {
            let src = self.source(&inp.src)?;
            if inp.gather.as_deref().is_some_and(|g| g.whole) {
                let dst = Addr::new(space::WHOLE, whole);
                whole += fs.n_elems();
                self.read_positions(dst, src, g.whole[i].as_ref()?.list())?;
                bases.push(dst);
            } else {
                bases.push(src);
            }
        }
        if self.s.whole.len() < whole {
            self.s.whole.resize(whole, 0.0);
        }
        let outs: SmallVec<[Option<Addr>; 4]> = (fs.outputs.iter())
            .map(
                |&(_, slot)| match OutputAt::new(slot, self.lay.slot_off, self.lay.dy_home) {
                    OutputAt::Slab(off) => Some(Addr::new(space::SLAB, off)),
                    OutputAt::Derivative(off) => Some(Addr::new(space::DY, off)),
                    OutputAt::Unstored => None,
                },
            )
            .collect();
        let red = match (&fs.reduce, g.fold) {
            (Some(r), Some(k)) => {
                let acc = match OutputAt::new(r.out, self.lay.slot_off, self.lay.dy_home) {
                    OutputAt::Slab(off) => Addr::new(space::SLAB, off),
                    OutputAt::Derivative(off) => Addr::new(space::DY, off),
                    OutputAt::Unstored => return None,
                };
                if !super::fused::seeds_itself(fs) {
                    let init = self.literal(r.init);
                    self.moves(acc, 1, init, 0, r.n_inner)?;
                }
                Some((r, k, acc))
            }
            (None, _) => None,
            _ => return None,
        };
        self.open = None;
        // The operand table: a register, a shared value or an input.
        let n_regs = code.n_regs;
        let at = |k: u16| -> u64 {
            let k = k as usize;
            (if k < n_regs {
                regs0 + k
            } else if k < n_regs + fs.scalars.len() {
                shared0 + k - n_regs
            } else {
                k - n_regs - fs.scalars.len()
            }) as u64
        };
        let n_out = outs.len() as u64;
        let n_ops = code.ops.len() as u64;
        self.s.words.push(
            GROUP
                | u64::from(red.is_some()) << 8
                | (g.pieces.len() as u64) << 16
                | n_ops << 32
                | n_out << 52,
        );
        if n_ops >= 1 << 20 || n_out >= 1 << 12 || g.pieces.len() >= 1 << 16 {
            return None;
        }
        if let Some((r, k, acc)) = red {
            let n = if r.trail != 1 { r.trail } else { r.n_inner };
            let reg = regs0 + r.reg as usize;
            let k: FoldKernel = k;
            self.s.words.extend([
                k as usize as u64,
                acc.0,
                r.init.to_bits(),
                (n as u64) << 16 | reg as u64,
            ]);
        }
        for op in &code.ops {
            let direct = match op.direct {
                k if k != NONE && outs[k as usize].is_some() => u64::from(k),
                _ => NO_DIRECT,
            };
            let kernel: Kernel = op.kernel;
            self.s.words.extend([
                kernel as usize as u64,
                at(op.a)
                    | at(op.b) << FIELD
                    | at(op.c) << (2 * FIELD)
                    | (regs0 as u64 + u64::from(op.out)) << (3 * FIELD)
                    | direct << (4 * FIELD),
            ]);
        }
        let used = self.groups.get_or_insert_default();
        used.shared = used.shared.max(fs.scalars.len() as u32);
        used.regs = used.regs.max(n_regs as u32);
        for piece in &g.pieces {
            self.piece(fs, code, piece, &bases, &outs)?;
        }
        self.open = None;
        Some(())
    }

    /// One piece: a word with its length, its box offset and its numbers of
    /// copies before and after, the copies before, the inputs, where the
    /// outputs go, the copies after.
    fn piece(
        &mut self,
        fs: &FusedSpec,
        code: &ShortCode,
        piece: &short::Piece,
        bases: &[Addr],
        outs: &[Option<Addr>],
    ) -> Option<()> {
        let g = &code.group;
        let run = &g.runs[piece.run];
        let (done, len) = (piece.done, piece.len);
        let at = run.out_off as usize + done;
        let whole = len.is_multiple_of(BLOCK);
        let head = self.s.words.len();
        self.s.words.push(0);
        // Copies here are counted by the piece, not by an operation.
        let count = |e: &mut Self| {
            let n = e.open.take().map_or(0, |o| e.s.words.remove(o) >> 8);
            debug_assert!(n < 1 << 16);
            n
        };
        for (&i, planned) in g.loads.iter().zip(&piece.reads) {
            let i = i as usize;
            let inp = &fs.inputs[i];
            let dst = self.reg(inp.load_reg as usize);
            if inp.gather.is_some() {
                for (k, p) in runs_of(&planned.as_ref()?.list()) {
                    self.moves(dst.plus(k as i64), 1, bases[i].plus(p.0), p.1, p.2)?;
                }
            } else {
                let from = run.in_off[inp.shifted_ix? as usize];
                if from != GHOST_OFF {
                    let src = bases[i].plus(from + done as i64 * inp.elem_stride);
                    self.moves(dst, 1, src, inp.elem_stride, len)?;
                }
            }
        }
        let n_sc = fs.scalars.len();
        let mut ins: SmallVec<[u64; 8]> = SmallVec::new();
        for (i, how) in code.inputs.iter().enumerate() {
            let shifted = |s: u16| match run.in_off[s as usize] {
                GHOST_OFF => None,
                o => Some(bases[i].plus(o)),
            };
            let src = match *how {
                InputAt::Aligned => Some(bases[i].plus(at as i64)),
                InputAt::Shifted(s) => shifted(s).map(|p| p.plus(done as i64)),
                InputAt::Register(r) => {
                    ins.push(self.reg(r as usize).0);
                    continue;
                }
                InputAt::ShiftedRegister(s, r) => {
                    if shifted(s).is_some() {
                        ins.push(self.reg(r as usize).0);
                        continue;
                    }
                    None
                }
                InputAt::ShiftedOne(s) => {
                    ins.push(match shifted(s) {
                        Some(p) => {
                            let one = Addr::new(space::REGS, (n_sc + i) * BLOCK);
                            self.moves(one, 1, p, 0, BLOCK)?;
                            one.0 | SHARED
                        }
                        None => Addr::new(space::LITS, 0).0 | SHARED,
                    });
                    continue;
                }
            };
            ins.push(match src {
                Some(p) if whole => p.0,
                Some(p) => {
                    let pad = self.reg(self.s.n_regs + i);
                    self.moves(pad, 1, p, 1, len)?;
                    pad.0
                }
                // Outside its source: zero.
                None => Addr::new(space::LITS, 0).0 | SHARED,
            });
        }
        let before = count(self);
        self.s.words.extend(&ins);
        self.s
            .words
            .extend(outs.iter().map(|o| o.map_or(0, |o| o.plus(at as i64).0)));
        for (k, &(reg, _)) in fs.outputs.iter().enumerate() {
            if let Some(o) = outs[k]
                && (!whole || code.stored[k / 64] >> (k % 64) & 1 == 0)
            {
                let src = self.reg(reg as usize);
                self.moves(o.plus(at as i64), 1, src, 1, len)?;
            }
        }
        let after = count(self);
        if before >= 1 << 16 || after >= 1 << 12 || ins.len() >= 1 << 8 || at >= 1 << 16 {
            return None;
        }
        self.s.words[head] =
            len as u64 | (at as u64) << 8 | before << 24 | after << 40 | (ins.len() as u64) << 52;
        Some(())
    }
}

/// The arithmetic sequences of `at`: where each starts in it, and its first
/// position, step and length.
fn runs_of(at: &[u32]) -> Vec<(usize, (i64, i64, usize))> {
    let mut out = Vec::new();
    let mut k = 0;
    while k < at.len() {
        let step = |j: usize| Some(i64::from(*at.get(j + 1)?) - i64::from(at[j]));
        let (mut n, s) = (1, step(k));
        if s.is_some() {
            while step(k + n - 1) == s {
                n += 1;
            }
        }
        out.push((k, (i64::from(at[k]), s.unwrap_or(1), n)));
        k += n;
    }
    out
}

/// The current call's storage, by address space.
#[derive(Default)]
struct Bases(Vec<*mut f64>);

impl Bases {
    #[inline(always)]
    fn at(&self, a: u64) -> *mut f64 {
        debug_assert!(((a >> SPACE_SHIFT) as usize) < self.0.len());
        // SAFETY: an address is decoded with one of the spaces a call has.
        let b = unsafe { *self.0.get_unchecked((a >> SPACE_SHIFT) as usize) };
        b.wrapping_add((a & OFFSET) as usize)
    }
}

impl Stream {
    /// Run the span `span`.
    ///
    /// # Safety
    /// The span was decoded against `slab`'s layout and `env`'s program and
    /// mirror, every instruction before it has run, `dy` holds what the
    /// program writes, and this thread alone touches what the span writes.
    pub(super) unsafe fn run(&mut self, span: Span, env: &Env, slab: Slab, dy: &mut [f64]) {
        #[cfg(test)]
        {
            self.runs += 1;
            if let Some(starts) = &mut self.run_starts {
                starts.push(span.words.0);
            }
        }
        let mut file = None;
        let mut regs = std::ptr::null_mut();
        if let Some(used) = span.groups {
            let file = file.insert(super::regfile::RegFile::take(self.regs_len()));
            regs = file.as_mut_ptr();
            // The file is another loan in every run, so its entries are
            // written in every run.
            let (shared, of_regs) = self.tables.at[self.n_in..].split_at_mut(self.n_shared);
            for (k, at) in shared[..used.shared as usize].iter_mut().enumerate() {
                at.ptr = regs.wrapping_add(k * BLOCK);
            }
            let from = regs.wrapping_add(self.n_shared * BLOCK);
            for (r, at) in of_regs[..used.regs as usize].iter_mut().enumerate() {
                *at = At {
                    ptr: from.wrapping_add(r * SHORT),
                    step: BLOCK,
                };
            }
        }
        let time = env.t;
        let bases = &mut self.tables.bases;
        bases.0[..space::FIRST_FREE as usize].copy_from_slice(&[
            slab.at(0),
            env.state.as_ptr().cast_mut(),
            env.state_rm.as_ptr().cast_mut(),
            env.params.as_ptr().cast_mut(),
            dy.as_mut_ptr(),
            self.whole.as_mut_ptr(),
            regs,
            (&raw const time).cast_mut(),
            self.lits.as_ptr().cast_mut(),
        ]);
        let words = &self.words[span.words.0 as usize..span.words.1 as usize];
        let table = &mut self.tables.at[..];
        #[cfg(target_arch = "x86_64")]
        if super::simd_level() != super::SimdLevel::Generic {
            // SAFETY: the level says the processor has AVX2; the rest is
            // the caller's contract.
            unsafe { run_words_avx2(words, bases, table, self.n_in) };
            return;
        }
        // SAFETY: the caller's contract.
        unsafe { run_words(words, bases, table, self.n_in) };
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn run_words_avx2(words: &[u64], bases: &Bases, table: &mut [At], n_in: usize) {
    unsafe { run_words(words, bases, table, n_in) }
}

/// Copies from this length on are calls.
const LONG: usize = 64;

/// The `n` moves at `w`.
#[inline(always)]
unsafe fn run_moves(mut w: *const u64, n: usize, bases: &Bases) -> *const u64 {
    let half = 1isize << (STEP_BITS - 1);
    let mask = (1u64 << STEP_BITS) - 1;
    // SAFETY: `n` moves of three words lie at `w`, and each names elements
    // of its spaces.
    unsafe {
        for _ in 0..n {
            let (dst, src, how) = (bases.at(*w), bases.at(*w.add(1)), *w.add(2));
            w = w.add(3);
            let len = (how & ((1 << LEN_BITS) - 1)) as usize;
            let steps = how >> LEN_BITS;
            const UNIT: u64 = (1 << (STEP_BITS - 1)) + 1;
            if steps == UNIT | UNIT << STEP_BITS {
                if len == 1 {
                    *dst = *src;
                } else if len >= LONG {
                    std::ptr::copy(src, dst, len);
                } else {
                    copy_run(src, dst, len);
                }
            } else if steps == UNIT | (UNIT - 1) << STEP_BITS {
                let v = *src;
                if len == BLOCK {
                    dst.cast::<[f64; BLOCK]>().write([v; BLOCK]);
                } else {
                    for k in 0..len {
                        *dst.add(k) = v;
                    }
                }
            } else {
                let d = (steps & mask) as isize - half;
                let s = (steps >> STEP_BITS & mask) as isize - half;
                for k in 0..len as isize {
                    *dst.offset(k * d) = *src.offset(k * s);
                }
            }
        }
    }
    w
}

/// Run `words`, whole operations of a stream.
///
/// # Safety
/// As for [`Stream::run`], with `bases` this call's storage and `table` its
/// operand table, whose first `n_in` entries are free.
#[inline(always)]
unsafe fn run_words(words: &[u64], bases: &Bases, table: &mut [At], n_in: usize) {
    let mut w = words.as_ptr();
    let end = w.wrapping_add(words.len());
    // SAFETY (all of the loop): the encoder wrote what is read here, word
    // for word, with addresses of elements the instructions read and write.
    unsafe {
        while w < end {
            let head = *w;
            w = w.add(1);
            match head & 0xff {
                MOVES => w = run_moves(w, (head >> 8) as usize, bases),
                code @ (READ_LIST | WRITE_LIST) => {
                    let n = (head >> 8) as usize;
                    let (dst, src) = (bases.at(*w), bases.at(*w.add(1)));
                    w = w.add(2);
                    for k in 0..n {
                        let p = (*w.add(k / 2) >> (k % 2 * 32)) as u32 as usize;
                        if code == READ_LIST {
                            *dst.add(k) = *src.add(p);
                        } else {
                            *dst.add(p) = *src.add(k);
                        }
                    }
                    w = w.add(n.div_ceil(2));
                }
                _ => w = run_group(w, head, bases, table, n_in),
            }
        }
    }
}

#[inline(always)]
unsafe fn run_group(
    mut w: *const u64,
    head: u64,
    bases: &Bases,
    table: &mut [At],
    n_in: usize,
) -> *const u64 {
    #[cfg(test)]
    short::note_group();
    let n_pieces = (head >> 16 & 0xffff) as usize;
    let n_ops = (head >> 32 & 0xf_ffff) as usize;
    let n_out = (head >> 52) as usize;
    let table = table.as_mut_ptr();
    // SAFETY: as for `run_words`; the kernels are the function pointers the
    // encoder wrote, and every entry of the table a micro-op names holds the
    // piece's blocks.
    unsafe {
        let red = (head >> 8 & 1 != 0).then(|| {
            let k: FoldKernel = std::mem::transmute(*w as usize as *const ());
            let r = (k, bases.at(*w.add(1)), f64::from_bits(*w.add(2)), *w.add(3));
            w = w.add(4);
            r
        });
        let ops = w;
        w = w.add(2 * n_ops);
        for _ in 0..n_pieces {
            let p = *w;
            let len = (p & 0xff) as usize;
            w = run_moves(w.add(1), (p >> 24 & 0xffff) as usize, bases);
            let k_in = (p >> 52 & 0xff) as usize;
            debug_assert!(k_in <= n_in);
            for i in 0..k_in {
                let a = *w.add(i);
                *table.add(i) = At {
                    ptr: bases.at(a & !SHARED),
                    step: if a & SHARED == 0 { BLOCK } else { 0 },
                };
            }
            let outs = w.add(k_in);
            w = outs.add(n_out);
            let whole = len.is_multiple_of(BLOCK);
            for j in 0..n_ops {
                let kernel: Kernel = std::mem::transmute(*ops.add(2 * j) as usize as *const ());
                let f = *ops.add(2 * j + 1);
                let at = |k: u32| &*table.add((f >> (k * FIELD) & FIELD_MASK) as usize);
                let direct = f >> (4 * FIELD) & FIELD_MASK;
                let dst = if direct != NO_DIRECT && whole {
                    bases.at(*outs.add(direct as usize))
                } else {
                    at(3).ptr.cast_mut()
                };
                kernel(dst, len, at(0), at(1), at(2));
            }
            w = run_moves(w, (p >> 40 & 0xfff) as usize, bases);
            if let Some((fold, acc, init, how)) = red {
                let v = (*table.add((how & 0xffff) as usize)).ptr;
                fold(
                    acc,
                    (how >> 16) as usize,
                    (p >> 8 & 0xffff) as usize,
                    init,
                    v,
                    len,
                );
            }
        }
    }
    w
}

#[cfg(test)]
mod tests {
    use super::super::{CallInputs, ForcingView, TapeCtx, ZeroDy, run_tape_inputs};
    use super::*;
    use crate::simulate_array::tape::{taped, test_support::*};
    use serde_json::json;
    use std::collections::{HashMap, HashSet};

    fn program() -> TapeProgram {
        let u = ix("u", vec![json!("i")]);
        let mut rhs = plus(op("*", vec![u.clone(), u]), json!(2.5));
        for k in 0..8 {
            let values: [f64; 13] = std::array::from_fn(|i| (i + k) as f64);
            rhs = plus(rhs, idx(lit(&values), &[json!("i")]));
        }
        let compiled = compile(doc(
            json!({"u": {"type": "unknown", "shape": ["i"]}}),
            vec![d_eq("u", 13, rhs)],
        ));
        taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0
    }

    #[test]
    fn warm_span_refreshes_each_groups_operands() {
        use super::super::regfile::RegFile;

        // Different lengths keep the two expressions in separate fused groups.
        let u = ix("u", vec![json!("i")]);
        let v = ix("v", vec![json!("j")]);
        let a = plus(op("*", vec![u, json!(2.5)]), json!(3.5));
        let b = plus(op("sin", vec![v.clone()]), op("cos", vec![v]));
        let compiled = compile(doc(
            json!({
                "u": {"type": "unknown", "shape": ["i"]},
                "v": {"type": "unknown", "shape": ["j"]}
            }),
            vec![
                d_eq("u", 13, a),
                d_eq_over("v", &["j"], json!({"j": [1, 17]}), b),
            ],
        ));
        let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
        let counts: Vec<_> = prog
            .instrs
            .iter()
            .filter_map(|ins| {
                let Instr::Fused { spec } = ins else {
                    return None;
                };
                let fs = &prog.fused[*spec as usize];
                Some((fs.scalars.len(), ShortCode::cached(fs).unwrap().n_regs))
            })
            .collect();
        assert_eq!(counts.len(), 2, "{counts:?}");
        let (shared, regs) = (counts[0].0, counts[1].1);
        assert!(shared > counts[1].0 && regs > counts[0].1, "{counts:?}");

        let mut ctx = TapeCtx::new(prog.into());
        let inputs = CallInputs {
            state: &[1.5; 30],
            params: &[],
            forcing: ForcingView::Map(&HashMap::new()),
            forcing_epoch: None,
            t: 0.0,
            declared: &HashSet::new(),
        };
        let mut dy = [0.0; 30];
        let mut loans = Vec::new();
        for _ in 0..2 {
            run_tape_inputs(&mut ctx, &inputs, &mut dy, ZeroDy::Unwritten);
            let s = &ctx.exec.stream;
            let Entry::Span(span) = s.at[0] else {
                panic!("expected a stream span")
            };
            assert_eq!(span.end, s.at.len());
            let used = span.groups.unwrap();
            assert_eq!((used.shared as usize, used.regs as usize), (shared, regs));

            // Take back the file just returned and keep it out of the next run.
            let file = RegFile::take(s.regs_len());
            let base = file.as_ptr();
            for k in 0..shared {
                assert_eq!(s.tables.at[s.n_in + k].ptr, base.wrapping_add(k * BLOCK));
            }
            for r in 0..regs {
                assert_eq!(
                    s.tables.at[s.n_in + s.n_shared + r].ptr,
                    base.wrapping_add(s.n_shared * BLOCK + r * SHORT)
                );
            }
            loans.push(file);
        }
    }

    #[test]
    fn warm_spans_follow_the_layout() {
        let mut ctx = TapeCtx::new(program().into());
        let inputs = CallInputs {
            state: &[1.5; 13],
            params: &[],
            forcing: ForcingView::Map(&HashMap::new()),
            forcing_epoch: None,
            t: 0.0,
            declared: &HashSet::new(),
        };
        let run = |ctx: &mut TapeCtx| {
            let mut dy = [f64::NAN; 13];
            ctx.exec.stream.runs = 0;
            run_tape_inputs(ctx, &inputs, &mut dy, ZeroDy::Unwritten);
            assert_eq!(dy, std::array::from_fn(|i| 32.75 + 8.0 * i as f64));
            ctx.exec.stream.runs
        };
        for _ in 0..2 {
            assert!(run(&mut ctx) > 0);
            let s = &mut ctx.exec.stream;
            assert!(s.n_regs > 0);
            assert!(s.tables.bases.0.len() > 16);
            let words = s.words.len();
            let bases = s.tables.bases.0.as_ptr();
            // A new loan must rebuild the register entries even at the same address.
            s.tables.at.last_mut().unwrap().step = 0;
            assert!(run(&mut ctx) > 0);
            let s = &ctx.exec.stream;
            assert_eq!(s.words.len(), words);
            assert_eq!(s.tables.bases.0.as_ptr(), bases);
            assert_eq!(s.tables.at.last().unwrap().step, BLOCK);

            // Move the slab slots and advance the generation as a call plan does.
            ctx.exec.slab.push(0.0);
            for off in &mut ctx.exec.slot_off {
                if *off != usize::MAX {
                    *off += 1;
                }
            }
            ctx.exec.layout += 1;
        }
    }

    #[test]
    fn a_branch_first_taken_later_is_decoded_already() {
        let u = || ix("u", vec![json!("i")]);
        let values: [f64; 13] = std::array::from_fn(|i| i as f64);
        let when = op(">", vec![ix("u", vec![json!(1)]), json!(0.0)]);
        let read = idx(lit(&values), &[json!("i")]);
        let rhs = op(
            "ifelse",
            vec![
                when,
                op("*", vec![op("sin", vec![u()]), json!(3.0)]),
                plus(op("*", vec![op("cos", vec![u()]), json!(2.0)]), read),
            ],
        );
        let compiled = compile(doc(
            json!({"u": {"type": "unknown", "shape": ["i"]}}),
            vec![d_eq("u", 13, rhs)],
        ));
        let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
        let false_arm = prog
            .instrs
            .iter()
            .enumerate()
            .find_map(|(pc, ins)| match ins {
                Instr::JmpIfZero {
                    n_true, n_false, ..
                } => {
                    let start = pc + 1 + *n_true as usize;
                    Some(start..start + *n_false as usize)
                }
                _ => None,
            })
            .expect("a JmpIfZero was emitted");
        let mut ctx = TapeCtx::new(prog.into());
        let run = |ctx: &mut TapeCtx, u: f64| {
            let inputs = CallInputs {
                state: &[u; 13],
                params: &[],
                forcing: ForcingView::Map(&HashMap::new()),
                forcing_epoch: None,
                t: 0.0,
                declared: &HashSet::new(),
            };
            let mut dy = [f64::NAN; 13];
            run_tape_inputs(ctx, &inputs, &mut dy, ZeroDy::Unwritten);
            dy
        };
        assert_eq!(run(&mut ctx, 1.5), [1.5f64.sin() * 3.0; 13]);
        let s = &mut ctx.exec.stream;
        assert!(s.runs > 0);
        let words = s.words.len();
        let false_start = s.at[false_arm]
            .iter()
            .find_map(|entry| match entry {
                Entry::Span(span) => Some(span.words.0),
                Entry::None => None,
            })
            .expect("the first call decoded a span in the false arm");

        s.run_starts = Some(Vec::new());
        let dy = run(&mut ctx, -1.5);
        assert_eq!(dy, values.map(|v| (-1.5f64).cos() * 2.0 + v));
        let s = &ctx.exec.stream;
        assert!(s.run_starts.as_ref().unwrap().contains(&false_start));
        assert_eq!(
            s.words.len(),
            words,
            "nothing is decoded after the first call"
        );
    }

    #[test]
    fn spans_end_with_the_part_a_call_runs() {
        let u = || ix("u", vec![json!("i")]);
        let only_read = op("*", vec![op("sin", vec![u()]), json!(3.0)]);
        let compiled = compile(doc(
            json!({
                "u": {"type": "unknown", "shape": ["i"]},
                "o": {"type": "unknown", "shape": ["i"]}
            }),
            vec![
                json!({"lhs": "o", "rhs": {"op": "faq", "output_idx": ["i"],
                    "ranges": {"i": [1, 13]}, "args": [], "expr": only_read}}),
                d_eq("u", 13, plus(op("*", vec![u(), json!(2.5)]), json!(3.5))),
            ],
        ));
        let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
        let section = prog.section_range(Cadence::Continuous);
        let end = section.start + prog.n_rhs as usize;
        assert!(end < section.end, "nothing follows the part a call runs");

        let mut ctx = TapeCtx::new(prog.into());
        let inputs = CallInputs {
            state: &[1.5; 13],
            params: &[],
            forcing: ForcingView::Map(&HashMap::new()),
            forcing_epoch: None,
            t: 0.0,
            declared: &HashSet::new(),
        };
        let mut dy = [0.0; 13];
        run_tape_inputs(&mut ctx, &inputs, &mut dy, ZeroDy::Unwritten);
        assert_eq!(dy, [7.25; 13]);
        // The spans follow one another up to the last instruction of the
        // call and none reaches past it.
        let s = &ctx.exec.stream;
        let mut pc = section.start;
        while pc < end {
            let Entry::Span(span) = s.at[pc] else {
                panic!("instruction {pc} of {end} is in no span")
            };
            assert!(span.end <= end, "a span {pc}..{} passes {end}", span.end);
            pc = span.end;
        }
    }

    #[test]
    fn bounded_payloads_and_append_only_literals() {
        let prog = program();
        let mut s = Stream::default();
        s.begin(&prog);
        let prep = prog.prepared();
        let lay = Layout {
            slot_off: &prep.slot_off,
            mirror: &[NOT_MIRRORED],
            dy_home: &prep.dy.home_quiet,
        };
        let count = (space::MOST - space::FIRST_FREE + 1) as u32;
        // Leave one space for a group that needs eight. Its first payload
        // must not occupy the last space when the second is refused.
        let pc = prog
            .instrs
            .iter()
            .position(|ins| matches!(ins, Instr::Fused { .. }))
            .unwrap();
        s.consts.extend(1000..1000 + count - 1);
        assert!(s.build(&prog, prep, &lay, pc).is_none());
        assert_eq!(s.consts.len(), count as usize - 1);
        assert_eq!(s.lits.len(), BLOCK);
        s.consts.clear();
        assert!(s.build(&prog, prep, &lay, pc).is_some());
        assert_eq!(s.consts.len(), 8);
        s.clear();
        let mut e = Encoder {
            s: &mut s,
            prog: &prog,
            prep,
            lay: &lay,
            open: None,
            groups: None,
        };
        for d in 0..count * 2 {
            assert_eq!(e.constant(d).is_some(), d < count);
        }
        assert_eq!(e.s.consts.len(), count as usize);
        assert!(e.constant(0).is_some());
        for (k, v) in [0.0, -0.0, 1.5, 1.5].into_iter().enumerate() {
            assert_eq!(e.literal(v).0 & OFFSET, (BLOCK + k) as u64);
            assert_eq!(e.s.lits[BLOCK + k].to_bits(), v.to_bits());
        }
    }
}
