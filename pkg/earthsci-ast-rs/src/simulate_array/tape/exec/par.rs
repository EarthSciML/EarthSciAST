//! Threading inside one right-hand-side call (native targets only; the wasm
//! build compiles none of this and runs every instruction serially).
//!
//! A call borrows the immutable program and its own executor state, so it can
//! fork-join across the threads of [`super::pool`] and return before anything
//! it borrowed goes away. Nothing crosses calls: the solve's closures stay on
//! one thread.
//!
//! What splits is chosen so that a threaded call is bit-identical to the
//! serial one. Every split divides INDEPENDENT output elements between
//! workers, and each element is computed by the same kernels in the same
//! order as on the serial path; no fold (an absorbed reduction's per-cell
//! fold, a scan, a `Reduce`) is ever divided. Work below a floor stays on the
//! calling thread, so a small call pays nothing for the threading.
//!
//! The solve executor uses the size of the current Rayon pool, or the
//! process default outside a pool. The default is `RAYON_NUM_THREADS` when
//! set and otherwise the machine's available parallelism, read once per
//! process. Reading `rayon::current_num_threads` outside a pool would start
//! Rayon's global pool alongside [`super::pool`]'s workers, which do the
//! actual work. A program's workspace runs serially unless its caller opts
//! in to threads (API_SPEC §5.8, "No internal threads"). An opted-in
//! workspace uses its requested budget capped by the process default,
//! independently of the caller's Rayon pool.
//!
//! A call of a compiled function runs its body on the thread that runs the
//! call. When that thread is the calling one, outside any fork (a call the
//! instruction loop or a plan's one-thread phase runs), the body splits its
//! large instructions as a call's own would, at a width set by the body's
//! work over all its frames ([`body_ways`]); a call that is one task of a
//! fork runs its body whole, since the other threads are busy with the
//! fork's other tasks.
//!
//! Every width is graded: an instruction too small to give each of the
//! call's workers its floor of elements (or of work) splits across as many
//! workers as do get it, not across none. Where the old all-or-nothing rule
//! split, it split across every worker, and the graded rule gives the same
//! width, so instructions over one box are cut at the same places as before
//! (see [`call_ways`]); only the instructions that rule ran whole now split
//! narrower. Instructions over one box of a given size still share one
//! width, since the width depends only on the box and the call's width.

use super::fused::{
    Group, PAD_BYTES, RunCursor, Window, fill_whole, group_regs_len, n_scans, n_shifted,
    run_fused_window, run_pre_tiled, seeds_itself,
};
use super::pool;
use super::resolve::{Rv, rm_strides};
use super::*;

/// Estimated element-operations per worker a call's continuous section must
/// have before the call splits.
const MIN_WORK_PER_WORKER: usize = 1 << 14;

/// Elements each worker must get for one instruction to split.
const MIN_ELEMS_PER_WORKER: usize = 1024;

/// Output elements per region each assembly share must get to amortize
/// resolving and visiting that region.
const ASSEMBLY_ELEMS_PER_PART: usize = 16;

/// Accumulator cells each worker of a split reduction must own at least.
const REDUCE_CELLS_PER_WORKER: usize = 64;

/// [`REDUCE_CELLS_PER_WORKER`], or 1 while a test forces splits.
fn reduce_cells_floor() -> usize {
    #[cfg(test)]
    if FORCE.with(std::cell::Cell::get).is_some() {
        return 1;
    }
    REDUCE_CELLS_PER_WORKER
}

/// Elements per cache line: window boundaries fall on cache-line boundaries
/// of the output they are cut for (see [`share_at`]), so two workers never
/// write the same line of it.
const ALIGN: usize = 8;

/// The split width of one call: how many workers every large instruction of
/// the call is divided between (1 = the call runs serially). One width per
/// call, not per instruction, so instructions over the same box cut it at the
/// same places and each worker keeps re-reading the part of it that it wrote
/// (already in its own cache) instead of pulling lines from another core.
///
/// `threads` is the call's thread budget ([`thread_budget`], capped by its
/// execution context).
pub(super) fn call_ways(call_work: usize, threads: usize) -> usize {
    #[cfg(test)]
    if let Some(w) = FORCE.with(std::cell::Cell::get) {
        return w;
    }
    if threads <= 1 {
        return 1;
    }
    threads.min(call_work / MIN_WORK_PER_WORKER).max(1)
}

/// The split width of one execution of a function body whose continuous
/// section is `work` element-operations a frame, over `frames` frames, on a
/// thread allowed `ways` workers (1: the body runs whole). As
/// [`call_ways`]: enough work for every worker, else fewer workers.
pub(super) fn body_ways(work: usize, frames: usize, ways: usize) -> usize {
    if ways <= 1 {
        return 1;
    }
    #[cfg(test)]
    if FORCE.with(std::cell::Cell::get).is_some() {
        return ways;
    }
    ways.min(work.saturating_mul(frames) / MIN_WORK_PER_WORKER)
        .max(1)
}

/// The threads a call may split across: the caller's thread budget (see the
/// module docs), or the forced width while a test forces splits.
pub(super) fn thread_budget() -> usize {
    #[cfg(test)]
    if let Some(w) = FORCE.with(std::cell::Cell::get) {
        return w;
    }
    rayon_threads()
}

/// The caller's thread budget: its rayon pool's size inside one, else the
/// process default.
fn rayon_threads() -> usize {
    if rayon::current_thread_index().is_some() {
        rayon::current_num_threads()
    } else {
        default_threads()
    }
}

/// `RAYON_NUM_THREADS` when it is a positive integer (the size rayon itself
/// would give its global pool), else the available parallelism.
pub(super) fn default_threads() -> usize {
    static DEFAULT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *DEFAULT.get_or_init(|| {
        std::env::var("RAYON_NUM_THREADS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
    })
}

/// Whether a test is forcing this thread's calls to split.
pub(super) fn forced() -> bool {
    #[cfg(test)]
    {
        FORCE.with(std::cell::Cell::get).is_some()
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// The workers an instruction over `n` independent elements splits across
/// under call width `ways`: as many as get [`MIN_ELEMS_PER_WORKER`]
/// elements each, at most `ways` (1: it runs whole).
pub(super) fn ways_for(n: usize, ways: usize) -> usize {
    #[cfg(test)]
    if FORCE.with(std::cell::Cell::get).is_some() {
        return ways.min(n).max(1);
    }
    at_most(ways, n / MIN_ELEMS_PER_WORKER)
}

/// `fit` workers, but at most `ways` and at least 1: the graded width of
/// an instruction whose floors `fit` workers meet (see the module docs).
fn at_most(ways: usize, fit: usize) -> usize {
    ways.min(fit).max(1)
}

/// The workers a scan along the leading axis of `elems` elements in `lanes`
/// lanes splits across under call width `ways`: as many as each get whole
/// cache lines of lanes and enough elements, at most `ways`.
pub(super) fn lane_split_ways(lanes: usize, elems: usize, ways: usize) -> usize {
    if ways <= 1 {
        return 1;
    }
    let w = at_most(ways, lanes / reduce_cells_floor());
    if w > 1 { ways_for(elems, w) } else { 1 }
}

/// Lanes each worker of a split lane program must get.
const MIN_LANES_PER_WORKER: usize = 32;

/// The workers a lane program of `lanes` lanes, each `cost` operations,
/// splits across under call width `ways`: as many as each get enough lanes
/// and enough work, at most `ways`. A lane is a whole scalar program, so a
/// few hundred lanes are already a large split.
pub(super) fn lane_ways(lanes: usize, cost: usize, ways: usize) -> usize {
    #[cfg(test)]
    if FORCE.with(std::cell::Cell::get).is_some() {
        return ways.min(lanes).max(1);
    }
    if ways <= 1 {
        return 1;
    }
    at_most(
        ways,
        (lanes / MIN_LANES_PER_WORKER).min(lanes.saturating_mul(cost) / MIN_WORK_PER_WORKER),
    )
}

/// The operations of one lane of `ls`: its micro-ops, input gathers and
/// writes.
pub(super) fn lane_cost(ls: &LaneSpec) -> usize {
    ls.micro.len() + ls.inputs.len() + ls.writes.len()
}

/// The estimated element-operations of one call's continuous section, the
/// part every steady call runs (see [`call_ways`]).
pub(in crate::simulate_array::tape) fn program_work(prog: &TapeProgram) -> usize {
    let start = (prog.n_const + prog.n_segment) as usize;
    let mut work: usize = prog
        .state_vars
        .iter()
        .map(|sv| sv.shape.iter().product::<usize>())
        .sum();
    for ins in &prog.instrs[start..] {
        work = work.saturating_add(instr_work(prog, ins));
    }
    work
}

/// The estimated element-operations of one instruction (0 for those that
/// move control or a few scalars).
pub(super) fn instr_work(prog: &TapeProgram, ins: &Instr) -> usize {
    match ins {
        // The whole function program's work, once per call (computed once
        // per function program).
        Instr::Call { call, .. } => {
            prog.funcs[prog.tables.calls[*call as usize].func as usize]
                .prepared()
                .work
        }
        Instr::Fused { spec } => {
            let fs = &prog.fused[*spec as usize];
            let pre = fs.pre.as_ref().map_or(0, |p| p.rows * p.n_inner);
            fs.shape
                .iter()
                .product::<usize>()
                .saturating_mul(fused_cost(fs))
                .saturating_add(pre)
        }
        Instr::DyWrite { write } => {
            prog.tables.slots[prog.tables.dy_writes[*write as usize].slot as usize].elems()
        }
        Instr::Bin { out, .. }
        | Instr::Un { out, .. }
        | Instr::Neg { out, .. }
        | Instr::Select { out, .. }
        | Instr::Gather { out, .. }
        | Instr::Copy { out, .. }
        | Instr::IndexGather { out, .. }
        | Instr::TableGather { out, .. }
        | Instr::DataGather { out, .. }
        | Instr::Scan { out, .. } => prog.tables.slots[*out as usize].elems(),
        Instr::Reduce { src_shape, .. } => src_shape.iter().product(),
        // Per element, a bisection of the window or a pass over it.
        Instr::Count { n, sorted, out, .. } => {
            let per = if *sorted && *n as usize > super::kernels::COUNT_SCAN_MAX {
                (usize::BITS - (*n as usize).leading_zeros()) as usize
            } else {
                *n as usize
            };
            prog.tables.slots[*out as usize]
                .elems()
                .saturating_mul(per.max(1))
        }
        Instr::Lanes { spec } => {
            let ls = &prog.lanes[*spec as usize];
            (ls.lanes as usize).saturating_mul(lane_cost(ls) + 1)
        }
        _ => 0,
    }
}

/// Operations per element of a fused group: its micro-ops, strided loads and
/// stores.
pub(super) fn fused_cost(fs: &FusedSpec) -> usize {
    let loads = fs
        .inputs
        .iter()
        .filter(|i| i.load_reg != GroupIx::MAX)
        .count();
    fs.micro.len() + fs.outputs.len() + loads + 1
}

/// How many workers `ins` (an instruction `interp::shares` admits) splits
/// across under call width `ways` (1: it runs whole). The one choice both
/// the instruction loop and a call plan make.
pub(super) fn split_width(prog: &TapeProgram, ins: &Instr, ways: usize) -> usize {
    match ins {
        Instr::Fused { spec } => split_ways(&prog.fused[*spec as usize], ways),
        Instr::Assemble { table, out } => {
            let d = &prog.tables.slots[*out as usize];
            let parts = prog.tables.assemblies[*table as usize].parts.len();
            // Each share resolves and walks every part. Budget the repeated
            // region setup as well as the elements that a share writes.
            let part_floor = parts.saturating_mul(ASSEMBLY_ELEMS_PER_PART).max(1);
            if d.shape.is_empty() {
                1
            } else {
                let elems = d.elems();
                ways_for(elems, ways).min((elems / part_floor).max(1))
            }
        }
        // A scan along the leading axis splits by its lanes.
        Instr::Scan {
            axis: 0, src_shape, ..
        } => {
            let lanes: usize = src_shape.iter().skip(1).product();
            if src_shape.len() < 2 {
                1
            } else {
                lane_split_ways(lanes, src_shape.iter().product(), ways)
            }
        }
        Instr::Gather { out, .. } | Instr::Reduce { out, .. } => {
            let d = &prog.tables.slots[*out as usize];
            if d.scalar {
                1
            } else {
                ways_for(d.elems(), ways)
            }
        }
        Instr::Copy { out, .. } => {
            let d = &prog.tables.slots[*out as usize];
            if d.scalar {
                1
            } else {
                copy_ways(ways, &rm_strides(&d.shape), &d.shape)
            }
        }
        Instr::DyWrite { write } => {
            let w = &prog.tables.dy_writes[*write as usize];
            if w.scatter.is_some() || w.scalar_flat.is_some() {
                1
            } else {
                let sv = &prog.state_vars[w.var as usize];
                let shape = &prog.tables.slots[w.slot as usize].shape;
                copy_ways(ways, &dy_strides(prog, &sv.shape), shape)
            }
        }
        _ => 1,
    }
}

/// How many workers a fused group splits across under call width `ways`:
/// over its elements, or over its absorbed reduction's output cells (each
/// folded whole by one worker, so every fold keeps its order).
///
/// A group with an absorbed scan carries the scan's running value along each
/// row, so it splits only at row starts (where the scan restarts), and not
/// at all when it also folds a reduction.
pub(in crate::simulate_array::tape) fn split_ways(fs: &FusedSpec, ways: usize) -> usize {
    if ways <= 1 {
        return 1;
    }
    let n: usize = fs.shape.iter().product();
    let by_work = |n: usize| fused_ways(n, || fused_cost(fs), ways);
    // A pre-reduction splits only when every worker gets at least one whole
    // range of columns: below that the fork costs more than it saves.
    if let Some(p) = &fs.pre {
        if forced() {
            return by_work(n + p.rows * p.n_inner);
        }
        let w = at_most(ways, p.n_inner / super::fused::pre_cols(p.rows));
        return if w > 1 {
            fused_ways(n + p.rows * p.n_inner, || fused_cost(fs), w)
        } else {
            1
        };
    }
    // Scans along the leading axis restart once, at the box's first row, so
    // each inner position (a column) is a lane of its own: the split takes
    // whole columns, as a reduction's does, and every lane keeps its order.
    if let Some(cols) = leading_scan_cols(fs) {
        let w = at_most(ways, cols / reduce_cells_floor());
        return if w > 1 {
            fused_ways(n, || fused_cost(fs), w)
        } else {
            1
        };
    }
    match (&fs.reduce, scan_row(fs)) {
        (Some(_), Some(_)) => 1,
        // Trailing folds write disjoint runs of output cells. Limit the
        // width to one worker per cache line of cells and count all terms
        // when deciding whether the work is worth splitting.
        (Some(r), None) if r.trail != 1 => {
            let cells_per_worker = if forced() { 1 } else { ALIGN };
            let max_ways = (r.n_inner / cells_per_worker).max(1);
            fused_ways(n, || fused_cost(fs), ways.min(max_ways))
        }
        // Every worker folds whole cells, so the split needs only enough
        // cells per worker to own whole cache lines, while the work is all
        // of the group's elements.
        (Some(r), None) => {
            let w = at_most(ways, r.n_inner / reduce_cells_floor());
            if w > 1 {
                fused_ways(n, || fused_cost(fs), w)
            } else {
                1
            }
        }
        (None, Some(row)) => {
            let w = at_most(ways, n / row);
            if w > 1 {
                fused_ways(n, || fused_cost(fs), w)
            } else {
                1
            }
        }
        (None, None) => by_work(n),
    }
}

/// Elements each worker of a split fused group must get: a few chunks'
/// worth of cache lines, so the window cuts stay small against the windows.
const MIN_FUSED_ELEMS_PER_WORKER: usize = 64;

/// The workers a fused group of `n` elements, `cost` operations each, splits
/// across under call width `ways`: the more of what [`ways_for`] gives its
/// elements and of how many workers each still get
/// [`MIN_FUSED_ELEMS_PER_WORKER`] elements and [`MIN_WORK_PER_WORKER`]
/// operations, at most `ways`. So a cheap group over many elements splits as
/// before (every large pass of a call cut the same way, see [`call_ways`]),
/// and an expensive group over fewer elements, a mechanism over a thousand
/// cells, splits too.
pub(super) fn fused_ways(n: usize, cost: impl Fn() -> usize, ways: usize) -> usize {
    #[cfg(test)]
    if FORCE.with(std::cell::Cell::get).is_some() {
        return ways.min(n).max(1);
    }
    if ways <= 1 {
        return 1;
    }
    let by_elems = ways_for(n, ways);
    if by_elems == ways {
        return ways;
    }
    let by_work =
        (n / MIN_FUSED_ELEMS_PER_WORKER).min(n.saturating_mul(cost()) / MIN_WORK_PER_WORKER);
    at_most(ways, by_elems.max(by_work))
}

/// The inner positions of a group whose every absorbed scan runs along the
/// box's leading axis (one restart, at flat offset 0, every inner position a
/// lane) over the same lanes, and whose absorbed reduction, if any, folds
/// into those same positions: the period a split by columns cuts at. `None`
/// otherwise.
pub(super) fn leading_scan_cols(fs: &FusedSpec) -> Option<usize> {
    let n: usize = fs.shape.iter().product();
    let mut cols = None;
    for m in &fs.micro {
        if let MicroOp::Scan { row, post, .. } = m {
            let (row, post) = (*row as usize, *post as usize);
            if row * post != n || cols.is_some_and(|c| c != post) {
                return None;
            }
            cols = Some(post);
        }
    }
    let cols = cols?;
    if fs.pre.is_some() || fs.reduce.as_ref().is_some_and(|r| r.n_inner != cols) {
        return None;
    }
    Some(cols)
}

/// The flat period a group's absorbed scans restart at, `row * post` (every
/// lane at its first step; the least common multiple when several differ),
/// or `None` without a scan.
fn scan_row(fs: &FusedSpec) -> Option<usize> {
    fn gcd(a: usize, b: usize) -> usize {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    fs.micro
        .iter()
        .filter_map(|m| match m {
            MicroOp::Scan { row, post, .. } => Some((*row as usize * *post as usize).max(1)),
            _ => None,
        })
        .reduce(|a, b| a / gcd(a, b) * b)
}

/// [`super::kernels::copy_strided`], split across the pool under call width
/// `call` when the box is large (pure data movement, so any split is exact).
/// It splits the axis with the largest destination stride, so each worker
/// writes whole cache lines of its own and none are shared.
///
/// # Safety
/// As for `copy_strided`.
pub(super) unsafe fn copy_strided(
    call: usize,
    dst: *mut f64,
    dstr: &[i64],
    src: *const f64,
    sstr: &[i64],
    shape: &[usize],
) {
    let ways = copy_ways(call, dstr, shape);
    if ways <= 1 {
        unsafe { super::kernels::copy_strided(dst, dstr, src, sstr, shape) };
        return;
    }
    let (dp, sp) = (SendPtr(dst), SendPtr(src as *mut f64));
    pool::run(ways, &move |w| {
        let (dp, sp) = (dp, sp);
        unsafe { copy_strided_share(ways, w, dp.0, dstr, sp.0, sstr, shape) };
    });
}

/// The axis [`copy_strided`] splits a copy along: the longest-strided one
/// in the destination.
fn copy_axis(dstr: &[i64], shape: &[usize]) -> Option<usize> {
    (0..shape.len())
        .filter(|&d| shape[d] > 1)
        .max_by_key(|&d| dstr[d].unsigned_abs())
}

/// The workers [`copy_strided`] splits a copy across under call width
/// `call` (1: it runs whole).
pub(super) fn copy_ways(call: usize, dstr: &[i64], shape: &[usize]) -> usize {
    let tot: usize = shape.iter().product();
    copy_axis(dstr, shape).map_or(1, |d| ways_for(tot, call).min(shape[d]))
}

/// Share `w` of [`copy_strided`] split `ways` wide (as [`copy_ways`] gave
/// it): the whole copy for share 0 of an unsplit copy, nothing for a share
/// past the split.
///
/// # Safety
/// As for `copy_strided`.
pub(super) unsafe fn copy_strided_share(
    ways: usize,
    w: usize,
    dst: *mut f64,
    dstr: &[i64],
    src: *const f64,
    sstr: &[i64],
    shape: &[usize],
) {
    let d = copy_axis(dstr, shape).unwrap_or(0);
    if ways <= 1 {
        if w == 0 {
            unsafe { super::kernels::copy_strided(dst, dstr, src, sstr, shape) };
        }
        return;
    }
    if w >= ways {
        return;
    }
    let tot: usize = shape.iter().product();
    let rm = rm_strides(shape);
    if dstr[..] == rm[..] && sstr[..] == rm[..] {
        // A contiguous copy is cut where a fused group over the same box is
        // (`share`), so each worker copies what it computed. A copy onto its
        // own storage (slot coloring gave both the same buffer) is a no-op,
        // as in the serial kernel.
        let (a, b) = share_at(tot, w, ways, dst);
        if a < b && !std::ptr::eq(dst as *const f64, src) {
            unsafe { std::ptr::copy_nonoverlapping(src.add(a), dst.add(a), b - a) };
        }
        return;
    }
    let rows = shape[d];
    let (a, b) = (rows * w / ways, rows * (w + 1) / ways);
    if a >= b {
        return;
    }
    let mut part: DimU = shape.iter().copied().collect();
    part[d] = b - a;
    unsafe {
        super::kernels::copy_strided(
            dst.offset(a as isize * dstr[d] as isize),
            dstr,
            src.offset(a as isize * sstr[d] as isize),
            sstr,
            &part,
        )
    };
}

/// One resolved part of a split `makearray` assembly: its region (an index
/// into `TapeProgram::regions`), the flat offset of the region's first
/// element in the output box, and its source.
pub(in crate::simulate_array::tape) struct AsmPart {
    region: u32,
    dbase: i64,
    src: Rv,
}

// SAFETY: a part's source is only read, by every share of its assembly.
unsafe impl Sync for AsmPart {}
// SAFETY: a part's source is an address into the slab or state of the call
// that resolved it. The parts are cleared and rebuilt before each split
// assembly reads them, and nothing reads them after the call returns, so
// moving the executor that keeps them to another thread between calls cannot
// carry a live borrow with it.
unsafe impl Send for AsmPart {}

impl AsmPart {
    pub(super) fn new(region: u32, dbase: i64, src: Rv) -> Self {
        AsmPart { region, dbase, src }
    }
}

/// Share `w` of `Instr::Assemble` split `ways` wide: the flat positions
/// [`share_at`]`(n, w, ways, dst)` of the row-major output box -- zeroed
/// unless `covered`, then each part's elements that fall there, in part
/// order, so a later region still overwrites an earlier one. Pure data
/// movement, so the shares together are the serial assembly, bit for bit.
///
/// # Safety
/// `dst` must address the whole output box `shape`, and every part's source
/// must be valid over its region.
pub(super) unsafe fn assemble_share(
    w: usize,
    ways: usize,
    dst: *mut f64,
    shape: &[usize],
    regions: &[RegionSpec],
    parts: &[AsmPart],
    covered: bool,
) {
    let n: usize = shape.iter().product();
    let out_rm = rm_strides(shape);
    let sh = AsmShared {
        dst: SendPtr(dst),
        regions,
        parts,
        out_rm: &out_rm,
        covered,
    };
    let (lo, hi) = share_at(n, w, ways, dst);
    if lo < hi {
        unsafe { assemble_window(&sh, lo, hi) };
    }
}

/// A split assembly, shared read-only by its workers.
struct AsmShared<'a> {
    dst: SendPtr,
    regions: &'a [RegionSpec],
    parts: &'a [AsmPart],
    out_rm: &'a [i64],
    covered: bool,
}

// SAFETY: the sources are only read, and each worker writes only the output
// positions of its own share.
unsafe impl Sync for AsmShared<'_> {}

#[cfg(test)]
std::thread_local! {
    static ASSEMBLY_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn take_assembly_rows() -> usize {
    ASSEMBLY_ROWS.with(|n| n.take())
}

/// The output positions `[lo, hi)` of a split assembly.
unsafe fn assemble_window(sh: &AsmShared, lo: usize, hi: usize) {
    let dst = sh.dst.0;
    if !sh.covered {
        unsafe { std::slice::from_raw_parts_mut(dst.add(lo), hi - lo).fill(0.0) };
    }
    #[cfg(test)]
    let mut rows = 0;
    for part in sh.parts {
        let db = part.dbase as usize;
        let rsh = &sh.regions[part.region as usize].shape;
        if db >= hi || rsh.contains(&0) {
            continue;
        }
        let sstr: &[i64] = match &part.src {
            Rv::V { strides, .. } => strides,
            Rv::S(_) => &[],
        };
        // The region's axes longer than 1: the last is walked as rows (one
        // output stride apart), the others as an odometer over rows. Unit
        // axes are fixed in `dbase`.
        let axes: DimU = (0..rsh.len()).filter(|&d| rsh[d] > 1).collect();
        let (row_ax, lead) = match axes.split_last() {
            Some((&r, lead)) => (Some(r), lead),
            None => (None, &[][..]),
        };
        let (len, ds, ss) = match row_ax {
            Some(r) => (
                rsh[r],
                sh.out_rm[r] as usize,
                sstr.get(r).copied().unwrap_or(0) as isize,
            ),
            None => (1, 1, 0),
        };
        // Seek to the last row starting at or before `lo`, or the first row
        // if the region starts later. Choose each axis in stride order since
        // all the inner axes together span less than that axis's stride.
        let mut offset = lo.saturating_sub(db);
        let mut idx = DimU::new();
        for &a in lead {
            let stride = sh.out_rm[a] as usize;
            let i = (offset / stride).min(rsh[a] - 1);
            idx.push(i);
            offset -= i * stride;
        }
        loop {
            #[cfg(test)]
            {
                rows += 1;
            }
            let mut f = db;
            let mut soff = 0isize;
            for (k, &a) in lead.iter().enumerate() {
                f += idx[k] * sh.out_rm[a] as usize;
                soff += sstr.get(a).copied().unwrap_or(0) as isize * idx[k] as isize;
            }
            if f >= hi {
                break;
            }
            // The row's elements `k` with `f + k ds` in `[lo, hi)`.
            let k0 = if f >= lo { 0 } else { (lo - f).div_ceil(ds) };
            let k1 = (hi - f).div_ceil(ds).min(len);
            if k0 < k1 {
                let out = unsafe { dst.add(f + k0 * ds) };
                let n = k1 - k0;
                match &part.src {
                    Rv::S(v) => {
                        for k in 0..n {
                            unsafe { *out.add(k * ds) = *v };
                        }
                    }
                    Rv::V { ptr, .. } => {
                        let p = unsafe { ptr.offset(soff + k0 as isize * ss) };
                        if ds == 1 && ss == 1 {
                            unsafe { std::ptr::copy_nonoverlapping(p, out, n) };
                        } else {
                            for k in 0..n {
                                unsafe { *out.add(k * ds) = *p.offset(k as isize * ss) };
                            }
                        }
                    }
                }
            }
            // Next row in row-major order.
            let mut k = lead.len();
            let more = loop {
                if k == 0 {
                    break false;
                }
                k -= 1;
                idx[k] += 1;
                if idx[k] < rsh[lead[k]] {
                    break true;
                }
                idx[k] = 0;
            };
            if !more {
                break;
            }
        }
    }
    #[cfg(test)]
    ASSEMBLY_ROWS.with(|n| n.set(n.get() + rows));
}

/// A raw pointer a split hands its workers.
#[derive(Clone, Copy)]
struct SendPtr(*mut f64);

// SAFETY: every split divides the addressed box between workers, so no two
// workers touch the same element, and the box outlives the fork-join.
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

/// The `[lo, hi)` share of the `n` elements at `at` that worker `w` of `ways`
/// takes: cut where `at + cut` starts a cache line, so workers that write
/// their shares never write a common line. That matters most for an
/// absorbed reduction, whose workers write their accumulator cells once per
/// leading position: a line two of them shared would move between their
/// cores every time.
pub(super) fn share_at(n: usize, w: usize, ways: usize, at: *const f64) -> (usize, usize) {
    let phase = (at as usize / std::mem::size_of::<f64>()) % ALIGN;
    let cut = |k: usize| {
        if k == ways {
            n
        } else {
            let c = (n as u128 * k as u128 / ways as u128) as usize;
            ((c + phase) / ALIGN * ALIGN).saturating_sub(phase).min(n)
        }
    };
    (cut(w), cut(w + 1))
}

/// The share of worker `w` with every cut a multiple of `align` (a scan's
/// restart period).
fn share_aligned(n: usize, w: usize, ways: usize, align: usize) -> (usize, usize) {
    let cut = |k: usize| {
        if k == ways {
            n
        } else {
            ((n as u128 * k as u128 / ways as u128) as usize / align * align).min(n)
        }
    };
    (cut(w), cut(w + 1))
}

/// One worker's private state for a split fused group, on cache lines of its
/// own (the cursor's lengths change as the worker walks).
#[repr(align(128))]
struct FusedWorker {
    cursor: RunCursor,
    /// The worker's own accumulator cells of a split reduction, copied to
    /// the shared accumulator when its window is done.
    acc: Vec<f64>,
}

/// The cursor and accumulator storage of a program's split fused groups.
/// The registers are lent by each worker thread's register pool.
pub(in crate::simulate_array::tape) struct FusedWorkers {
    /// The current call's split width ([`call_ways`]), set at its start.
    pub(super) call_ways: usize,
    /// The current call's thread budget ([`thread_budget`]), set at its
    /// start.
    pub(super) threads: usize,
    workers: Vec<FusedWorker>,
    depth: usize,
    shifted: usize,
    scans: usize,
}

/// The resolved operands of one group, shared read-only by its workers,
/// with the calling thread's precision.
#[derive(Clone, Copy)]
struct Shared<'a> {
    g: Group<'a>,
    precision: crate::precision::Precision,
}

// SAFETY: the pointers address the slab, the state and the observed arrays,
// which outlive the fork-join that uses them. Workers only read through
// `bases`, and write through `outs` and `red` only at the positions of their
// own window, which no other worker's window contains.
unsafe impl Send for Shared<'_> {}
unsafe impl Sync for Shared<'_> {}

impl FusedWorkers {
    pub(super) fn for_program(prog: &TapeProgram) -> Self {
        let most = |f: fn(&FusedSpec) -> usize| prog.fused.iter().map(f).max().unwrap_or(0);
        FusedWorkers {
            call_ways: 1,
            threads: 1,
            workers: Vec::new(),
            depth: most(|f| f.schedule.depth),
            shifted: most(n_shifted),
            scans: most(n_scans),
        }
    }

    /// Run fused group `g` split into `ways` windows, one per worker.
    ///
    /// # Safety
    /// As for [`run_fused_window`]: `g.bases` and `g.outs` must be the
    /// group's resolved operands, valid for its whole box; `g.whole_src` as
    /// for [`fill_whole`] (each worker reads its own window of them).
    pub(super) unsafe fn run_split(&mut self, g: &Group, ways: usize) {
        self.grow(ways);
        let geom = SplitGeom::of(g.fs, g.outs, g.red, ways);
        if geom.init.is_some() {
            for (w, wk) in self.workers[..ways].iter_mut().enumerate() {
                let (lo, hi) = geom.cut(w);
                if wk.acc.len() < hi.saturating_sub(lo) {
                    wk.acc = padded(hi - lo);
                }
            }
        }
        let sh = Shared {
            g: *g,
            precision: crate::precision::active(),
        };
        let ws = WorkersPtr(self.workers.as_mut_ptr());
        pool::run(ways, &move |w| {
            let (sh, ws) = (sh, ws);
            // SAFETY: share `w` runs exactly once per dispatch, so each
            // worker state has one user.
            let wk = unsafe { &mut *ws.0.add(w) };
            unsafe { fused_share(&sh, wk, &geom, w) };
        });
    }

    /// Run share `w` of fused group `g` split `ways` wide on this thread,
    /// with this thread's own worker state: the window [`Self::run_split`]
    /// gives worker `w`.
    ///
    /// # Safety
    /// As for [`Self::run_split`].
    pub(super) unsafe fn run_own_share(&mut self, g: &Group, w: usize, ways: usize) {
        self.grow(1);
        let geom = SplitGeom::of(g.fs, g.outs, g.red, ways);
        let (lo, hi) = geom.cut(w);
        let wk = &mut self.workers[0];
        if geom.init.is_some() && wk.acc.len() < hi.saturating_sub(lo) {
            wk.acc = padded(hi - lo);
        }
        let sh = Shared {
            g: *g,
            precision: crate::precision::active(),
        };
        unsafe { fused_share(&sh, wk, &geom, w) };
    }
}

/// Where a split fused group is cut: the same for every share, whichever
/// thread computes it.
struct SplitGeom {
    n: usize,
    period: usize,
    row: Option<usize>,
    anchor: usize,
    ways: usize,
    init: Option<f64>,
    seeded: bool,
}

impl SplitGeom {
    fn of(fs: &FusedSpec, outs: &[(GroupIx, *mut f64)], red: *mut f64, ways: usize) -> Self {
        // A leading reduction splits its inner positions: worker `w` takes
        // the same `[lo, hi)` of them at every leading position. A trailing
        // reduction instead takes a contiguous range of whole output cells.
        // A pre-reduction splits its inner positions likewise: each worker
        // folds and consumes whole columns of its own.
        let lead = leading_scan_cols(fs);
        let (n, period) = match (&fs.reduce, &fs.pre, lead) {
            (_, _, Some(cols)) => (cols, cols),
            (Some(r), _, _) if r.trail != 1 => (r.n_inner, 0),
            (Some(r), _, _) => (r.n_inner, r.n_inner),
            (None, Some(p), _) => (p.n_inner, p.n_inner),
            (None, None, None) => (fs.shape.iter().product(), 0),
        };
        // Row starts, for a group with an absorbed scan (see `split_ways`);
        // else cache lines of the accumulator or the first output.
        let anchor = match outs.first() {
            _ if !red.is_null() => red as usize,
            Some(&(_, p)) => p as usize,
            None => 0,
        };
        SplitGeom {
            n,
            period,
            // A split by columns cuts anywhere: every lane restarts at row 0.
            row: if lead.is_some() { None } else { scan_row(fs) },
            anchor,
            ways,
            // Leading reductions fold into private cells. Adjacent ranges
            // of the shared accumulator would pull neighbouring workers'
            // cache lines away every time the fold revisits those cells.
            // Trailing reductions write each run of cells in one pass.
            init: fs.reduce.as_ref().filter(|r| r.trail == 1).map(|r| r.init),
            seeded: seeds_itself(fs),
        }
    }

    fn cut(&self, w: usize) -> (usize, usize) {
        match self.row {
            Some(row) => share_aligned(self.n, w, self.ways, row),
            None => share_at(self.n, w, self.ways, self.anchor as *const f64),
        }
    }
}

/// Share `w` of a split fused group, on worker state `wk` (whose `acc` holds
/// at least the share's accumulator cells).
unsafe fn fused_share(sh: &Shared, wk: &mut FusedWorker, geom: &SplitGeom, w: usize) {
    let (lo, hi) = geom.cut(w);
    if lo >= hi {
        return;
    }
    let period = geom.period;
    let g = &sh.g;
    let regs = &mut super::regfile::RegFile::take(group_regs_len(g.fs));
    // The caller's precision is thread-local; carry it over.
    let _p = crate::precision::enter(sh.precision);
    // A leading reduction's cells `[lo, hi)` live in the worker's own
    // buffer, addressed as if it started at cell 0.
    let red = match geom.init {
        Some(init) => {
            let acc = &mut wk.acc[..hi - lo];
            if !geom.seeded {
                acc.fill(init);
            }
            acc.as_mut_ptr().wrapping_sub(lo)
        }
        None => g.red,
    };
    if let Some(pt) = g.pre {
        unsafe { run_pre_tiled(g, pt, red, regs, &mut wk.cursor, lo, hi) };
        return;
    }
    // The cuts of a trailing reduction are in output cells; its input
    // window contains all the contiguous terms of those cells.
    let terms = g.fs.reduce.as_ref().map_or(1, |r| r.trail);
    let (start, end) = (lo * terms, hi * terms);
    unsafe {
        fill_whole(g.fs, g.whole_src, start, end, period);
        // A group with a reverse scan visits its rows from the last: the
        // share's columns of each row, one row at a time.
        if let Some((rows, len)) = g.fs.rows_reversed() {
            debug_assert_eq!(period, len, "a reverse group splits by columns");
            for r in (0..rows).rev() {
                let win = Window {
                    lo: r * len + lo,
                    hi: r * len + hi,
                    period: 0,
                    node_elems: g.node_elems,
                };
                run_fused_window(g, red, regs, &mut wk.cursor, win);
            }
            return;
        }
        run_fused_window(
            g,
            red,
            regs,
            &mut wk.cursor,
            Window {
                lo: start,
                hi: end,
                period,
                node_elems: g.node_elems,
            },
        );
        if geom.init.is_some() {
            std::ptr::copy_nonoverlapping(wk.acc.as_ptr(), g.red.add(lo), hi - lo);
        }
    }
}

impl FusedWorkers {
    /// At least `ways` worker states.
    fn grow(&mut self, ways: usize) {
        while self.workers.len() < ways {
            self.workers.push(FusedWorker {
                cursor: RunCursor::for_worker(self.depth, self.shifted, self.scans),
                acc: Vec::new(),
            });
        }
    }

    /// Run `job(w, fregs, cursor)` for every share `w` of `ways` on the
    /// pool, each with a fused-group register file and cursor of its own.
    pub(super) fn run_with_workers(
        &mut self,
        ways: usize,
        regs_len: usize,
        job: &(dyn Fn(usize, &mut [f64], &mut RunCursor) + Sync),
    ) {
        self.grow(ways);
        let ws = WorkersPtr(self.workers.as_mut_ptr());
        pool::run(ways, &move |w| {
            let ws = ws;
            // SAFETY: share `w` runs exactly once per dispatch, so each
            // worker state has one user.
            let wk = unsafe { &mut *ws.0.add(w) };
            let mut regs = super::regfile::RegFile::take(regs_len);
            job(w, &mut regs, &mut wk.cursor);
        });
    }
}

/// A zeroed buffer of `len` for one worker, with [`PAD_BYTES`] of
/// unused room past its end (see [`RunCursor::for_worker`]).
pub(super) fn padded(len: usize) -> Vec<f64> {
    let mut v = Vec::with_capacity(len + PAD_BYTES / std::mem::size_of::<f64>());
    v.resize(len, 0.0);
    v
}

/// The worker states of a split, indexed by share.
#[derive(Clone, Copy)]
struct WorkersPtr(*mut FusedWorker);

#[cfg(test)]
#[test]
fn fused_workers_lend_the_same_registers_to_different_contexts() {
    use crate::simulate_array::tape::{taped, template_fixtures, test_support};
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    let compiled = test_support::compile(template_fixtures::argmin_doc());
    let prog = taped(compiled.build_tape_opts(&HashSet::new(), None)).0;
    let mut first = FusedWorkers::for_program(&prog);
    let mut second = FusedWorkers::for_program(&prog);
    let address = AtomicUsize::new(0);
    pool::with_test_pool(|| {
        first.run_with_workers(2, 256, &|w, regs, _| {
            assert!(regs.len() >= 256);
            if w == 0 {
                address.store(regs.as_ptr() as usize, Relaxed);
            }
        });
        second.run_with_workers(2, 128, &|w, regs, _| {
            if w == 0 {
                assert_eq!(regs.as_ptr() as usize, address.load(Relaxed));
            }
        });
    });
}

// SAFETY: see the use in `run_split`.
unsafe impl Send for WorkersPtr {}
unsafe impl Sync for WorkersPtr {}

#[cfg(test)]
thread_local! {
    /// Test hook: split every call this wide, whatever its size.
    static FORCE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Test hook: make this thread's calls split `ways` wide regardless of size
/// and thread budget (`None` restores the measured choice).
#[cfg(test)]
pub(crate) fn force_split(ways: Option<usize>) {
    FORCE.with(|c| c.set(ways));
}

#[cfg(test)]
thread_local! {
    /// Test hook: function bodies this thread ran split, and fused groups
    /// over a body's frames it split.
    static BODY_SPLITS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Count one function body run split (`frames` false) or one fused group
/// over the frames split (`frames` true) on this thread.
#[cfg(test)]
pub(super) fn note_body_split(frames: bool) {
    BODY_SPLITS.with(|c| {
        let (b, f) = c.get();
        c.set(if frames { (b, f + 1) } else { (b + 1, f) });
    });
}

/// The counts of [`note_body_split`] on this thread since the last take.
#[cfg(test)]
pub(super) fn take_body_splits() -> (usize, usize) {
    BODY_SPLITS.with(|c| c.replace((0, 0)))
}
