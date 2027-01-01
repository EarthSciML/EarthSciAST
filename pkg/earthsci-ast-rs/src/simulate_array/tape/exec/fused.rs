//! Fused-group execution: the per-chunk kernels, the monomorphized kernel
//! dispatch tables, and the strip-mined executor that runs one `FusedSpec`
//! (plus its `#[target_feature]` SIMD clones and the per-element
//! measurement arm).
//!
//! The dispatch macros live beside the chunk kernels rather than in
//! `interp` because BOTH executors expand them — the chunked loops here and
//! the unfused instruction arms in `interp` — and a single definition is
//! what makes an op monomorphized in one path impossible to miss in the
//! other.

use super::interp::{Cx, ScalarSrc, scalar_get, scalar_src};
use super::resolve::{Slab, resolve_scalar};
use super::short::{self, ShortScratch};
use super::*;

/// The 1 / 0 encoding of a comparison.
#[inline(always)]
pub(super) fn flag(b: bool) -> f64 {
    <f64 as super::super::super::scalar_ops::Elem>::flag(b)
}

// ---------------------------------------------------------------------------
// Step 4: fused-group execution.
// ---------------------------------------------------------------------------

/// Chunk length of the strip-mined fused executor: intermediates live in a
/// small register file (`n_regs × FCHUNK` doubles, L1-resident) instead of
/// round-tripping ~55 KB slab arrays between every op.
pub(in crate::simulate_array::tape) const FCHUNK: usize = 1024;

// The chunk kernels below are `inline(always)` so that each SIMD clone of the
// executors compiles them with its own target features. An unoptimized build
// obeys that too, and puts every monomorphized kernel in one function: 1.5 MB
// and 47,000 locals on wasm32, which Node needs over 12 GB to compile. wasm32
// has no SIMD clones, so its unoptimized (test) build calls the kernels instead.
// `scripts/check-wasm-function-size.py` bounds a wasm function's size in CI.

/// A micro-op operand resolved for one chunk: a pointer to `c` contiguous
/// values, or a constant broadcast over the chunk.
#[derive(Clone, Copy)]
pub(super) enum MSrc {
    P(*const f64),
    C(f64),
}

/// `dst[k] = f(a[k])` over one chunk. `dst` is a register region; a `P`
/// operand is either a DIFFERENT register region (the allocator never assigns
/// an op's out register to one of its operands) or a slab/state/observed
/// buffer (disjoint from the register file), so slice-based loops are sound —
/// and vectorizable.
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
pub(super) unsafe fn fch1(dst: *mut f64, c: usize, a: MSrc, f: impl Fn(f64) -> f64 + Copy) {
    unsafe {
        let d = std::slice::from_raw_parts_mut(dst, c);
        match a {
            MSrc::P(pa) => {
                let a = std::slice::from_raw_parts(pa, c);
                for (x, &v) in d.iter_mut().zip(a) {
                    *x = f(v);
                }
            }
            MSrc::C(v) => {
                let y = f(v);
                for x in d.iter_mut() {
                    *x = y;
                }
            }
        }
    }
}

/// `dst[k] = f(a[k], b[k])` over one chunk (see `fch1` for the aliasing
/// argument; the two operands may alias EACH OTHER, which shared slices
/// permit).
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
pub(super) unsafe fn fch2(
    dst: *mut f64,
    c: usize,
    a: MSrc,
    b: MSrc,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    unsafe {
        let d = std::slice::from_raw_parts_mut(dst, c);
        match (a, b) {
            (MSrc::P(pa), MSrc::P(pb)) => {
                let a = std::slice::from_raw_parts(pa, c);
                let b = std::slice::from_raw_parts(pb, c);
                for k in 0..c {
                    *d.get_unchecked_mut(k) = f(*a.get_unchecked(k), *b.get_unchecked(k));
                }
            }
            (MSrc::P(pa), MSrc::C(y)) => {
                let a = std::slice::from_raw_parts(pa, c);
                for (x, &v) in d.iter_mut().zip(a) {
                    *x = f(v, y);
                }
            }
            (MSrc::C(x0), MSrc::P(pb)) => {
                let b = std::slice::from_raw_parts(pb, c);
                for (x, &y) in d.iter_mut().zip(b) {
                    *x = f(x0, y);
                }
            }
            (MSrc::C(x0), MSrc::C(y0)) => {
                let v = f(x0, y0);
                for x in d.iter_mut() {
                    *x = v;
                }
            }
        }
    }
}

/// `dst[k] = g(a[k], b[k], c[k])` over one chunk (the Bin2 superop; see
/// `fch1` for the aliasing argument).
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
unsafe fn fch3(
    dst: *mut f64,
    n: usize,
    a: MSrc,
    b: MSrc,
    cc: MSrc,
    g: impl Fn(f64, f64, f64) -> f64 + Copy,
) {
    unsafe {
        let d = std::slice::from_raw_parts_mut(dst, n);
        macro_rules! lp {
            ($ax:expr, $bx:expr, $cx:expr) => {
                for k in 0..n {
                    *d.get_unchecked_mut(k) = g($ax(k), $bx(k), $cx(k));
                }
            };
        }
        match (a, b, cc) {
            (MSrc::P(pa), MSrc::P(pb), MSrc::P(pc)) => {
                let (a, b, c) = (
                    std::slice::from_raw_parts(pa, n),
                    std::slice::from_raw_parts(pb, n),
                    std::slice::from_raw_parts(pc, n),
                );
                lp!(
                    |k: usize| *a.get_unchecked(k),
                    |k: usize| *b.get_unchecked(k),
                    |k: usize| *c.get_unchecked(k)
                );
            }
            (MSrc::P(pa), MSrc::P(pb), MSrc::C(z)) => {
                let (a, b) = (
                    std::slice::from_raw_parts(pa, n),
                    std::slice::from_raw_parts(pb, n),
                );
                lp!(
                    |k: usize| *a.get_unchecked(k),
                    |k: usize| *b.get_unchecked(k),
                    |_k: usize| z
                );
            }
            (MSrc::P(pa), MSrc::C(y), MSrc::P(pc)) => {
                let (a, c) = (
                    std::slice::from_raw_parts(pa, n),
                    std::slice::from_raw_parts(pc, n),
                );
                lp!(|k: usize| *a.get_unchecked(k), |_k: usize| y, |k: usize| *c
                    .get_unchecked(k));
            }
            (MSrc::P(pa), MSrc::C(y), MSrc::C(z)) => {
                let a = std::slice::from_raw_parts(pa, n);
                lp!(|k: usize| *a.get_unchecked(k), |_k: usize| y, |_k: usize| z);
            }
            (MSrc::C(x), MSrc::P(pb), MSrc::P(pc)) => {
                let (b, c) = (
                    std::slice::from_raw_parts(pb, n),
                    std::slice::from_raw_parts(pc, n),
                );
                lp!(|_k: usize| x, |k: usize| *b.get_unchecked(k), |k: usize| *c
                    .get_unchecked(k));
            }
            (MSrc::C(x), MSrc::P(pb), MSrc::C(z)) => {
                let b = std::slice::from_raw_parts(pb, n);
                lp!(|_k: usize| x, |k: usize| *b.get_unchecked(k), |_k: usize| z);
            }
            (MSrc::C(x), MSrc::C(y), MSrc::P(pc)) => {
                let c = std::slice::from_raw_parts(pc, n);
                lp!(|_k: usize| x, |_k: usize| y, |k: usize| *c.get_unchecked(k));
            }
            (MSrc::C(x), MSrc::C(y), MSrc::C(z)) => {
                let v = g(x, y, z);
                for w in d.iter_mut() {
                    *w = v;
                }
            }
        }
    }
}

/// One chunk (`c` values at flat box offset `at`) of an absorbed scan along
/// rows of `row` elements: the running value restarts at `init` at each
/// row's first element and otherwise continues from `*carry`, which it
/// leaves holding the value after the chunk's last element.
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
#[allow(clippy::too_many_arguments)]
unsafe fn fch_scan(
    dst: *mut f64,
    c: usize,
    at: usize,
    a: MSrc,
    row: usize,
    init: f64,
    inclusive: bool,
    carry: &mut f64,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    let mut acc = *carry;
    let mut k = 0usize;
    while k < c {
        let pos = (at + k) % row;
        if pos == 0 {
            acc = init;
        }
        let end = k + (c - k).min(row - pos);
        // Monomorphized over the operand kind and the scan flavour, so each
        // piece is one plain dependency chain.
        unsafe {
            let d = std::slice::from_raw_parts_mut(dst.add(k), end - k);
            match (a, inclusive) {
                (MSrc::P(p), true) => {
                    for (o, &x) in d
                        .iter_mut()
                        .zip(std::slice::from_raw_parts(p.add(k), end - k))
                    {
                        acc = f(acc, x);
                        *o = acc;
                    }
                }
                (MSrc::P(p), false) => {
                    for (o, &x) in d
                        .iter_mut()
                        .zip(std::slice::from_raw_parts(p.add(k), end - k))
                    {
                        *o = acc;
                        acc = f(acc, x);
                    }
                }
                (MSrc::C(x), true) => {
                    for o in d.iter_mut() {
                        acc = f(acc, x);
                        *o = acc;
                    }
                }
                (MSrc::C(x), false) => {
                    for o in d.iter_mut() {
                        *o = acc;
                        acc = f(acc, x);
                    }
                }
            }
        }
        k = end;
    }
    *carry = acc;
}

/// One chunk of a [`ScanFuse`] (Float64): per element, in order, the scanned
/// value (`pre`'s `op(a, b)`, else `src`), the scan's combine `sop` with the
/// running value as in [`fch_scan`], and the stored value (`post`'s `op` of
/// the scan's value and `other`, the scan's value on the right when `swap`;
/// else the scan's value), and the scan's value again at `keep` when given.
/// `dst` may be the register of an operand of `pre` or `post`: each element
/// is read before it is written.
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
#[allow(clippy::too_many_arguments)]
unsafe fn fch_scan_fused(
    dst: *mut f64,
    c: usize,
    at: usize,
    row: usize,
    init: f64,
    inclusive: bool,
    carry: &mut f64,
    sop: BinCode,
    pre: Option<(BinCode, MSrc, MSrc)>,
    src: MSrc,
    post: Option<(BinCode, MSrc, bool)>,
    keep: Option<*mut f64>,
) {
    // The pieces between row starts, each one plain loop over operands read
    // as (pointer, stride) — stride 0 for a constant — so the loop has no
    // operand-kind branch.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    unsafe fn pieces(
        c: usize,
        at: usize,
        row: usize,
        init: f64,
        inclusive: bool,
        carry: &mut f64,
        f: impl Fn(f64, f64) -> f64,
        x: impl Fn(usize) -> f64,
        y: impl Fn(f64, usize) -> f64,
        dst: *mut f64,
        keep: Option<*mut f64>,
    ) {
        let mut acc = *carry;
        let mut k = 0usize;
        while k < c {
            let pos = (at + k) % row;
            if pos == 0 {
                acc = init;
            }
            let end = k + (c - k).min(row - pos);
            for j in k..end {
                let v = if inclusive {
                    acc = f(acc, x(j));
                    acc
                } else {
                    let v = acc;
                    acc = f(acc, x(j));
                    v
                };
                if let Some(kp) = keep {
                    unsafe { *kp.add(j) = v };
                }
                unsafe { *dst.add(j) = y(v, j) };
            }
            k = end;
        }
        *carry = acc;
    }
    let mut consts = [0.0f64; 3];
    let mut strided = |m: MSrc, slot: usize| -> (*const f64, usize) {
        match m {
            MSrc::P(p) => (p, 1),
            MSrc::C(v) => {
                consts[slot] = v;
                (std::ptr::null(), 0)
            }
        }
    };
    let (pa, sa, pb, sb) = match pre {
        Some((_, a, b)) => {
            let (pa, sa) = strided(a, 0);
            let (pb, sb) = strided(b, 1);
            (pa, sa, pb, sb)
        }
        None => {
            let (pa, sa) = strided(src, 0);
            (pa, sa, std::ptr::null(), 0)
        }
    };
    let (po, so) = match post {
        Some((_, o, _)) => strided(o, 2),
        None => (std::ptr::null(), 0),
    };
    // A constant reads its slot of `consts`, which now holds every value.
    let kp = consts.as_ptr();
    let fix = |p: *const f64, slot: usize| {
        if p.is_null() {
            unsafe { kp.add(slot) }
        } else {
            p
        }
    };
    let (pa, pb, po) = (fix(pa, 0), fix(pb, 1), fix(po, 2));
    let ld = |p: *const f64, s: usize, j: usize| unsafe { *p.add(j * s) };
    use crate::simulate_array::scalar_ops as k;
    macro_rules! kernel {
        (Add) => {
            |x: f64, y: f64| k::add(x, y)
        };
        (Sub) => {
            |x: f64, y: f64| k::sub(x, y)
        };
        (Mul) => {
            |x: f64, y: f64| k::mul(x, y)
        };
        (Div) => {
            |x: f64, y: f64| k::div(x, y)
        };
    }
    macro_rules! with_post {
        ($f:expr, $x:expr) => {
            match post {
                None => unsafe {
                    pieces(
                        c,
                        at,
                        row,
                        init,
                        inclusive,
                        carry,
                        $f,
                        $x,
                        |v, _| v,
                        dst,
                        keep,
                    )
                },
                Some((op, _, swap)) => {
                    macro_rules! go {
                        ($g:tt) => {{
                            let g = kernel!($g);
                            if swap {
                                unsafe {
                                    pieces(
                                        c,
                                        at,
                                        row,
                                        init,
                                        inclusive,
                                        carry,
                                        $f,
                                        $x,
                                        |v, j| g(ld(po, so, j), v),
                                        dst,
                                        keep,
                                    )
                                }
                            } else {
                                unsafe {
                                    pieces(
                                        c,
                                        at,
                                        row,
                                        init,
                                        inclusive,
                                        carry,
                                        $f,
                                        $x,
                                        |v, j| g(v, ld(po, so, j)),
                                        dst,
                                        keep,
                                    )
                                }
                            }
                        }};
                    }
                    match op {
                        BinCode::Add => go!(Add),
                        BinCode::Sub => go!(Sub),
                        BinCode::Mul => go!(Mul),
                        BinCode::Div => go!(Div),
                        other => unreachable!("scan fusion post-op {other:?}"),
                    }
                }
            }
        };
    }
    macro_rules! with_pre {
        ($f:expr) => {
            match pre {
                None => with_post!($f, |j| ld(pa, sa, j)),
                Some((op, _, _)) => {
                    macro_rules! go {
                        ($h:tt) => {{
                            let h = kernel!($h);
                            with_post!($f, |j| h(ld(pa, sa, j), ld(pb, sb, j)))
                        }};
                    }
                    match op {
                        BinCode::Add => go!(Add),
                        BinCode::Sub => go!(Sub),
                        BinCode::Mul => go!(Mul),
                        BinCode::Div => go!(Div),
                        other => unreachable!("scan fusion pre-op {other:?}"),
                    }
                }
            }
        };
    }
    match sop {
        BinCode::Add => with_pre!(kernel!(Add)),
        BinCode::Mul => with_pre!(kernel!(Mul)),
        other => unreachable!("scan fusion scan op {other:?}"),
    }
}

/// One chunk of an absorbed scan whose lanes are `post` elements wide (an
/// axis other than the last): position `at + k` is lane `(at + k) % post` at
/// step `((at + k) / post) % row`; a lane restarts at `init` on step 0 (on
/// the last step, `row - 1`, for a reverse scan, whose group visits its
/// rows from the last) and otherwise continues from its slot in `carry`.
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
#[allow(clippy::too_many_arguments)]
unsafe fn fch_scan_lanes(
    dst: *mut f64,
    c: usize,
    at: usize,
    a: MSrc,
    row: usize,
    post: usize,
    init: f64,
    inclusive: bool,
    reverse: bool,
    carry: &mut [f64],
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    let first = if reverse { row - 1 } else { 0 };
    let mut k = 0usize;
    while k < c {
        let q0 = (at + k) % post;
        let step = ((at + k) / post) % row;
        let len = (c - k).min(post - q0);
        let acc = &mut carry[q0..q0 + len];
        if step == first {
            acc.fill(init);
        }
        unsafe {
            let d = std::slice::from_raw_parts_mut(dst.add(k), len);
            for (j, (o, y)) in d.iter_mut().zip(acc.iter_mut()).enumerate() {
                let x = match a {
                    MSrc::P(p) => *p.add(k + j),
                    MSrc::C(v) => v,
                };
                if inclusive {
                    *y = f(*y, x);
                    *o = *y;
                } else {
                    *o = *y;
                    *y = f(*y, x);
                }
            }
        }
        k += len;
    }
}

/// Whether some element of a chunk's select condition `cond` takes the
/// operand a `taken_branch` span computes: is nonzero for `when`, zero
/// otherwise, as [`fch_sel`] reads it (a NaN is nonzero).
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
pub(super) unsafe fn chunk_takes(cond: MSrc, c: usize, when: bool) -> bool {
    match cond {
        MSrc::C(v) => (v != 0.0) == when,
        MSrc::P(p) => {
            let cs = unsafe { std::slice::from_raw_parts(p, c) };
            if when {
                cs.iter().any(|&v| v != 0.0)
            } else {
                cs.contains(&0.0)
            }
        }
    }
}

/// The `Select` pick over one chunk.
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
pub(super) unsafe fn fch_sel(dst: *mut f64, c: usize, cond: MSrc, a: MSrc, b: MSrc) {
    // A constant condition is the filter-gate broadcast: whole-chunk pick.
    if let MSrc::C(cv) = cond {
        let pick = if cv != 0.0 { a } else { b };
        unsafe { fch1(dst, c, pick, |x| x) };
        return;
    }
    let MSrc::P(cp) = cond else { unreachable!() };
    unsafe {
        let d = std::slice::from_raw_parts_mut(dst, c);
        let cs = std::slice::from_raw_parts(cp, c);
        // Monomorphized over the operand kinds so each arm is a branch-free
        // (blendable) loop rather than a per-element kind dispatch.
        match (a, b) {
            (MSrc::P(pa), MSrc::P(pb)) => {
                let a = std::slice::from_raw_parts(pa, c);
                let b = std::slice::from_raw_parts(pb, c);
                for k in 0..c {
                    // A lane's mask can differ from its neighbours'. Select
                    // the loaded values so vector code can blend them directly.
                    let av = *a.get_unchecked(k);
                    let bv = *b.get_unchecked(k);
                    *d.get_unchecked_mut(k) =
                        std::hint::select_unpredictable(*cs.get_unchecked(k) != 0.0, av, bv);
                }
            }
            (MSrc::P(pa), MSrc::C(y)) => {
                let a = std::slice::from_raw_parts(pa, c);
                for k in 0..c {
                    let av = *a.get_unchecked(k);
                    *d.get_unchecked_mut(k) = if *cs.get_unchecked(k) != 0.0 { av } else { y };
                }
            }
            (MSrc::C(x), MSrc::P(pb)) => {
                let b = std::slice::from_raw_parts(pb, c);
                for k in 0..c {
                    let bv = *b.get_unchecked(k);
                    *d.get_unchecked_mut(k) = if *cs.get_unchecked(k) != 0.0 { x } else { bv };
                }
            }
            (MSrc::C(x), MSrc::C(y)) => {
                for k in 0..c {
                    *d.get_unchecked_mut(k) = if *cs.get_unchecked(k) != 0.0 { x } else { y };
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Monomorphized kernel dispatch tables — expanded ONCE, used by BOTH the
// unfused executor (`run_range`, through the strided `ew1`/`ew2` loops) and
// the fused chunk executor (`exec_fused_runs`, through `fch1`/`fch2`), so an
// op given a monomorphized arm in one cannot be missed in the other.
// ---------------------------------------------------------------------------

/// Dispatch a [`BinCode`] to `$apply!(kernel)` with a monomorphized closure
/// for each op. The closures come from the same list as `binary_kernel_of`'s
/// table (`scalar_ops::with_bin_kernel`), so this is a pure dispatch hoist —
/// one indirect kernel call per node (unfused) or per chunk (fused) becomes
/// an inlined, vectorizable element loop.
macro_rules! dispatch_bin_kernel {
    ($op:expr, $apply:ident) => {
        // The binary32 instance under `element_type: "Float32"`: the same
        // kernels at the other width, as the shared table resolves them.
        if $crate::precision::is_f32() {
            $apply!(binary_kernel_of(*$op))
        } else {
            $crate::simulate_array::scalar_ops::with_bin_kernel!(f64, $op, $apply)
        }
    };
}
pub(super) use dispatch_bin_kernel;

/// Dispatch a [`UnCode`] to `$apply!(kernel)` with a monomorphized closure
/// for each op — the unary counterpart of [`dispatch_bin_kernel`], from the
/// same list as `unary_kernel_of`'s table (`scalar_ops::with_un_kernel`).
macro_rules! dispatch_un_kernel {
    ($op:expr, $apply:ident) => {
        // See `dispatch_bin_kernel`.
        if $crate::precision::is_f32() {
            $apply!(unary_kernel_of(*$op))
        } else {
            $crate::simulate_array::scalar_ops::with_un_kernel!(f64, $op, $apply)
        }
    };
}
pub(super) use dispatch_un_kernel;

/// Dispatch a [`MicroOp::Bin2`] pair to `$apply!(kernel1, kernel2)` with
/// monomorphized closures, for every pair fusion makes (`bin2_pair_ok`).
macro_rules! with_bin2_kernels {
    ($op1:expr, $op2:expr, $apply:ident) => {{
        use BinCode::{Add, Div, Ge, Gt, Le, Lt, Max, Min, Mul, Sub};
        let add = |x: f64, y: f64| x + y;
        let sub = |x: f64, y: f64| x - y;
        let mul = |x: f64, y: f64| x * y;
        let div = |x: f64, y: f64| x / y;
        let min = crate::faq::nan_min;
        let max = crate::faq::nan_max;
        let gt = |x: f64, y: f64| flag(x > y);
        let ge = |x: f64, y: f64| flag(x >= y);
        let lt = |x: f64, y: f64| flag(x < y);
        let le = |x: f64, y: f64| flag(x <= y);
        match ($op1, $op2) {
            (Add, Add) => $apply!(add, add),
            (Add, Sub) => $apply!(add, sub),
            (Add, Mul) => $apply!(add, mul),
            (Add, Div) => $apply!(add, div),
            (Sub, Add) => $apply!(sub, add),
            (Sub, Sub) => $apply!(sub, sub),
            (Sub, Mul) => $apply!(sub, mul),
            (Sub, Div) => $apply!(sub, div),
            (Mul, Add) => $apply!(mul, add),
            (Mul, Sub) => $apply!(mul, sub),
            (Mul, Mul) => $apply!(mul, mul),
            (Mul, Div) => $apply!(mul, div),
            (Div, Add) => $apply!(div, add),
            (Div, Sub) => $apply!(div, sub),
            (Div, Mul) => $apply!(div, mul),
            (Div, Div) => $apply!(div, div),
            // Step 4b extended pairs (`bin2_pair_ok`): the
            // multiply-into-mask and min/max clamp idioms the
            // adjacency histogram showed material.
            (Mul, Gt) => $apply!(mul, gt),
            (Mul, Ge) => $apply!(mul, ge),
            (Mul, Lt) => $apply!(mul, lt),
            (Mul, Le) => $apply!(mul, le),
            (Min, Max) => $apply!(min, max),
            (Max, Min) => $apply!(max, min),
            (Mul, Min) => $apply!(mul, min),
            (Min, Mul) => $apply!(min, mul),
            (Mul, Max) => $apply!(mul, max),
            (Max, Mul) => $apply!(max, mul),
            other => unreachable!("Bin2 pair not monomorphized ({other:?})"),
        }
    }};
}
pub(super) use with_bin2_kernels;

/// A fused group's operands resolved for one execution: its scalar values,
/// its array inputs' base pointers and its live-outs' store pointers. The
/// per-call vectors have room for the largest group, and cached locations
/// are allocated when a group first runs.
pub(super) struct FusedScratch {
    svals: Vec<f64>,
    /// Cached operand locations, one entry per group (one shared entry for
    /// a function body).
    resolved: Vec<Resolved>,
    /// Pointers rebound to the current call, reused across groups.
    bases: Vec<*const f64>,
    fills: Vec<WholeFill>,
    outs: Vec<(GroupIx, *mut f64)>,
    cursor: RunCursor,
    /// The boxes of a group's whole-read gathers ([`ChunkGather::whole`]),
    /// back to back, sized for the largest group's.
    whole: Vec<f64>,
    /// Per fused group, the boxes of its whole reads of values the
    /// build-time or segment section defines ([`ChunkGather::invariant`],
    /// marked by fusion), back to back: read once after
    /// those sections run, then from here at every execution. Empty until
    /// the group first runs.
    kept: Vec<Vec<f64>>,
    /// Per fused group, the value of `sections` its `kept` boxes were read
    /// at (0: never).
    kept_at: Vec<u64>,
    /// How many times the build-time or segment sections ran for this
    /// scratch's context, counting from 1 ([`Self::sections_ran`]).
    sections: u64,
    /// The register files and cursors of the workers a split group runs on
    /// (native targets only; see `par`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) workers: super::par::FusedWorkers,
}

// SAFETY: every pointer vector is cleared and rebuilt from the current
// call's borrows before it is used. Cached operand locations are plain data.
unsafe impl Send for FusedScratch {}

impl FusedScratch {
    pub(super) fn for_program(prog: &TapeProgram) -> Self {
        Self::new(prog, true)
    }

    fn new(prog: &TapeProgram, keep_reads: bool) -> Self {
        let most = |f: fn(&FusedSpec) -> usize| prog.fused.iter().map(f).max().unwrap_or(0);
        let most_scalars = most(|f| f.scalars.len());
        let most_inputs = most(|f| f.inputs.len());
        let most_outputs = most(|f| f.outputs.len());
        let most_whole = prog
            .prepared()
            .whole_reads
            .iter()
            .map(|r| r.count)
            .max()
            .unwrap_or(0);
        let resolved = if prog.is_function && !prog.fused.is_empty() {
            vec![Resolved {
                scalars: Vec::with_capacity(most_scalars),
                bases: Vec::with_capacity(most_inputs),
                whole: Vec::with_capacity(most_whole),
                outs: Vec::with_capacity(most_outputs),
                ..Resolved::default()
            }]
        } else {
            prog.fused.iter().map(|_| Resolved::default()).collect()
        };
        FusedScratch {
            svals: Vec::with_capacity(most_scalars),
            resolved,
            bases: Vec::with_capacity(most_inputs),
            fills: Vec::with_capacity(most_whole),
            outs: Vec::with_capacity(most_outputs),
            cursor: RunCursor::with_room(
                most(|f| f.schedule.depth),
                most(n_shifted),
                most(n_scans),
                most_inputs,
            ),
            whole: if keep_reads {
                vec![
                    0.0;
                    prog.prepared()
                        .whole_reads
                        .iter()
                        .map(|r| r.len)
                        .max()
                        .unwrap_or(0)
                ]
            } else {
                Vec::new()
            },
            kept: vec![Vec::new(); if keep_reads { prog.fused.len() } else { 0 }],
            kept_at: vec![0; if keep_reads { prog.fused.len() } else { 0 }],
            sections: 1,
            #[cfg(not(target_arch = "wasm32"))]
            workers: super::par::FusedWorkers::for_program(prog),
        }
    }

    /// The scratch of a thread that runs groups beside the calling thread
    /// (see `plan`): its whole-read boxes start empty and grow the first
    /// time a group needs them. Only the calling thread retains boxes
    /// across calls, so a change in task placement cannot duplicate them.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn for_peer(prog: &TapeProgram) -> Self {
        Self::new(prog, false)
    }
}

impl FusedScratch {
    /// The build-time or segment sections ran again: every kept box
    /// ([`Self::kept`]) is read again at its group's next execution.
    pub(super) fn sections_ran(&mut self) {
        self.sections += 1;
    }
}

#[cfg(test)]
#[test]
fn function_scratch_reuses_one_resolution_entry() {
    use super::super::keep_reads_tests::{doc_with, fixtures};
    use super::super::test_support::{compile, superop_cfg};

    let (_, rhs) = fixtures().pop().unwrap();
    let compiled = compile(doc_with("function_resolution_scratch", rhs));
    let mut prog = compiled
        .build_tape_opts(&HashSet::new(), Some(superop_cfg()))
        .0
        .unwrap();
    // Only scratch construction is under test. Give it several groups of
    // the same shape to check that it reserves room for just one of them.
    let group = prog.fused.last().unwrap().clone();
    prog.fused.extend([group.clone(), group]);
    prog.is_function = true;
    let scratch = FusedScratch::for_program(&prog);
    assert_eq!(scratch.resolved.len(), 1);
    let entry = &scratch.resolved[0];
    assert!(entry.bases.capacity() >= prog.fused.iter().map(|f| f.inputs.len()).max().unwrap());
    assert!(entry.outs.capacity() >= prog.fused.iter().map(|f| f.outputs.len()).max().unwrap());
}

pub(super) fn n_shifted(fs: &FusedSpec) -> usize {
    fs.inputs.iter().filter(|i| i.shifted_ix.is_some()).count()
}

/// The carry slots a group's absorbed scans use (one per lane).
pub(super) fn n_scans(fs: &FusedSpec) -> usize {
    fs.micro
        .iter()
        .map(|m| match m {
            MicroOp::Scan { post, .. } => *post as usize,
            _ => 0,
        })
        .sum()
}

/// The share of a fused group one execution of the chunk loop runs: the
/// elements at flat positions `[lo, hi)` of the schedule's execution order,
/// or, with a `period`, every element whose position modulo `period` lies in
/// `[lo, hi)` (the inner positions of an absorbed reduction, each of which
/// one worker then folds over every leading position, in order). Every
/// element is computed by the same micro-ops whatever window it falls in, so
/// splitting a group into windows cannot change a bit.
#[derive(Clone, Copy)]
pub(super) struct Window<'a> {
    pub(super) lo: usize,
    pub(super) hi: usize,
    /// 0 for a plain window.
    pub(super) period: usize,
    /// A pre-reduction whose result is ready only in this tile's columns.
    pub(super) tiled_pre_out: Option<SlotId>,
    /// [`node_elems`](crate::simulate_array::tape::prepared::node_elems) of the
    /// group's schedule.
    pub(super) node_elems: &'a [usize],
}

impl<'a> Window<'a> {
    /// The whole group.
    pub(super) fn all(node_elems: &'a [usize]) -> Self {
        Window {
            lo: 0,
            hi: usize::MAX,
            period: 0,
            tiled_pre_out: None,
            node_elems,
        }
    }

    /// How many of the group's `n` elements the window holds.
    fn len(&self, n: usize) -> usize {
        match n.checked_div(self.period) {
            None => self.hi.min(n).saturating_sub(self.lo),
            Some(rows) => rows * self.hi.min(self.period).saturating_sub(self.lo),
        }
    }

    /// The first piece `[s, e)` (relative to the run) at or after `from` of
    /// the run of `len` elements starting at schedule position `g0` that
    /// falls in the window.
    #[inline(always)]
    fn piece(&self, g0: usize, len: usize, from: usize) -> Option<(usize, usize)> {
        if self.period == 0 {
            let s = from.max(self.lo.saturating_sub(g0));
            let e = len.min(self.hi.saturating_sub(g0));
            return (s < e).then_some((s, e));
        }
        let mut p = g0 + from;
        while p < g0 + len {
            let base = p - p % self.period;
            let s = p.max(base + self.lo);
            let e = (g0 + len).min(base + self.hi);
            if s < e {
                return Some((s - g0, e - g0));
            }
            p = base + self.period;
        }
        None
    }
}

/// Unused bytes past the end of each buffer a split's worker writes (two
/// cache lines, the pair the adjacent-line prefetcher moves together).
#[cfg(not(target_arch = "wasm32"))]
pub(super) const PAD_BYTES: usize = 128;

/// The executor's position in a [`RunSchedule`]: one frame per open
/// [`RunNode::Repeat`], the offsets the open repetitions have stepped so far,
/// and the current run's shifted-input offsets with them applied. Also holds
/// the chunk gather operands. Sized for the program's deepest schedule and
/// widest group, so walking never allocates.
pub(super) struct RunCursor {
    frames: Vec<RepeatFrame>,
    in_delta: Vec<i64>,
    in_off: Vec<i64>,
    /// Each absorbed scan's running value, carried from one chunk to the
    /// next.
    carries: Vec<f64>,
    reads: Vec<ChunkRead>,
    short: ShortScratch,
}

/// A chunk gather's eligible repeat period (zero for an ordinary gather)
/// and the input pointer shared by all micro-ops in the current chunk.
struct ChunkRead {
    period: usize,
    ptr: *const f64,
}

fn repeat_period(
    inp: &FusedInput,
    g: &ChunkGather,
    n_win: usize,
    tiled_pre_out: Option<SlotId>,
) -> usize {
    if g.repeat != 0
        && n_win >= g.repeat + FCHUNK
        && !matches!(inp.src, SrcRef::Slot(s) if Some(s) == tiled_pre_out)
    {
        g.repeat
    } else {
        0
    }
}

/// An open repetition: the `Repeat` node, its body's node range, and the
/// repetitions still to run (this one included).
#[derive(Clone, Copy)]
struct RepeatFrame {
    node: usize,
    end: usize,
    left: u32,
}

impl RunCursor {
    pub(super) fn with_room(
        depth: usize,
        n_shifted: usize,
        n_scans: usize,
        n_inputs: usize,
    ) -> Self {
        RunCursor {
            frames: Vec::with_capacity(depth),
            in_delta: Vec::with_capacity(n_shifted),
            in_off: Vec::with_capacity(n_shifted),
            carries: Vec::with_capacity(n_scans),
            reads: Vec::with_capacity(n_inputs),
            short: ShortScratch::default(),
        }
    }

    /// [`RunCursor::with_room`] for a split's worker: every buffer has
    /// unused room for [`PAD_BYTES`] past its end, so what one worker writes
    /// never shares a cache line with the next allocation (another worker's
    /// cursor or registers).
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn for_worker(
        depth: usize,
        n_shifted: usize,
        n_scans: usize,
        n_inputs: usize,
    ) -> Self {
        fn room<T>(n: usize) -> Vec<T> {
            Vec::with_capacity(n + PAD_BYTES.div_ceil(std::mem::size_of::<T>().max(1)))
        }
        RunCursor {
            frames: room(depth),
            in_delta: room(n_shifted),
            in_off: room(n_shifted),
            carries: room(n_scans),
            reads: room(n_inputs),
            short: ShortScratch::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn for_spec(fs: &FusedSpec) -> Self {
        Self::with_room(
            fs.schedule.depth,
            n_shifted(fs),
            n_scans(fs),
            fs.inputs.len(),
        )
    }
}

/// A folded data-subscript gather whose subscript array is fixed for the
/// call: its source positions, resolved once when the sections that define
/// the subscript run, so a steady call reads one `u32` per element instead of
/// rounding and range-checking an `f64` subscript.
pub(super) struct IndexTable {
    /// The subscript array's slot (defined in the CONST or SEGMENT section).
    pub(super) subscript: SlotId,
    /// How a data position becomes a source offset.
    fi: FoldedIndex,
    /// One position per element of the group box, or [`GATHER_GHOST`].
    pub(super) pos: Vec<u32>,
    /// No position is the ghost, so the gather is a plain indexed load.
    pub(super) all_in: bool,
}

/// Per fused group, per input: the [`IndexTable`] of every folded
/// data-subscript gather in a CONTINUOUS-section group whose subscript is a
/// slot the CONST or SEGMENT section defines (an empty list for a group with
/// none). Sized here, once; [`IndexTable::refill`] only overwrites.
pub(super) fn index_tables_for(prog: &TapeProgram) -> Vec<Vec<Option<IndexTable>>> {
    let prime_end = (prog.n_const + prog.n_segment) as usize;
    let tables = prog.slot_tables();
    let mut primed: Vec<bool> = vec![false; prog.tables.slots.len()];
    for ins in &prog.instrs[..prime_end] {
        ins.for_each_def(&tables, |s| primed[s as usize] = true);
    }
    let mut out: Vec<Vec<Option<IndexTable>>> = prog.fused.iter().map(|_| Vec::new()).collect();
    for ins in &prog.instrs[prime_end..] {
        let Instr::Fused { spec } = ins else { continue };
        let fs = &prog.fused[*spec as usize];
        let n_elems = fs.n_elems();
        let per_input: Vec<Option<IndexTable>> = fs
            .inputs
            .iter()
            .map(|inp| {
                let fi = inp.index.filter(FoldedIndex::preloaded)?;
                let SrcRef::Slot(sub) = fs.inputs[fi.by as usize].src else {
                    return None;
                };
                (primed[sub as usize] && fi.src_len < GATHER_GHOST as usize).then(|| IndexTable {
                    subscript: sub,
                    fi,
                    pos: vec![GATHER_GHOST; n_elems],
                    all_in: false,
                })
            })
            .collect();
        if per_input.iter().any(Option::is_some) {
            out[*spec as usize] = per_input;
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    static INDEX_REFILLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(in crate::simulate_array::tape) fn index_refills() -> usize {
    INDEX_REFILLS.with(std::cell::Cell::get)
}

impl IndexTable {
    /// Resolve the same positions that `data_subscript` would read per call.
    ///
    /// # Safety
    /// The subscript slot must hold the table's element count, and nothing
    /// may be writing it.
    pub(super) unsafe fn refill(&mut self, slab: Slab) {
        let sub = unsafe { slab.slot_slice(self.subscript, self.pos.len()) };
        #[cfg(test)]
        INDEX_REFILLS.with(|c| c.set(c.get() + 1));
        let mut all_in = true;
        for (k, (p, &v)) in self.pos.iter_mut().zip(sub).enumerate() {
            *p = match data_subscript(v, self.fi.n) {
                Some(i) => self.fi.at(i, k) as u32,
                None => {
                    all_in = false;
                    GATHER_GHOST
                }
            };
        }
        self.all_in = all_in;
    }
}

/// One whole-read gather a group's execution reads: its plan, its source
/// box, and the scratch box the group's input base points at.
#[derive(Clone, Copy)]
pub(super) struct WholeFill {
    /// The input whose plan it is.
    pub(super) input: usize,
    pub(super) gather: *const ChunkGather,
    pub(super) src: *const f64,
    pub(super) dst: *mut f64,
}

/// The whole-read gathers a fused group's chunks read ([`fill_whole`] reads
/// them into the scratch boxes the group's input bases point at), in input
/// order. A box kept in [`FusedScratch::kept`] is not among them: it was
/// read when it was kept.
#[derive(Clone, Copy)]
pub(super) struct WholeSrc<'a>(pub(super) &'a [WholeFill]);

/// A base in the current call's buffers, at an already decoded offset.
#[derive(Clone, Copy)]
enum InputAt {
    Slab(usize),
    State(usize),
    Mirror(usize),
    Argument(u32),
    /// A constant payload, read where the program holds it.
    Const(u32),
    Whole(usize),
    Kept(usize),
}

impl InputAt {
    fn ptr(self, env: &Env, slab: Slab, whole: *mut f64, kept: *mut f64) -> *const f64 {
        match self {
            Self::Slab(off) => slab.at(off),
            Self::State(off) => {
                debug_assert!(off <= env.state.len(), "state block outside the state");
                env.state.as_ptr().wrapping_add(off)
            }
            Self::Mirror(off) => {
                debug_assert!(off <= env.state_rm.len(), "mirror block outside the mirror");
                env.state_rm.as_ptr().wrapping_add(off)
            }
            Self::Argument(ix) => env.arrays[ix as usize],
            Self::Const(d) => env.prog.tables.const_data[d as usize].values.as_ptr(),
            Self::Whole(off) => whole.wrapping_add(off),
            Self::Kept(off) => kept.wrapping_add(off),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum OutputAt {
    Slab(usize),
    Derivative(usize),
    Unstored,
}

impl OutputAt {
    pub(super) fn new(slot: SlotId, slot_off: &[usize], dy_home: &[usize]) -> Self {
        match dy_home.get(slot as usize) {
            Some(&super::UNSTORED) => Self::Unstored,
            Some(&off) if off != usize::MAX => Self::Derivative(off),
            _ => Self::Slab(slot_off[slot as usize]),
        }
    }

    fn ptr(self, slab: Slab, dy: *mut f64) -> *mut f64 {
        match self {
            Self::Slab(off) => slab.at(off),
            Self::Derivative(off) => dy.wrapping_add(off),
            Self::Unstored => std::ptr::null_mut(),
        }
    }
}

struct WholeAt {
    input: usize,
    src: InputAt,
    dst: InputAt,
}

/// Scratch belongs to one executor and its program, so only its slab layout,
/// choice of derivative placement table, and whole-read retention can change
/// the decoded locations. The table's address identifies an immutable table.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutKey {
    generation: u64,
    dy_home: usize,
    keeping: bool,
}

/// Operand locations for one group, with no pointers into a call's buffers.
#[derive(Default)]
struct Resolved {
    key: Option<LayoutKey>,
    scalars: Vec<ScalarSrc>,
    bases: Vec<InputAt>,
    whole: Vec<WholeAt>,
    outs: Vec<(GroupIx, OutputAt)>,
    red: Option<OutputAt>,
}

impl Resolved {
    fn resolve(&mut self, fs: &FusedSpec, env: &Env, slab: Slab, dy_home: &[usize], keeping: bool) {
        self.scalars.clear();
        self.scalars.extend(
            fs.scalars
                .iter()
                .map(|op| scalar_src(env.prog, op, slab.offsets()).expect("fused scalar operand")),
        );
        let n_elems = fs.n_elems();
        self.bases.clear();
        self.whole.clear();
        let (mut next, mut at) = (0usize, 0usize);
        for (input, inp) in fs.inputs.iter().enumerate() {
            let src = match inp.src {
                SrcRef::Slot(s) => {
                    debug_assert_eq!(&env.prog.tables.slots[s as usize].shape, &inp.src_shape);
                    InputAt::Slab(slab.off(s))
                }
                SrcRef::State(ix) => {
                    let sv = &env.prog.state_vars[ix as usize];
                    debug_assert_eq!(&sv.shape, &inp.src_shape);
                    super::resolve::debug_assert_state_read(env.prog, ix);
                    if env.prog.is_function {
                        InputAt::Argument(ix)
                    } else {
                        match env.mirror[ix as usize] {
                            super::NOT_MIRRORED => InputAt::State(sv.flat_offset),
                            off => InputAt::Mirror(off),
                        }
                    }
                }
                SrcRef::Const(d) => {
                    debug_assert_eq!(
                        &env.prog.tables.const_data[d as usize].shape,
                        &inp.src_shape
                    );
                    InputAt::Const(d)
                }
            };
            // Whole-read gathers use an aligned scratch box as input.
            let Some(g) = inp.gather.as_deref().filter(|g| g.whole) else {
                self.bases.push(src);
                continue;
            };
            let dst = if g.invariant && keeping {
                let dst = InputAt::Kept(at);
                at += n_elems;
                dst
            } else {
                let dst = InputAt::Whole(next);
                next += n_elems;
                dst
            };
            self.whole.push(WholeAt { input, src, dst });
            self.bases.push(dst);
        }
        self.outs.clear();
        self.outs.extend(
            fs.outputs
                .iter()
                .map(|&(reg, slot)| (reg, OutputAt::new(slot, slab.offsets(), dy_home))),
        );
        self.red = fs
            .reduce
            .as_ref()
            .map(|r| OutputAt::new(r.out, slab.offsets(), dy_home));
    }
}

/// A fused group's operands, resolved for one call (see [`resolve_fused`]):
/// what every thread that runs a part of the group reads.
#[derive(Clone, Copy)]
pub(super) struct Group<'a> {
    pub(super) fs: &'a FusedSpec,
    pub(super) svals: &'a [f64],
    pub(super) bases: &'a [*const f64],
    pub(super) whole_src: WholeSrc<'a>,
    pub(super) outs: &'a [(GroupIx, *mut f64)],
    /// An absorbed reduction's accumulator (null without one).
    pub(super) red: *mut f64,
    pub(super) idx: &'a [Option<IndexTable>],
    pub(super) node_elems: &'a [usize],
    pub(super) simd: SimdLevel,
    /// The group's [`PreReduce`], to run range by range (`None` without one,
    /// or when its source is not contiguous and it already ran whole).
    pub(super) pre: Option<PreTile>,
}

/// A [`PreReduce`]'s resolved source and result.
#[derive(Clone, Copy)]
pub(super) struct PreTile {
    pub(super) src: *const f64,
    pub(super) out: *mut f64,
}

/// Inner positions per range of a [`PreReduce`]: as many whole columns as
/// keep a range's source (`rows` elements each) within a few tens of KiB.
pub(super) fn pre_cols(rows: usize) -> usize {
    ((16384 / rows.max(1)) / 8 * 8).max(8)
}

/// Fold the cells `[a, b)` of a [`PreReduce`] (each from `init`, over every
/// leading position in order, as `Instr::Reduce` does) from a contiguous
/// row-major source.
///
/// # Safety
/// `pt` must address the source's `rows * n_inner` elements and the result's
/// `n_inner`.
unsafe fn pre_fold(pre: &PreReduce, pt: PreTile, a: usize, b: usize) {
    let len = b - a;
    let out = unsafe { std::slice::from_raw_parts_mut(pt.out.add(a), len) };
    if pre.rows == 0 {
        out.fill(pre.init);
        return;
    }
    let row =
        |r: usize| unsafe { std::slice::from_raw_parts(pt.src.add(r * pre.n_inner + a), len) };
    let op = &pre.op;
    macro_rules! fold_rows {
        ($f:expr) => {{
            let f = $f;
            // Start with the first row and fold the remaining rows in pairs
            // so a pair reads and writes the accumulator only once. Keep the
            // identity operation and the original term order.
            for (y, &x) in out.iter_mut().zip(row(0)) {
                *y = f(pre.init, x);
            }
            let mut r = 1;
            while r + 1 < pre.rows {
                for ((y, &x), &z) in out.iter_mut().zip(row(r)).zip(row(r + 1)) {
                    *y = f(f(*y, x), z);
                }
                r += 2;
            }
            if r < pre.rows {
                for (y, &x) in out.iter_mut().zip(row(r)) {
                    *y = f(*y, x);
                }
            }
        }};
    }
    dispatch_bin_kernel!(op, fold_rows);
}

/// Run fused group `g` over the inner positions `[lo, hi)` of its
/// [`PreReduce`] (every leading position of them), a range of columns at a
/// time: fold the range, then run the group's elements there, folding an
/// absorbed reduction into `red`.
///
/// # Safety
/// As for [`run_fused_window`], with `pt` resolved for the group's
/// pre-reduction.
pub(super) unsafe fn run_pre_tiled(
    g: &Group,
    pt: PreTile,
    red: *mut f64,
    fregs: &mut [f64],
    cursor: &mut RunCursor,
    lo: usize,
    hi: usize,
) {
    let fs = g.fs;
    let pre = fs.pre.as_ref().expect("a group with a pre-reduction");
    let period = pre.n_inner;
    let step = pre_cols(pre.rows);
    // A box whose every column fits one range: fold it all, then run the
    // group whole, as one window.
    if lo == 0 && hi == period && period <= step {
        unsafe {
            pre_fold(pre, pt, 0, period);
            if short::run_group(g, &mut cursor.short, fregs.as_mut_ptr()) {
                return;
            }
            fill_whole(fs, g.whole_src, 0, fs.n_elems(), 0);
            run_fused_window(g, red, fregs, cursor, Window::all(g.node_elems));
        }
        return;
    }
    let mut a = lo;
    while a < hi {
        let b = (a + step).min(hi);
        unsafe {
            pre_fold(pre, pt, a, b);
            fill_whole(fs, g.whole_src, a, b, period);
            run_fused_window(
                g,
                red,
                fregs,
                cursor,
                Window {
                    lo: a,
                    hi: b,
                    period,
                    tiled_pre_out: Some(pre.out),
                    node_elems: g.node_elems,
                },
            );
        }
        a = b;
    }
}

/// The workers of `scratch`, or a stand-in on wasm (which never splits).
#[cfg(not(target_arch = "wasm32"))]
pub(super) type Workers = super::par::FusedWorkers;
#[cfg(target_arch = "wasm32")]
pub(super) type Workers = ();

/// Resolve fused group `spec`'s operands for this call from `scratch`:
/// scalar values, input base pointers (a whole-read gather's pointing at its
/// scratch box, its source recorded in the group's whole-read gathers),
/// output pointers (the slab, `dy` for a slot homed there, null for an
/// unstored one) and the reduction's accumulator. Cache the operand locations
/// for the current layout and bind them to this call's buffers. Also returns
/// the calling thread's run cursor and workers from `scratch`.
///
/// # Safety
/// As for [`exec_fused`].
pub(super) unsafe fn resolve_fused<'a>(
    spec: usize,
    cx: &Cx<'a>,
    scratch: &'a mut FusedScratch,
    keep_reads: bool,
) -> (Group<'a>, &'a mut RunCursor, &'a mut Workers) {
    let Cx {
        env,
        slab,
        idx_tables,
        simd,
        dy_home,
        dy,
        layout,
        ..
    } = *cx;
    let fs = &env.prog.fused[spec];
    let FusedScratch {
        svals,
        resolved,
        bases,
        fills,
        outs,
        cursor,
        whole,
        kept,
        kept_at,
        sections,
        #[cfg(not(target_arch = "wasm32"))]
        workers,
    } = scratch;
    let node_elems = &env.prep.node_elems[spec][..];
    let n_elems = fs.n_elems();
    let reads = &env.prep.whole_reads[spec];
    #[cfg(not(target_arch = "wasm32"))]
    if whole.len() < reads.len {
        whole.resize(reads.len, 0.0);
    }
    // Only whole tasks on the calling thread keep reads.
    let keeping = keep_reads && kept_at.get(spec).is_some();
    let refill = keeping && kept_at[spec] != *sections;
    if keeping && kept_at[spec] == 0 {
        kept[spec] = vec![0.0; reads.kept_len];
    }
    let kept_base = if keeping {
        kept[spec].as_mut_ptr()
    } else {
        std::ptr::null_mut()
    };
    let whole_base = whole.as_mut_ptr();
    let key = LayoutKey {
        generation: layout,
        dy_home: dy_home.as_ptr() as usize,
        keeping,
    };
    let r = &mut resolved[if env.prog.is_function { 0 } else { spec }];
    if r.key != Some(key) {
        r.resolve(fs, env, slab, dy_home, keeping);
        r.key = (!env.prog.is_function).then_some(key);
    }

    // Bind the locations to pointers from this call, even on a cache hit.
    svals.clear();
    // SAFETY: scalar slots are live at this layout and no other thread
    // writes them while the group runs.
    svals.extend(
        r.scalars
            .iter()
            .map(|s| unsafe { scalar_get(s, env, slab) }),
    );
    let input_ptr = |at: InputAt| at.ptr(env, slab, whole_base, kept_base);
    bases.clear();
    bases.extend(r.bases.iter().copied().map(input_ptr));
    fills.clear();
    for f in &r.whole {
        let is_kept = matches!(f.dst, InputAt::Kept(_));
        if is_kept && !refill {
            continue;
        }
        let gather = fs.inputs[f.input].gather.as_deref().unwrap();
        let src = input_ptr(f.src);
        let dst = input_ptr(f.dst).cast_mut();
        if is_kept {
            // SAFETY: the source is live and immutable during the group;
            // the retained box holds n_elems and is disjoint from the source.
            unsafe { gather.fill(src, 0, n_elems, dst) };
        } else {
            fills.push(WholeFill {
                input: f.input,
                gather,
                src,
                dst,
            });
        }
    }
    if refill {
        kept_at[spec] = *sections;
    }
    outs.clear();
    outs.extend(r.outs.iter().map(|&(reg, at)| (reg, at.ptr(slab, dy))));
    let red = r.red.map_or(std::ptr::null_mut(), |at| at.ptr(slab, dy));
    // The pre-reduction, range by range from a contiguous source; else now,
    // whole, by the instruction's own walk.
    let pre = fs.pre.as_ref().and_then(|p| {
        let sv = super::resolve::resolve_src(&p.src, env, slab);
        let out = slab.slot(p.out);
        if sv.strides[..] == super::resolve::rm_strides(sv.shape)[..] {
            return Some(PreTile { src: sv.ptr, out });
        }
        unsafe { pre_fold_strided(p, &sv, out) };
        None
    });
    // Zero-sized: no allocation.
    #[cfg(target_arch = "wasm32")]
    let workers: &'a mut Workers = Box::leak(Box::new(()));
    (
        Group {
            fs,
            svals,
            bases,
            whole_src: WholeSrc(fills),
            outs,
            red,
            idx: &idx_tables[spec],
            node_elems,
            simd,
            pre,
        },
        cursor,
        workers,
    )
}

/// A [`PreReduce`] over a source that is not contiguous: every cell folded
/// whole, in the instruction's order, through the source's strides.
///
/// # Safety
/// `sv` must be a live view of the source and `out` the result's cells.
unsafe fn pre_fold_strided(pre: &PreReduce, sv: &super::resolve::SrcView, out: *mut f64) {
    let f = binary_kernel_of(pre.op);
    let nd = sv.shape.len();
    let lead = {
        let mut k = 0usize;
        let mut rows = 1usize;
        while k < nd && rows < pre.rows {
            rows *= sv.shape[k];
            k += 1;
        }
        k
    };
    let mut idx: SmallVec<[usize; 4]> = SmallVec::from_elem(0, nd);
    for c in 0..pre.n_inner {
        // The inner coordinates of cell `c`, row-major.
        let mut rest = c;
        for d in (lead..nd).rev() {
            idx[d] = rest % sv.shape[d];
            rest /= sv.shape[d];
        }
        let mut acc = pre.init;
        for r in 0..pre.rows {
            let mut rest = r;
            for d in (0..lead).rev() {
                idx[d] = rest % sv.shape[d];
                rest /= sv.shape[d];
            }
            let off: i64 = (0..nd).map(|d| sv.strides[d] * idx[d] as i64).sum();
            acc = f(acc, unsafe { *sv.ptr.offset(off as isize) });
        }
        unsafe { *out.add(c) = acc };
    }
}

pub(super) fn group_regs_len(fs: &FusedSpec) -> usize {
    (fs.n_regs as usize + fs.n_load_regs as usize) * FCHUNK
}

/// Execute one fused group. Iterates the precompiled run schedule; each run
/// is strip-mined into `FCHUNK`-element chunks whose micro-ops execute over
/// the register file, then live-out registers store to the slab. Per element
/// this applies exactly the same scalar kernels in the same order as the
/// unfused instructions (elementwise maps — chunking cannot change a bit).
#[inline(never)]
pub(super) unsafe fn exec_fused(spec: usize, cx: &Cx, scratch: &mut FusedScratch) {
    let (g, cursor, _workers) = unsafe { resolve_fused(spec, cx, scratch, true) };
    let fs = g.fs;
    // A large group is split into windows across the caller's worker
    // threads (see `par`).
    #[cfg(not(target_arch = "wasm32"))]
    {
        let ways = super::par::split_ways(fs, _workers.call_ways);
        if ways > 1 {
            unsafe { _workers.run_split(&g, ways) };
            return;
        }
    }
    let fregs = &mut super::regfile::RegFile::take(group_regs_len(fs));
    if let Some(pt) = g.pre {
        let n = fs.pre.as_ref().map_or(0, |p| p.n_inner);
        unsafe { run_pre_tiled(&g, pt, g.red, fregs, cursor, 0, n) };
        return;
    }
    // Seeded with the reduction's identity (a split's workers seed their
    // own cells).
    if let Some(r) = &fs.reduce
        && !seeds_itself(fs)
    {
        unsafe { std::slice::from_raw_parts_mut(g.red, r.n_inner).fill(r.init) };
    }
    // A small group runs without the machinery of windows and chunks.
    if unsafe { short::run_group(&g, &mut cursor.short, fregs.as_mut_ptr()) } {
        return;
    }
    unsafe { fill_whole(fs, g.whole_src, 0, fs.n_elems(), 0) };
    // A group with a reverse scan visits its rows from the last.
    if let Some((rows, len)) = fs.rows_reversed() {
        for r in (0..rows).rev() {
            let win = Window {
                lo: r * len,
                hi: (r + 1) * len,
                ..Window::all(g.node_elems)
            };
            unsafe { run_fused_window(&g, g.red, fregs, cursor, win) };
        }
        return;
    }
    unsafe { run_fused_window(&g, g.red, fregs, cursor, Window::all(g.node_elems)) }
}

/// Run share `w` of fused group `spec` split `ways` wide (see
/// [`super::par::split_ways`]) on this thread, resolving its operands into
/// this thread's `scratch`.
///
/// # Safety
/// As for [`exec_fused`].
#[cfg(not(target_arch = "wasm32"))]
pub(super) unsafe fn exec_fused_share(
    spec: usize,
    cx: &Cx,
    scratch: &mut FusedScratch,
    w: usize,
    ways: usize,
) {
    let (g, _cursor, workers) = unsafe { resolve_fused(spec, cx, scratch, false) };
    unsafe { workers.run_own_share(&g, w, ways) };
}

/// Read a group's whole-read gathers (`whole_src`: each one's source and the
/// scratch box its input base points at) at the flat positions `[lo, hi)`,
/// or with a `period`, at the positions whose remainder modulo `period` lies
/// in `[lo, hi)`: the positions a [`Window`] with the same bounds runs.
///
/// # Safety
/// `whole_src` must be the group's resolved whole-read gathers, each box
/// holding the group's `n_elems` elements.
pub(super) unsafe fn fill_whole(
    fs: &FusedSpec,
    whole_src: WholeSrc,
    lo: usize,
    hi: usize,
    period: usize,
) {
    let WholeSrc(fills) = whole_src;
    if fills.is_empty() {
        return;
    }
    let n = fs.n_elems();
    for f in fills {
        // SAFETY: the plan of one of the group's inputs.
        let g = unsafe { &*f.gather };
        let (src, dst) = (f.src, f.dst);
        if period == 0 {
            let hi = hi.min(n);
            if lo < hi {
                unsafe { g.fill(src, lo, hi - lo, dst.add(lo)) };
            }
            continue;
        }
        let mut base = 0usize;
        while base < n {
            let (a, b) = (base + lo, (base + hi).min(base + period).min(n));
            if a < b {
                unsafe { g.fill(src, a, b - a, dst.add(a)) };
            }
            base += period;
        }
    }
}

/// Run one window of fused group `g` through the SIMD clone selected at
/// executor construction (Step 4b), folding an absorbed reduction into `red`
/// (the group's own accumulator, or a split worker's cells). Same source,
/// same scalar semantics — the `#[target_feature]` wrappers only widen the
/// auto-vectorized lanes.
#[inline(always)]
pub(super) unsafe fn run_fused_window(
    g: &Group,
    red: *mut f64,
    fregs: &mut [f64],
    cursor: &mut RunCursor,
    win: Window,
) {
    let Group {
        fs,
        svals,
        bases,
        outs,
        idx,
        simd,
        ..
    } = *g;
    match simd {
        SimdLevel::Generic => unsafe {
            exec_fused_runs_generic(fs, svals, bases, outs, red, idx, fregs, cursor, win)
        },
        #[cfg(target_arch = "x86_64")]
        SimdLevel::Avx2 => unsafe {
            exec_fused_runs_avx2(fs, svals, bases, outs, red, idx, fregs, cursor, win)
        },
        #[cfg(target_arch = "x86_64")]
        SimdLevel::Avx512 => unsafe {
            exec_fused_runs_avx512(fs, svals, bases, outs, red, idx, fregs, cursor, win)
        },
    }
}

/// Fold one chunk (`c` values at flat box offset `at`) into an absorbed
/// reduction's accumulator: `acc[(at + k) % n_inner] = f(acc[..], v[k])`,
/// ascending in `k` — contiguous pieces of the accumulator, one per crossing
/// of a leading-axes position. `acc` is where cell 0 would be: a split's
/// worker backs only its own cells, so it may point before that buffer
/// (hence the wrapping offset).
///
/// Every cell's first term sits at the first leading position (flat offset
/// below `n_inner`), which the walk visits before the others, so there the
/// cell is written as `f(init, v)` without reading it: the accumulator needs
/// no seeding pass (see [`seeds_itself`]).
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn fold_chunk(
    acc: *mut f64,
    n_inner: usize,
    at: usize,
    init: f64,
    v: *const f64,
    c: usize,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    let mut k = 0usize;
    while k < c {
        let p = at + k;
        let o = p % n_inner;
        let len = (c - k).min(n_inner - o);
        unsafe {
            let a = std::slice::from_raw_parts_mut(acc.wrapping_add(o), len);
            let x = std::slice::from_raw_parts(v.add(k), len);
            if p < n_inner {
                for (y, &t) in a.iter_mut().zip(x) {
                    *y = f(init, t);
                }
            } else {
                for (y, &t) in a.iter_mut().zip(x) {
                    *y = f(*y, t);
                }
            }
        }
        k += len;
    }
}

/// [`fold_chunk`] for a fold over the box's trailing axes: `acc[(at + k) /
/// trail] = f(acc[..], v[k])`, ascending in `k`. A cell's first term (at a
/// multiple of `trail`) is folded into `init` without reading the cell, so
/// the accumulator needs no seeding pass. Whole cells inside the chunk fold
/// [`TRAIL_LANES`] at a time, each in its own accumulator: every cell still
/// takes its terms in ascending order, but one cell's chain of dependent
/// folds no longer bounds the loop.
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn fold_chunk_trail(
    acc: *mut f64,
    trail: usize,
    at: usize,
    init: f64,
    v: *const f64,
    c: usize,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    unsafe {
        let x = std::slice::from_raw_parts(v, c);
        let mut k = 0usize;
        // The rest of a cell an earlier chunk started.
        let o = at % trail;
        if o != 0 {
            let len = c.min(trail - o);
            let a = acc.add(at / trail);
            let mut y = *a;
            for &t in &x[..len] {
                y = f(y, t);
            }
            *a = y;
            k = len;
        }
        while k + TRAIL_LANES * trail <= c {
            let cell = (at + k) / trail;
            let mut y = [init; TRAIL_LANES];
            for j in 0..trail {
                for (l, y) in y.iter_mut().enumerate() {
                    *y = f(*y, *x.get_unchecked(k + l * trail + j));
                }
            }
            for (l, y) in y.iter().enumerate() {
                *acc.add(cell + l) = *y;
            }
            k += TRAIL_LANES * trail;
        }
        // The remaining cells, the last one possibly cut by the chunk's end.
        while k < c {
            let len = (c - k).min(trail);
            let mut y = init;
            for &t in &x[k..k + len] {
                y = f(y, t);
            }
            *acc.add((at + k) / trail) = y;
            k += len;
        }
    }
}

/// Cells [`fold_chunk_trail`] folds side by side.
const TRAIL_LANES: usize = 4;

#[derive(Clone, Copy)]
enum FoldSrc<'a> {
    Plain(MSrc),
    /// An in-range table whose positions can be read inside the fold.
    Indexed {
        src: *const f64,
        pos: &'a [u32],
    },
}

/// [`fold_chunk`] of the values `g(a[k], b[k])`, computed in the same loop
/// instead of read back from a register: the group's last micro-op fused
/// into its reduction (see [`fold_fused_op`]). Each element applies `g`
/// then `f`, exactly the two kernels the unfused path applies.
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
#[allow(clippy::too_many_arguments)]
unsafe fn fold_chunk_bin(
    acc: *mut f64,
    n_inner: usize,
    at: usize,
    init: f64,
    a: &FoldSrc<'_>,
    b: &FoldSrc<'_>,
    c: usize,
    g: impl Fn(f64, f64) -> f64 + Copy,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    // One piece (inside the `unsafe` block below): `$x` / `$y` read the
    // operands at piece element `$i`.
    macro_rules! piece {
        ($ac:expr, $len:expr, $first:expr, |$i:ident| $x:expr, $y:expr) => {{
            let ac: &mut [f64] = $ac;
            if $first {
                for $i in 0..$len {
                    *ac.get_unchecked_mut($i) = f(init, g($x, $y));
                }
            } else {
                for $i in 0..$len {
                    let r = ac.get_unchecked_mut($i);
                    *r = f(*r, g($x, $y));
                }
            }
        }};
    }
    let mut k = 0usize;
    while k < c {
        let p = at + k;
        let o = p % n_inner;
        let len = (c - k).min(n_inner - o);
        let first = p < n_inner;
        unsafe {
            let ac = std::slice::from_raw_parts_mut(acc.wrapping_add(o), len);
            match (*a, *b) {
                (FoldSrc::Plain(MSrc::P(pa)), FoldSrc::Plain(MSrc::P(pb))) => {
                    let xa = std::slice::from_raw_parts(pa.add(k), len);
                    let xb = std::slice::from_raw_parts(pb.add(k), len);
                    piece!(
                        ac,
                        len,
                        first,
                        |i| *xa.get_unchecked(i),
                        *xb.get_unchecked(i)
                    )
                }
                (FoldSrc::Plain(MSrc::P(pa)), FoldSrc::Plain(MSrc::C(y))) => {
                    let xa = std::slice::from_raw_parts(pa.add(k), len);
                    piece!(ac, len, first, |i| *xa.get_unchecked(i), y)
                }
                (FoldSrc::Plain(MSrc::C(x)), FoldSrc::Plain(MSrc::P(pb))) => {
                    let xb = std::slice::from_raw_parts(pb.add(k), len);
                    piece!(ac, len, first, |i| x, *xb.get_unchecked(i))
                }
                (FoldSrc::Plain(MSrc::C(x)), FoldSrc::Plain(MSrc::C(y))) => {
                    fold_piece_const(ac, first, init, x, y, g, f)
                }
                (FoldSrc::Indexed { src, pos }, FoldSrc::Plain(MSrc::P(pb))) => {
                    let pos = &pos[k..k + len];
                    let xb = std::slice::from_raw_parts(pb.add(k), len);
                    piece!(
                        ac,
                        len,
                        first,
                        |i| *src.add(*pos.get_unchecked(i) as usize),
                        *xb.get_unchecked(i)
                    )
                }
                (FoldSrc::Plain(MSrc::P(pa)), FoldSrc::Indexed { src, pos }) => {
                    let xa = std::slice::from_raw_parts(pa.add(k), len);
                    let pos = &pos[k..k + len];
                    piece!(
                        ac,
                        len,
                        first,
                        |i| *xa.get_unchecked(i),
                        *src.add(*pos.get_unchecked(i) as usize)
                    )
                }
                (FoldSrc::Indexed { src, pos }, FoldSrc::Plain(MSrc::C(y))) => {
                    let pos = &pos[k..k + len];
                    piece!(
                        ac,
                        len,
                        first,
                        |i| *src.add(*pos.get_unchecked(i) as usize),
                        y
                    )
                }
                (FoldSrc::Plain(MSrc::C(x)), FoldSrc::Indexed { src, pos }) => {
                    let pos = &pos[k..k + len];
                    piece!(
                        ac,
                        len,
                        first,
                        |i| x,
                        *src.add(*pos.get_unchecked(i) as usize)
                    )
                }
                (FoldSrc::Indexed { .. }, FoldSrc::Indexed { .. }) => {
                    unreachable!("at most one indexed operand is selected")
                }
            }
        }
        k += len;
    }
}

/// One piece of [`fold_chunk_bin`] with both operands constant. Out of line:
/// inlined, the compiler computes `g(x, y)` ahead of the operand match from
/// whatever the operands hold, pointers included, and a pointer's bits read
/// as a subnormal `f64` make that one multiply cost a microcode assist on
/// every piece.
#[cold]
#[inline(never)]
fn fold_piece_const(
    ac: &mut [f64],
    first: bool,
    init: f64,
    x: f64,
    y: f64,
    g: impl Fn(f64, f64) -> f64,
    f: impl Fn(f64, f64) -> f64,
) {
    let v = g(x, y);
    for r in ac.iter_mut() {
        *r = f(if first { init } else { *r }, v);
    }
}

/// The micro-op a group's absorbed reduction folds straight from: its last
/// one, when it is an arithmetic or comparison [`MicroOp::Bin`] (or a [`MicroOp::Bin2`] of
/// one scaled by a scalar, into a sum) writing the reduction's register,
/// nothing else reads that register (not a stored output, not a direct
/// store), the fold is a sum or product, and the arithmetic is Float64 (the
/// fused loop composes the f64 kernels directly, as the scan fusion does).
/// `None` runs the op and the fold as two passes.
pub(in crate::simulate_array::tape) fn fold_fused_op(fs: &FusedSpec) -> Option<usize> {
    use BinCode::{Add, Div, Mul, Sub};
    let r = fs.reduce.as_ref().filter(|r| r.trail == 1)?;
    let mi = fs.micro.len().checked_sub(1)?;
    let (out, kinds_ok) = match &fs.micro[mi] {
        MicroOp::Bin { op, out, .. } => (
            out,
            matches!(op, Add | Sub | Mul | Div) && matches!(r.op, Add | Mul)
                || op.is_comparison() && r.op == Add,
        ),
        // A superop scaled by a scalar (`(a op1 b) op2 s`, either order),
        // folded into a sum.
        MicroOp::Bin2 {
            op1,
            op2,
            c: MRef::Scal(_),
            out,
            ..
        } => (
            out,
            matches!(op1, Add | Sub | Mul | Div) && matches!(op2, Mul | Div) && r.op == Add,
        ),
        _ => return None,
    };
    let ok = *out == r.reg
        && kinds_ok
        && fs.scan_fuse.is_empty()
        && !fs.outputs.iter().any(|&(reg, _)| reg == r.reg)
        && !fs.direct.iter().any(|&(m, _)| m as usize == mi)
        && !crate::precision::is_f32();
    ok.then_some(mi)
}

/// Whether a group's absorbed reduction writes every accumulator cell before
/// reading it (see [`fold_chunk`] and [`fold_chunk_trail`]), so nothing
/// seeds it: the group visits at least one leading position, or it folds
/// trailing axes within windows of whole output cells.
pub(super) fn seeds_itself(fs: &FusedSpec) -> bool {
    fs.reduce.as_ref().is_some_and(|r| {
        r.trail != 1 || r.n_inner > 0 && fs.shape.iter().product::<usize>() >= r.n_inner
    })
}

/// The strip-mined chunk loop of [`exec_fused`], monomorphized per SIMD
/// level through the `#[target_feature]` wrappers below (`#[inline(always)]`
/// so each wrapper compiles the WHOLE loop nest — micro-op dispatch, chunk
/// kernels and stores — under its feature set).
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn exec_fused_runs(
    bin2_chunk: Bin2Chunk,
    fs: &FusedSpec,
    svals: &[f64],
    bases: &[*const f64],
    outs: &[(GroupIx, *mut f64)],
    red: *mut f64,
    idx: &[Option<IndexTable>],
    fregs: &mut [f64],
    cursor: &mut RunCursor,
    win: Window,
) {
    let rp = fregs.as_mut_ptr();
    let cs = FCHUNK;
    // Scan fusions run under Float64 only (their loop composes the f64
    // arithmetic directly); otherwise the three passes run as written.
    let scan_fused = !fs.scan_fuse.is_empty() && !crate::precision::is_f32();
    // The last micro-op folded straight into the reduction, if it can be.
    let fold_op = fold_fused_op(fs);
    // A one-op reduction with no live-out elementwise outputs can read an
    // in-range index table in the fold itself. Other users still need the
    // ordinary loaded chunk, including a gather read by both operands.
    let fold_index = (fold_op == Some(0) && fs.outputs.is_empty())
        .then(|| match fs.micro.first() {
            Some(MicroOp::Bin { a, b, .. } | MicroOp::Bin2 { a, b, .. }) if a != b => {
                [a, b].into_iter().find_map(|r| match *r {
                    MRef::In(i) if idx.get(i as usize)?.as_ref()?.all_in => Some(i as usize),
                    _ => None,
                })
            }
            _ => None,
        })
        .flatten();
    debug_assert!(fs.direct.windows(2).all(|w| w[0].0 < w[1].0));
    // The outputs a micro-op stores directly (no end-of-chunk copy).
    let direct_mask = fs
        .direct
        .iter()
        .filter(|&&(_, k)| k < 128)
        .fold(0u128, |m, &(_, k)| m | 1 << k);
    let is_direct = |k: usize| {
        if k < 128 {
            direct_mask >> k & 1 != 0
        } else {
            fs.direct.iter().any(|&(_, d)| d as usize == k)
        }
    };
    let RunCursor {
        frames,
        in_delta,
        in_off,
        carries,
        reads,
        ..
    } = cursor;
    // Every scan restarts at the first element of a lane the walk visits,
    // so the carries need no reset here; size them only. A group that visits
    // its rows from the last runs one window per row, each continuing the
    // carries the row before it left.
    let n_carries = n_scans(fs);
    if carries.len() != n_carries {
        carries.clear();
        carries.resize(n_carries, 0.0);
    }
    // The reads whose box repeats (`ChunkGather::repeat`) laid out once, a
    // period past a chunk's length, so that every chunk is a window of the
    // layout; when the window is too short to pay for it they are gathered
    // chunk by chunk like any other.
    let n_win = win.len(fs.n_elems());
    reads.clear();
    for (i, inp) in fs.inputs.iter().enumerate() {
        let mut read = ChunkRead {
            period: 0,
            ptr: std::ptr::null(),
        };
        if let Some(g) = inp.gather.as_deref().filter(|g| !g.whole) {
            let dst = unsafe { rp.add(inp.load_reg as usize * cs) };
            read.ptr = dst;
            read.period = repeat_period(inp, g, n_win, win.tiled_pre_out);
            if read.period != 0 {
                // SAFETY: the whole source is ready, and the input holds two
                // dedicated registers (at least one period plus a chunk).
                unsafe { g.fill_repeated(bases[i], read.period + cs, dst) };
            }
        }
        reads.push(read);
    }
    // One chunk: `c` elements at flat box offset `at`, `done` elements
    // into a run whose shifted inputs start at `in_off`.
    macro_rules! chunk {
        ($in_off:expr, $done:expr, $at:expr, $c:expr) => {{
            let (in_off, done, at, c): (&[i64], usize, usize, usize) = ($in_off, $done, $at, $c);
            // Pre-load strided shifted inputs into their dedicated chunk
            // registers (a ghost run needs no load — reads resolve to 0.0).
            for (i, inp) in fs.inputs.iter().enumerate() {
                if inp.load_reg == GroupIx::MAX || fold_index == Some(i) {
                    continue;
                }
                // A gather read through its plan, one chunk at a time.
                if let Some(g) = inp.gather.as_deref()
                    && !g.whole
                {
                    let read = &mut reads[i];
                    if read.period == 0 {
                        unsafe { g.fill(bases[i], at, c, read.ptr.cast_mut()) };
                    } else {
                        read.ptr = unsafe { rp.add(inp.load_reg as usize * cs + at % read.period) };
                    }
                    continue;
                }
                // A folded data-subscript gather: one random read per element,
                // through the subscript array's aligned chunk.
                if let Some(fi) = inp.index {
                    if let Some(Some(t)) = idx.get(i) {
                        unsafe {
                            let dst = std::slice::from_raw_parts_mut(
                                rp.add(inp.load_reg as usize * cs),
                                c,
                            );
                            let pos = &t.pos[at..at + c];
                            let src = bases[i];
                            if t.all_in {
                                for (d, &p) in dst.iter_mut().zip(pos) {
                                    *d = *src.add(p as usize);
                                }
                            } else {
                                for (d, &p) in dst.iter_mut().zip(pos) {
                                    *d = if p == GATHER_GHOST {
                                        0.0
                                    } else {
                                        *src.add(p as usize)
                                    };
                                }
                            }
                        }
                        continue;
                    }
                    unsafe {
                        let dst = rp.add(inp.load_reg as usize * cs);
                        let sub = bases[fi.by as usize].add(at);
                        let src = bases[i];
                        if fi.s_inner == 0 {
                            let src = src.add(fi.base);
                            for k in 0..c {
                                *dst.add(k) = match data_subscript(*sub.add(k), fi.n) {
                                    Some(p) => *src.add(p * fi.s_data),
                                    None => 0.0,
                                };
                            }
                        } else {
                            // The innermost position, carried instead of
                            // divided out per element.
                            let mut j = (at % fi.period) * fi.s_inner + fi.base;
                            let wrap = fi.period * fi.s_inner + fi.base;
                            for k in 0..c {
                                *dst.add(k) = match data_subscript(*sub.add(k), fi.n) {
                                    Some(p) => *src.add(p * fi.s_data + j),
                                    None => 0.0,
                                };
                                j += fi.s_inner;
                                if j == wrap {
                                    j = fi.base;
                                }
                            }
                        }
                    }
                    continue;
                }
                let sx = inp.shifted_ix.expect("load_reg implies shifted");
                let o = in_off[sx as usize];
                if o == GHOST_OFF {
                    continue;
                }
                unsafe {
                    let dst = rp.add(inp.load_reg as usize * cs);
                    let base =
                        bases[i].offset(o as isize + done as isize * inp.elem_stride as isize);
                    for k in 0..c {
                        *dst.add(k) = *base.offset(k as isize * inp.elem_stride as isize);
                    }
                }
            }
            let msrc = |m: &MRef| -> MSrc {
                match m {
                    MRef::Reg(r) => MSrc::P(unsafe { rp.add(*r as usize * cs) as *const f64 }),
                    MRef::Scal(i) => MSrc::C(svals[*i as usize]),
                    MRef::In(i) => {
                        let inp = &fs.inputs[*i as usize];
                        match inp.shifted_ix {
                            None if inp.gather.as_deref().is_some_and(|g| !g.whole) => {
                                MSrc::P(reads[*i as usize].ptr)
                            }
                            None if inp.index.is_some() => {
                                MSrc::P(unsafe { rp.add(inp.load_reg as usize * cs) })
                            }
                            None => MSrc::P(unsafe { bases[*i as usize].add(at) }),
                            Some(s) => {
                                let o = in_off[s as usize];
                                if o == GHOST_OFF {
                                    MSrc::C(0.0)
                                } else if inp.load_reg != GroupIx::MAX {
                                    MSrc::P(unsafe {
                                        rp.add(inp.load_reg as usize * cs) as *const f64
                                    })
                                } else if inp.elem_stride == 0 {
                                    // Constant along the run: one source
                                    // element, broadcast like a scalar.
                                    MSrc::C(unsafe { *bases[*i as usize].offset(o as isize) })
                                } else {
                                    MSrc::P(unsafe {
                                        bases[*i as usize].offset(o as isize + done as isize)
                                    })
                                }
                            }
                        }
                    }
                }
            };
            let fold_src = |m: &MRef| match *m {
                MRef::In(i) if fold_index == Some(i as usize) => {
                    let i = i as usize;
                    let t = idx[i].as_ref().expect("the selected index table");
                    FoldSrc::Indexed {
                        src: bases[i],
                        pos: &t.pos[at..at + c],
                    }
                }
                _ => FoldSrc::Plain(msrc(m)),
            };
            // Where micro-op `mi` writes: its register, or straight into its
            // output when it is that output's last writer and nothing after
            // it reads the register (`FusedSpec::direct`).
            // `direct` is in ascending micro-op order, and the micro loop asks
            // in that order too, so a cursor finds each entry in one step; a
            // query behind the cursor (a scan fusion asks for its post-op
            // first) starts over.
            let dnext = std::cell::Cell::new(0usize);
            let dst_of = |mi: usize, out: GroupIx| -> *mut f64 {
                let d = &fs.direct;
                let mut p = dnext.get();
                if p > 0 && d[p - 1].0 as usize >= mi {
                    p = 0;
                }
                while p < d.len() && (d[p].0 as usize) < mi {
                    p += 1;
                }
                dnext.set(p);
                if p < d.len() && d[p].0 as usize == mi {
                    let o = outs[d[p].1 as usize].1;
                    if !o.is_null() {
                        return unsafe { o.add(at) };
                    }
                }
                unsafe { rp.add(out as usize * cs) }
            };
            // The `taken_branch` spans (`FusedSpec::skips`): a span no
            // element of this chunk takes is stepped over.
            let mut skip_k = 0usize;
            let mut next_mi = 0usize;
            while next_mi < fs.micro.len() {
                let mi = next_mi;
                next_mi += 1;
                let op = &fs.micro[mi];
                let mut skipped = false;
                while let Some(k) = fs.skips.get(skip_k).filter(|k| k.at as usize == mi) {
                    skip_k += 1;
                    // SAFETY: the condition register or input holds the
                    // chunk's `c` values (the select reads it there).
                    if !unsafe { chunk_takes(msrc(&k.cond), c, k.when) } {
                        let end = (k.at + k.len) as usize;
                        next_mi = end;
                        while fs.skips.get(skip_k).is_some_and(|k| (k.at as usize) < end) {
                            skip_k += 1;
                        }
                        skipped = true;
                        break;
                    }
                }
                if skipped {
                    continue;
                }
                if fold_op == Some(mi) {
                    continue;
                }
                if scan_fused {
                    let mut role = None;
                    for f in &fs.scan_fuse {
                        let s = f.scan as usize;
                        if f.pre && s == mi + 1 || f.post && s + 1 == mi {
                            role = Some(None);
                        } else if s == mi {
                            role = Some(Some(*f));
                        }
                    }
                    match role {
                        // Absorbed into its scan's loop.
                        Some(None) => continue,
                        Some(Some(f)) => {
                            let MicroOp::Scan {
                                op: sop,
                                a,
                                init,
                                inclusive,
                                row,
                                carry,
                                out,
                                ..
                            } = op
                            else {
                                unreachable!("a scan fusion names a scan")
                            };
                            let pre = f.pre.then(|| match &fs.micro[mi - 1] {
                                MicroOp::Bin { op, a, b, .. } => (*op, msrc(a), msrc(b)),
                                _ => unreachable!("a fused pre-op is a Bin"),
                            });
                            let (post, dst) = if f.post {
                                let MicroOp::Bin {
                                    op,
                                    a,
                                    b,
                                    out: pout,
                                } = &fs.micro[mi + 1]
                                else {
                                    unreachable!("a fused post-op is a Bin")
                                };
                                // `swap`: the scan's value is the right operand.
                                let swap = *b == MRef::Reg(*out);
                                let other = if swap { msrc(a) } else { msrc(b) };
                                (Some((*op, other, swap)), dst_of(mi + 1, *pout))
                            } else {
                                (None, dst_of(mi, *out))
                            };
                            let src = if f.pre { MSrc::C(0.0) } else { msrc(a) };
                            // The scan's own value, when it is also a live-out
                            // that this call stores.
                            let keep = (f.keep
                                && outs.iter().any(|o| o.0 == *out && !o.1.is_null()))
                            .then(|| dst_of(mi, *out));
                            unsafe {
                                fch_scan_fused(
                                    dst,
                                    c,
                                    at,
                                    *row as usize,
                                    *init,
                                    *inclusive,
                                    &mut carries[*carry as usize],
                                    *sop,
                                    pre,
                                    src,
                                    post,
                                    keep,
                                )
                            };
                            continue;
                        }
                        None => {}
                    }
                }
                match op {
                    MicroOp::Bin { op, a, b, out } => {
                        let (a, b) = (msrc(a), msrc(b));
                        let dst = dst_of(mi, *out);
                        // Monomorphized over the shared table — the same
                        // kernel bodies as the unfused `Instr::Bin` arm.
                        macro_rules! chunk {
                            ($f:expr) => {
                                unsafe { fch2(dst, c, a, b, $f) }
                            };
                        }
                        dispatch_bin_kernel!(op, chunk);
                    }
                    MicroOp::Un { op, a, out } => {
                        let a = msrc(a);
                        let dst = dst_of(mi, *out);
                        macro_rules! chunk {
                            ($f:expr) => {
                                unsafe { fch1(dst, c, a, $f) }
                            };
                        }
                        dispatch_un_kernel!(op, chunk);
                    }
                    MicroOp::Neg { a, out } => {
                        let a = msrc(a);
                        unsafe { fch1(dst_of(mi, *out), c, a, |x| -x) };
                    }
                    MicroOp::Select { cond, a, b, out } => {
                        let (cv, av, bv) = (msrc(cond), msrc(a), msrc(b));
                        unsafe { fch_sel(dst_of(mi, *out), c, cv, av, bv) };
                    }
                    MicroOp::Mov { a, out } => {
                        let a = msrc(a);
                        unsafe { fch1(dst_of(mi, *out), c, a, |x| x) };
                    }
                    MicroOp::Load { a, src, out } => {
                        let fi = fs.inputs[*src as usize]
                            .index
                            .expect("a Load reads a folded index gather");
                        let a = msrc(a);
                        unsafe { fch_load(dst_of(mi, *out), c, at, a, bases[*src as usize], &fi) };
                    }
                    MicroOp::Scan {
                        op,
                        a,
                        init,
                        inclusive,
                        reverse,
                        row,
                        post,
                        carry,
                        out,
                    } => {
                        let a = msrc(a);
                        let dst = dst_of(mi, *out);
                        let (row, post, init, inclusive, reverse) =
                            (*row as usize, *post as usize, *init, *inclusive, *reverse);
                        let cv = &mut carries[*carry as usize..*carry as usize + post];
                        if post == 1 {
                            debug_assert!(!reverse, "a reverse scan has lanes");
                            let cv = &mut cv[0];
                            macro_rules! chunk {
                                ($f:expr) => {
                                    unsafe { fch_scan(dst, c, at, a, row, init, inclusive, cv, $f) }
                                };
                            }
                            dispatch_bin_kernel!(op, chunk);
                        } else {
                            macro_rules! chunk {
                                ($f:expr) => {
                                    unsafe {
                                        fch_scan_lanes(
                                            dst, c, at, a, row, post, init, inclusive, reverse, cv,
                                            $f,
                                        )
                                    }
                                };
                            }
                            dispatch_bin_kernel!(op, chunk);
                        }
                    }
                    MicroOp::Bin2 {
                        op1,
                        a,
                        b,
                        op2,
                        c: c3,
                        swap,
                        out,
                    } => {
                        let (av, bv, cv) = (msrc(a), msrc(b), msrc(c3));
                        let dst = dst_of(mi, *out);
                        unsafe { bin2_chunk(dst, c, av, bv, cv, *op1, *op2, *swap) };
                    }
                }
            }
            for (k, &(reg, optr)) in outs.iter().enumerate() {
                if optr.is_null() || is_direct(k) {
                    continue;
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        rp.add(reg as usize * cs) as *const f64,
                        optr.add(at),
                        c,
                    );
                }
            }
            if let Some(r) = &fs.reduce {
                if let Some(MicroOp::Bin2 {
                    op1,
                    a,
                    b,
                    op2,
                    c: MRef::Scal(z),
                    swap,
                    ..
                }) = fold_op.map(|mi| &fs.micro[mi])
                {
                    let (a, b, z) = (fold_src(a), fold_src(b), svals[*z as usize]);
                    use BinCode::{Add, Div, Mul, Sub};
                    // `g` composes the superop's two kernels in its order.
                    macro_rules! ff {
                        ($f1:expr, $f2:expr) => {{
                            let (f1, f2) = ($f1, $f2);
                            if *swap {
                                unsafe {
                                    fold_chunk_bin(
                                        red,
                                        r.n_inner,
                                        at,
                                        r.init,
                                        &a,
                                        &b,
                                        c,
                                        move |x, y| f2(z, f1(x, y)),
                                        |x: f64, y: f64| x + y,
                                    )
                                }
                            } else {
                                unsafe {
                                    fold_chunk_bin(
                                        red,
                                        r.n_inner,
                                        at,
                                        r.init,
                                        &a,
                                        &b,
                                        c,
                                        move |x, y| f2(f1(x, y), z),
                                        |x: f64, y: f64| x + y,
                                    )
                                }
                            }
                        }};
                    }
                    let add = |x: f64, y: f64| x + y;
                    let sub = |x: f64, y: f64| x - y;
                    let mul = |x: f64, y: f64| x * y;
                    let div = |x: f64, y: f64| x / y;
                    match (op1, op2) {
                        (Add, Mul) => ff!(add, mul),
                        (Sub, Mul) => ff!(sub, mul),
                        (Mul, Mul) => ff!(mul, mul),
                        (Div, Mul) => ff!(div, mul),
                        (Add, Div) => ff!(add, div),
                        (Sub, Div) => ff!(sub, div),
                        (Mul, Div) => ff!(mul, div),
                        (Div, Div) => ff!(div, div),
                        other => unreachable!(
                            "fold fusion admits a + - * / then * / superop ({other:?})"
                        ),
                    }
                } else if let Some(MicroOp::Bin { op, a, b, .. }) = fold_op.map(|mi| &fs.micro[mi])
                {
                    let (a, b) = (fold_src(a), fold_src(b));
                    use BinCode::{Add, Div, Eq, Ge, Gt, Le, Lt, Mul, Ne, Sub};
                    macro_rules! ff {
                        ($g:expr, $f:expr) => {
                            unsafe { fold_chunk_bin(red, r.n_inner, at, r.init, &a, &b, c, $g, $f) }
                        };
                    }
                    let add = |x: f64, y: f64| x + y;
                    let sub = |x: f64, y: f64| x - y;
                    let mul = |x: f64, y: f64| x * y;
                    let div = |x: f64, y: f64| x / y;
                    match (op, &r.op) {
                        (Add, Add) => ff!(add, add),
                        (Sub, Add) => ff!(sub, add),
                        (Mul, Add) => ff!(mul, add),
                        (Div, Add) => ff!(div, add),
                        (Add, Mul) => ff!(add, mul),
                        (Sub, Mul) => ff!(sub, mul),
                        (Mul, Mul) => ff!(mul, mul),
                        (Div, Mul) => ff!(div, mul),
                        (Eq, Add) => ff!(|x, y| flag(x == y), add),
                        (Ne, Add) => ff!(|x, y| flag(x != y), add),
                        (Lt, Add) => ff!(|x, y| flag(x < y), add),
                        (Le, Add) => ff!(|x, y| flag(x <= y), add),
                        (Gt, Add) => ff!(|x, y| flag(x > y), add),
                        (Ge, Add) => ff!(|x, y| flag(x >= y), add),
                        other => unreachable!("unsupported folded reduction ({other:?})"),
                    }
                } else if r.trail != 1 {
                    let v = unsafe { rp.add(r.reg as usize * cs) as *const f64 };
                    macro_rules! fold {
                        ($f:expr) => {
                            unsafe { fold_chunk_trail(red, r.trail, at, r.init, v, c, $f) }
                        };
                    }
                    dispatch_bin_kernel!(&r.op, fold);
                } else {
                    let v = unsafe { rp.add(r.reg as usize * cs) as *const f64 };
                    macro_rules! fold {
                        ($f:expr) => {
                            unsafe { fold_chunk(red, r.n_inner, at, r.init, v, c, $f) }
                        };
                    }
                    dispatch_bin_kernel!(&r.op, fold);
                }
            }
        }};
    }
    // A reduction over a few leading positions, one run each, folds each
    // chunk of its accumulator for every position before moving on, so the
    // accumulator chunk stays in the fastest cache; each output still folds
    // its terms in ascending position order.
    let mut interleaved = fs
        .interleave
        .as_ref()
        .zip(fs.reduce.as_ref())
        .map(|(runs, r)| {
            let (lo, hi) = if win.period == 0 {
                (0, r.n_inner)
            } else {
                (win.lo, win.hi.min(r.n_inner))
            };
            (lo..hi).step_by(cs).flat_map(move |done| {
                let c = (hi - done).min(cs);
                runs.iter()
                    .map(move |run| (run.in_off.as_slice(), done, run.out_off as usize, c))
            })
        });
    // Walk the schedule in execution order: a `Repeat` opens a frame over
    // its body, and each time the walk reaches the body's end it either
    // steps every offset once more and goes back to the body's start, or
    // (the last repetition done) takes the steps back off and closes.
    let nodes = &fs.schedule.nodes;
    if interleaved.is_none() {
        frames.clear();
        in_delta.clear();
        in_delta.resize(n_shifted(fs), 0);
        in_off.clear();
        in_off.resize(in_delta.len(), 0);
    }
    let mut out_delta = 0i64;
    let mut i = 0usize;
    // Elements of the schedule before node `i` (executed or stepped over).
    let mut g = 0usize;
    let mut next_run = |in_off: &mut [i64]| loop {
        if win.period == 0 && g >= win.hi {
            break None;
        }
        while let Some(fr) = frames.last_mut()
            && i == fr.end
        {
            let RunNode::Repeat {
                count,
                body,
                out_step,
                in_step,
            } = &nodes[fr.node]
            else {
                unreachable!("a frame is opened by a Repeat node")
            };
            fr.left -= 1;
            if fr.left > 0 {
                out_delta += out_step;
                for (d, s) in in_delta.iter_mut().zip(in_step) {
                    *d += s;
                }
                i = fr.end - *body as usize;
                break;
            }
            let back = *count as i64 - 1;
            out_delta -= back * out_step;
            for (d, s) in in_delta.iter_mut().zip(in_step) {
                *d -= back * s;
            }
            frames.pop();
        }
        let run = match nodes.get(i) {
            None => break None,
            Some(RunNode::Repeat {
                count,
                body,
                out_step,
                in_step,
            }) => {
                let rep = win.node_elems[i];
                let span = rep * *count as usize;
                if win.period == 0 && g + span <= win.lo {
                    // Wholly before the window: step over the subtree.
                    g += span;
                    i += 1 + *body as usize;
                    continue;
                }
                // Whole repetitions before the window are stepped over at
                // once; the frame then counts down only the rest, and closing
                // it still takes back `count - 1` steps in all.
                let skip = if win.period == 0 && win.lo > g {
                    (win.lo - g) / rep
                } else {
                    0
                };
                if skip > 0 {
                    out_delta += skip as i64 * out_step;
                    for (d, s) in in_delta.iter_mut().zip(in_step) {
                        *d += skip as i64 * s;
                    }
                    g += skip * rep;
                }
                frames.push(RepeatFrame {
                    node: i,
                    end: i + 1 + *body as usize,
                    left: *count - skip as u32,
                });
                i += 1;
                continue;
            }
            Some(RunNode::Run(run)) => run,
        };
        i += 1;
        let len = run.len as usize;
        let g0 = g;
        g += len;
        let Some(first) = win.piece(g0, len, 0) else {
            continue;
        };
        for ((o, &r), &d) in in_off.iter_mut().zip(&run.in_off).zip(in_delta.iter()) {
            *o = if r == GHOST_OFF { r } else { r + d };
        }
        let out_off = (run.out_off as i64 + out_delta) as usize;
        break Some((g0, len, out_off, first));
    };

    // Keep a single expansion of the chunk kernels per SIMD level. An
    // interleaved run contributes just one chunk here, a scheduled run
    // contributes all the pieces of the window that intersect it.
    loop {
        let (offsets, out_off, mut done, mut end, scheduled) =
            if let Some(chunks) = &mut interleaved {
                let Some((offsets, done, out_off, c)) = chunks.next() else {
                    break;
                };
                (offsets, out_off, done, done + c, None)
            } else {
                let Some((g0, len, out_off, (done, end))) = next_run(in_off) else {
                    break;
                };
                (in_off.as_slice(), out_off, done, end, Some((g0, len)))
            };
        loop {
            while done < end {
                let c = (end - done).min(cs);
                chunk!(offsets, done, out_off + done, c);
                done += c;
            }
            let Some((g0, len)) = scheduled else { break };
            let Some(next) = win.piece(g0, len, end) else {
                break;
            };
            (done, end) = next;
        }
    }
}

// Each Bin2 pair expands to both operand orders and all pointer/broadcast
// combinations. Compile that table once per SIMD level instead of inlining
// it into both run schedules and the frames loop. The caller supplies the
// matching function so the kernels retain the caller's target features.
type Bin2Chunk = unsafe fn(*mut f64, usize, MSrc, MSrc, MSrc, BinCode, BinCode, bool);

macro_rules! bin2_entry {
    ($name:ident $(, $features:literal)?) => {
        $(#[target_feature(enable = $features)])?
        #[inline(never)]
        #[allow(clippy::too_many_arguments)]
        unsafe fn $name(
            dst: *mut f64, c: usize, a: MSrc, b: MSrc, v: MSrc,
            op1: BinCode, op2: BinCode, swap: bool,
        ) {
            unsafe { bin2_kernel(dst, c, a, b, v, op1, op2, swap) }
        }
    };
}

bin2_entry!(bin2_generic);
#[cfg(target_arch = "x86_64")]
bin2_entry!(bin2_avx2, "avx2");
#[cfg(target_arch = "x86_64")]
bin2_entry!(bin2_avx512, "avx512f,avx512vl,avx512dq,avx512bw");

/// One chunk of a [`MicroOp::Bin2`] superop:
/// `t = op1(a, b); dst = swap ? op2(c, t) : op2(t, c)`, the two kernels
/// applied in that order (never contracted).
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
#[allow(clippy::too_many_arguments)]
unsafe fn bin2_kernel(
    dst: *mut f64,
    c: usize,
    av: MSrc,
    bv: MSrc,
    cv: MSrc,
    op1: BinCode,
    op2: BinCode,
    swap: bool,
) {
    // Under `element_type: "Float32"` the monomorphized
    // closures below are hand-copied f64 arithmetic that
    // never sees the precision, so compose the SAME two
    // kernels in the SAME order out of the shared,
    // precision-aware table instead. Float64 falls through
    // to the untouched match.
    if crate::precision::is_f32() {
        let f1 = binary_kernel_of(op1);
        let f2 = binary_kernel_of(op2);
        if swap {
            unsafe { fch3(dst, c, av, bv, cv, |x, y, z| f2(z, f1(x, y))) };
        } else {
            unsafe { fch3(dst, c, av, bv, cv, |x, y, z| f2(f1(x, y), z)) };
        }
        return;
    }
    // Monomorphized composition of the same two kernel
    // bodies, applied in the same order (t = op1(a, b);
    // out = swap ? op2(c, t) : op2(t, c)).
    macro_rules! b2 {
        ($f1:expr, $f2:expr) => {
            if swap {
                unsafe { fch3(dst, c, av, bv, cv, |x, y, z| $f2(z, $f1(x, y))) }
            } else {
                unsafe { fch3(dst, c, av, bv, cv, |x, y, z| $f2($f1(x, y), z)) }
            }
        };
    }
    with_bin2_kernels!(op1, op2, b2);
}

/// Baseline-codegen instantiation of the fused chunk loop.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn exec_fused_runs_generic(
    fs: &FusedSpec,
    svals: &[f64],
    bases: &[*const f64],
    outs: &[(GroupIx, *mut f64)],
    red: *mut f64,
    idx: &[Option<IndexTable>],
    fregs: &mut [f64],
    cursor: &mut RunCursor,
    win: Window,
) {
    unsafe {
        exec_fused_runs(
            bin2_generic,
            fs,
            svals,
            bases,
            outs,
            red,
            idx,
            fregs,
            cursor,
            win,
        )
    }
}

/// AVX2 clone: identical Rust source compiled under `avx2` (+`fma` is NOT
/// enabled — LLVM must not contract mul+add into fused multiply-add, which
/// would change bits). Reached only when `is_x86_feature_detected!` proved
/// support, so the `unsafe` target-feature contract holds.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn exec_fused_runs_avx2(
    fs: &FusedSpec,
    svals: &[f64],
    bases: &[*const f64],
    outs: &[(GroupIx, *mut f64)],
    red: *mut f64,
    idx: &[Option<IndexTable>],
    fregs: &mut [f64],
    cursor: &mut RunCursor,
    win: Window,
) {
    unsafe {
        exec_fused_runs(
            bin2_avx2, fs, svals, bases, outs, red, idx, fregs, cursor, win,
        )
    }
}

/// AVX-512 clone (f+vl+dq+bw, all runtime-checked), selected only on request
/// (see `simd_level`): LLVM vectorizes these loops in 512-bit registers.
#[cfg(target_arch = "x86_64")]
#[target_feature(
    enable = "avx512f",
    enable = "avx512vl",
    enable = "avx512dq",
    enable = "avx512bw"
)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn exec_fused_runs_avx512(
    fs: &FusedSpec,
    svals: &[f64],
    bases: &[*const f64],
    outs: &[(GroupIx, *mut f64)],
    red: *mut f64,
    idx: &[Option<IndexTable>],
    fregs: &mut [f64],
    cursor: &mut RunCursor,
    win: Window,
) {
    unsafe {
        exec_fused_runs(
            bin2_avx512,
            fs,
            svals,
            bases,
            outs,
            red,
            idx,
            fregs,
            cursor,
            win,
        )
    }
}

/// The SINGLE definition of micro-op scalar semantics: one element of one
/// [`MicroOp`], evaluated over a scalar register file. The cold per-element
/// reference executor (`refexec`, test-only) dispatches through this
/// function, so it cannot drift from what it checks. The hot
/// chunked executor ([`exec_fused_runs`]) applies the SAME kernels in the
/// same per-element order through its monomorphized chunk loops (a structure
/// a scalar evaluator cannot back without disturbing it); the A/B tests and
/// `simd_clone_bit_identity` pin it bit-identical to this definition.
///
/// Semantics (see [`MicroOp`] for the full contract):
/// * `Bin`/`Un` apply [`binary_kernel_of`] / [`unary_kernel_of`] — the same
///   fn-pointer tables the unfused instructions dispatch through.
/// * `Neg` is `x → -x`, NOT `0 - x` (which differs on signed zero).
/// * `Bin2` operand orientation: the fused intermediate always feeds the
///   NEXT kernel, and `swap` records which SIDE it enters on —
///   `t = op1(a, b); out = swap ? op2(c, t) : op2(t, c)`. The constituent
///   kernels are applied strictly
///   in order — never contracted into a hardware FMA, which would change
///   bits.
/// * `Scan` folds into `carries[carry + at % post]`, restarting at `init`
///   where the element's flat box offset `at` is at step 0 of its lane; the
///   caller visits the box in ascending flat order.
/// * `get` resolves an [`MRef`] operand (register / broadcast scalar / array
///   input at the current element, including the [`GHOST_OFF`] `+0.0` read).
///   Operand reads are pure, so `Select` reading only the taken operand is
///   value-identical to the chunked executor's load-both blend.
///
/// Test-only since the chunked executor became the only production one: its
/// single caller is the reference executor that checks it.
#[cfg(test)]
#[inline(always)]
pub(in crate::simulate_array::tape) fn eval_micro_op(
    op: &MicroOp,
    regs: &mut [f64],
    at: usize,
    carries: &mut [f64],
    get: impl Fn(&MRef, &[f64]) -> f64,
    load: impl Fn(GroupIx, f64) -> f64,
) {
    match op {
        MicroOp::Load { a, src, out } => {
            regs[*out as usize] = load(*src, get(a, regs));
        }
        MicroOp::Bin { op, a, b, out } => {
            regs[*out as usize] = binary_kernel_of(*op)(get(a, regs), get(b, regs));
        }
        MicroOp::Un { op, a, out } => {
            regs[*out as usize] = unary_kernel_of(*op)(get(a, regs));
        }
        MicroOp::Neg { a, out } => {
            regs[*out as usize] = -get(a, regs);
        }
        MicroOp::Select { cond, a, b, out } => {
            regs[*out as usize] = if get(cond, regs) != 0.0 {
                get(a, regs)
            } else {
                get(b, regs)
            };
        }
        MicroOp::Mov { a, out } => {
            regs[*out as usize] = get(a, regs);
        }
        MicroOp::Scan {
            op,
            a,
            init,
            inclusive,
            reverse,
            row,
            post,
            carry,
            out,
        } => {
            let (row, post) = (*row as usize, *post as usize);
            let acc = &mut carries[*carry as usize + at % post];
            let first = if *reverse { row - 1 } else { 0 };
            if (at / post) % row == first {
                *acc = *init;
            }
            let x = get(a, regs);
            if *inclusive {
                *acc = binary_kernel_of(*op)(*acc, x);
                regs[*out as usize] = *acc;
            } else {
                regs[*out as usize] = *acc;
                *acc = binary_kernel_of(*op)(*acc, x);
            }
        }
        MicroOp::Bin2 {
            op1,
            a,
            b,
            op2,
            c,
            swap,
            out,
        } => {
            let t = binary_kernel_of(*op1)(get(a, regs), get(b, regs));
            let cv = get(c, regs);
            regs[*out as usize] = if *swap {
                binary_kernel_of(*op2)(cv, t)
            } else {
                binary_kernel_of(*op2)(t, cv)
            };
        }
    }
}

/// `MicroOp::Load` over a chunk: element `k` (box offset `at + k`) reads
/// `src` at the data position subscript `a` names, through `fi`, or the
/// zero ghost.
///
/// # Safety
/// `dst` must hold `c` elements, an array `a` must hold them too, and `src`
/// must address the gather's `fi.src_len` elements.
#[cfg_attr(not(all(target_arch = "wasm32", debug_assertions)), inline(always))]
unsafe fn fch_load(dst: *mut f64, c: usize, at: usize, a: MSrc, src: *const f64, fi: &FoldedIndex) {
    let (n, s_data) = (fi.n, fi.s_data);
    if fi.s_inner == 0 {
        let src = unsafe { src.add(fi.base) };
        let one = |v: f64| match data_subscript(v, n) {
            Some(p) => unsafe { *src.add(p * s_data) },
            None => 0.0,
        };
        match a {
            MSrc::P(sub) => {
                for k in 0..c {
                    unsafe { *dst.add(k) = one(*sub.add(k)) };
                }
            }
            MSrc::C(v) => {
                let x = one(v);
                for k in 0..c {
                    unsafe { *dst.add(k) = x };
                }
            }
        }
        return;
    }
    // The innermost position, carried instead of divided out per element.
    let (s_inner, base) = (fi.s_inner, fi.base);
    let wrap = fi.period * s_inner + base;
    let mut j = (at % fi.period) * s_inner + base;
    let mut k = 0usize;
    while k < c {
        // A stretch with no wrap inside it.
        let len = ((wrap - j) / s_inner).min(c - k);
        let row = unsafe { src.add(j) };
        match a {
            MSrc::P(sub) => {
                for q in 0..len {
                    let v = unsafe { *sub.add(k + q) };
                    let x = match data_subscript(v, n) {
                        Some(p) => unsafe { *row.add(p * s_data + q * s_inner) },
                        None => 0.0,
                    };
                    unsafe { *dst.add(k + q) = x };
                }
            }
            MSrc::C(v) => {
                let p = data_subscript(v, n);
                for q in 0..len {
                    let x = match p {
                        Some(p) => unsafe { *row.add(p * s_data + q * s_inner) },
                        None => 0.0,
                    };
                    unsafe { *dst.add(k + q) = x };
                }
            }
        }
        k += len;
        j += len * s_inner;
        if j == wrap {
            j = base;
        }
    }
}

// ---------------------------------------------------------------------------
// One fused group over the frames of a batched call (`tape::batch`).
// ---------------------------------------------------------------------------

/// Whether fused group `fs` runs over all the frames of a batched execution
/// at once ([`exec_fused_frames`]): elementwise micro-ops over aligned,
/// shifted or whole-read inputs, with no reduction, scan, folded index or
/// chunk gather. Any other group runs frame by frame.
pub(super) fn frames_ok(fs: &FusedSpec) -> bool {
    fs.reduce.is_none()
        && fs.pre.is_none()
        && fs.interleave.is_none()
        && fs.scan_fuse.is_empty()
        && fs.schedule.n_runs <= FRAMES_MAX_RUNS
        && fs
            .inputs
            .iter()
            .all(|i| i.index.is_none() && i.gather.as_deref().is_none_or(|g| g.whole))
        && fs.micro.iter().all(|m| {
            matches!(
                m,
                MicroOp::Bin { .. }
                    | MicroOp::Un { .. }
                    | MicroOp::Neg { .. }
                    | MicroOp::Select { .. }
                    | MicroOp::Mov { .. }
                    | MicroOp::Bin2 { .. }
            )
        })
}

/// Byte bounds for batched fused scratch, per context and per frame.
/// Different fused groups can grow different buffers in the same context.
pub(super) fn frame_scratch_bytes(prog: &TapeProgram, body: &[Instr]) -> (usize, usize) {
    let (mut scalars, mut inputs, mut outputs, mut whole) = (0, 0, 0, 0);
    let (mut regs, mut runs, mut run_slots) = (0, 0usize, 0);
    for ins in body {
        let Instr::Fused { spec } = *ins else {
            continue;
        };
        let spec = spec as usize;
        let fs = &prog.fused[spec];
        if !frames_ok(fs) {
            continue;
        }
        scalars = scalars.max(fs.scalars.len());
        inputs = inputs.max(fs.inputs.len());
        outputs = outputs.max(fs.outputs.len());
        let whole_reads = fs.inputs.iter().filter(|i| i.gather.is_some()).count();
        whole = whole.max(whole_reads.saturating_mul(fs.n_elems()));
        regs = regs.max(frame_regs_len(fs));
        run_slots = run_slots.max(spec + 1);
        // Every group's expanded schedule is retained. Each run also
        // allocates its shifted offsets when they spill out of SmallVec.
        let shifted = n_shifted(fs);
        let offsets = if shifted > SmallVec::<[i64; 2]>::new().inline_size() {
            shifted.saturating_mul(2 * size_of::<i64>())
        } else {
            0
        };
        runs = runs.saturating_add(
            fs.schedule
                .n_runs
                .saturating_mul(size_of::<FusedRun>().saturating_add(offsets)),
        );
    }
    // Allow for Vec growth, including an initial capacity of four entries.
    let per_frame = scalars
        .saturating_add(whole)
        .saturating_mul(size_of::<f64>())
        .saturating_add(
            inputs
                .saturating_add(outputs)
                .saturating_mul(size_of::<*const f64>()),
        )
        .saturating_mul(4);
    let per_context = regs
        .saturating_mul(2 * size_of::<f64>())
        .saturating_add(run_slots.saturating_mul(4 * size_of::<Option<Vec<FusedRun>>>()))
        .saturating_add(runs);
    (per_context, per_frame)
}

fn frame_regs_len(fs: &FusedSpec) -> usize {
    (fs.n_regs as usize + fs.inputs.len()) * FCHUNK
}

/// The most runs a group may have to run over the frames at once (its
/// schedule is kept expanded).
const FRAMES_MAX_RUNS: usize = 256;

/// The scratch of [`exec_fused_frames`], kept by a function's context. It
/// holds no register file: each share of a group's run is lent its
/// thread's ([`super::regfile`]).
#[derive(Default)]
pub(in crate::simulate_array::tape) struct FramesScratch {
    /// Frame-major: frame `k`'s scalars, inputs and outputs.
    svals: Vec<f64>,
    bases: Vec<*const f64>,
    outs: Vec<*mut f64>,
    /// Whole-read gathers, frame by frame.
    whole: Vec<f64>,
    /// Per fused group: its schedule's runs, expanded on first use.
    runs: Vec<Option<Vec<FusedRun>>>,
}

// SAFETY: the pointers are scratch, written by each group run before it
// reads them and meaningless between runs, like `FusedScratch`'s.
unsafe impl Send for FramesScratch {}

/// Run fused group `spec` of function program `prog` once over the frames
/// `envs` (frame `k`'s slab `slab_of(k)`), for a group [`frames_ok`]
/// admits. Each frame's elements are computed by the same kernels in the
/// same order as [`exec_fused`] computes them for that frame alone; the
/// frames share every micro-op's dispatch: a chunk holds the same elements
/// of every frame side by side, each micro-op runs once over all of them,
/// and each frame's inputs are read from (and outputs written to) its own
/// storage.
///
/// Under width `ways` a group with the work splits across the pool: each
/// worker takes a range of the elements of every frame, or, when the frames
/// hold too few elements to give each worker its floor, a range of the
/// frames. The group is elementwise, so each element is still computed by
/// the same kernels from the same operands, whichever worker and chunk
/// computes it, and the result is the serial one bitwise.
///
/// # Safety
/// As for [`exec_fused`], for every frame.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn exec_fused_frames<'s>(
    spec: usize,
    prog: &TapeProgram,
    envs: &super::interp::FrameEnvs,
    slab_of: &mut dyn FnMut(usize) -> Slab<'s>,
    dy_home: &[usize],
    simd: SimdLevel,
    fx: &mut FramesScratch,
    to: Option<(usize, &[*mut f64])>,
    ways: usize,
) {
    let fs = &prog.fused[spec];
    let nk = envs.n;
    let n_el = fs.n_elems();
    let n_whole = fs
        .inputs
        .iter()
        .filter(|i| i.gather.as_deref().is_some_and(|g| g.whole))
        .count();
    let FramesScratch {
        svals,
        bases,
        outs,
        whole,
        runs,
    } = fx;
    svals.clear();
    bases.clear();
    outs.clear();
    if whole.len() < nk * n_whole * n_el {
        whole.resize(nk * n_whole * n_el, 0.0);
    }
    for k in 0..nk {
        let env = &envs.get(k);
        let slab = slab_of(k);
        for op in &fs.scalars {
            svals.push(resolve_scalar(op, env, slab));
        }
        let mut w = 0usize;
        for inp in &fs.inputs {
            let p: *const f64 = match &inp.src {
                SrcRef::Slot(s) => slab.slot(*s) as *const f64,
                SrcRef::State(ix) => super::resolve::state_ptr(env, *ix),
                SrcRef::Const(d) => env.prog.tables.const_data[*d as usize].values.as_ptr(),
            };
            match inp.gather.as_deref() {
                Some(g) if g.whole => {
                    let dst = whole[(k * n_whole + w) * n_el..].as_mut_ptr();
                    // SAFETY: the source is the input's live box; `dst`
                    // holds `n_el` elements.
                    unsafe { g.fill(p, 0, n_el, dst) };
                    bases.push(dst as *const f64);
                    w += 1;
                }
                _ => bases.push(p),
            }
        }
        for (o, &(_, slot)) in fs.outputs.iter().enumerate() {
            outs.push(match (to, dy_home.get(slot as usize)) {
                // The function's result, written into the caller's slot.
                (Some((t, targets)), _) if t == o => targets[k],
                (_, Some(&super::UNSTORED)) => std::ptr::null_mut(),
                _ => slab.slot(slot),
            });
        }
    }
    if runs.len() <= spec {
        runs.resize_with(spec + 1, || None);
    }
    let runs = runs[spec].get_or_insert_with(|| fs.schedule.expanded());
    let regs_len = frame_regs_len(fs);
    let mut regs = super::regfile::RegFile::take(regs_len);
    let w = FramesWork {
        fs,
        svals,
        bases,
        outs,
        runs,
    };
    let n_run: usize = runs.iter().map(|r| r.len as usize).sum();
    let all = FramesWindow {
        frames: 0..nk,
        elems: 0..n_run,
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cut = frames_cut(fs, nk, n_run, ways);
        if cut.ways > 1 {
            #[cfg(test)]
            super::par::note_body_split(true);
            let job = FramesJob {
                w: &w,
                main: regs.as_mut_ptr(),
                regs_len,
                precision: crate::precision::active(),
            };
            let job = &job;
            super::pool::run(cut.ways, &move |share| {
                // The whole job, not its fields (which are not `Sync`).
                let job: &FramesJob = job;
                let _p = crate::precision::enter(job.precision);
                // SAFETY: share `share` runs once per dispatch, so each
                // register file has one user; the windows of the shares are
                // disjoint, so no two write the same output element.
                // A share past the first runs with the file of the thread
                // that runs it.
                let mut own = (share != 0).then(|| super::regfile::RegFile::take(job.regs_len));
                unsafe {
                    let regs = match own.as_deref_mut() {
                        None => std::slice::from_raw_parts_mut(job.main, job.regs_len),
                        Some(r) => &mut r[..job.regs_len],
                    };
                    run_frames_window(job.w, regs, simd, &cut.window(share, nk, n_run));
                }
            });
            return;
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = ways;
    unsafe { run_frames_window(&w, &mut regs, simd, &all) }
}

/// What [`fused_frames`] runs: one group, its frames' resolved operands.
struct FramesWork<'a> {
    fs: &'a FusedSpec,
    svals: &'a [f64],
    bases: &'a [*const f64],
    outs: &'a [*mut f64],
    runs: &'a [FusedRun],
}

/// The part of a group over the frames one share computes: the frames
/// `frames`, at the positions `elems` of the group's runs laid end to end.
struct FramesWindow {
    frames: std::ops::Range<usize>,
    elems: std::ops::Range<usize>,
}

/// How a group over the frames splits: `ways` shares (1: whole), each a
/// range of the elements of every frame (`by_elems`) or a range of the
/// frames.
#[cfg(not(target_arch = "wasm32"))]
struct FramesCut {
    ways: usize,
    by_elems: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl FramesCut {
    /// Share `w`'s window of a group of `nk` frames, `n_run` elements each.
    /// Element cuts fall on multiples of a cache line of elements.
    fn window(&self, w: usize, nk: usize, n_run: usize) -> FramesWindow {
        let cut = |n: usize, k: usize, align: usize| -> usize {
            if k >= self.ways {
                n
            } else {
                (n * k / self.ways) / align * align
            }
        };
        if self.by_elems {
            FramesWindow {
                frames: 0..nk,
                elems: cut(n_run, w, 8)..cut(n_run, w + 1, 8),
            }
        } else {
            FramesWindow {
                frames: cut(nk, w, 1)..cut(nk, w + 1, 1),
                elems: 0..n_run,
            }
        }
    }
}

/// The split of a group over `nk` frames of `n_run` elements under width
/// `ways`: as wide as [`super::par::fused_ways`] makes the group's work over
/// all its frames, by elements when every share gets enough of them, else by
/// frames, at most one share a frame.
#[cfg(not(target_arch = "wasm32"))]
fn frames_cut(fs: &FusedSpec, nk: usize, n_run: usize, ways: usize) -> FramesCut {
    const WHOLE: FramesCut = FramesCut {
        ways: 1,
        by_elems: true,
    };
    if ways <= 1 {
        return WHOLE;
    }
    let w = super::par::fused_ways(
        nk.saturating_mul(n_run),
        || super::par::fused_cost(fs),
        ways,
    );
    if w <= 1 {
        return WHOLE;
    }
    // A share of the elements must still fill a few chunks' cache lines.
    let floor = if super::par::forced() { 1 } else { 64 };
    if n_run >= w * floor {
        return FramesCut {
            ways: w,
            by_elems: true,
        };
    }
    match w.min(nk) {
        0 | 1 => WHOLE,
        w => FramesCut {
            ways: w,
            by_elems: false,
        },
    }
}

/// A split group's operands and register files, shared with the pool's
/// workers.
#[cfg(not(target_arch = "wasm32"))]
struct FramesJob<'a> {
    w: &'a FramesWork<'a>,
    /// The calling thread's register file, share 0's.
    main: *mut f64,
    regs_len: usize,
    precision: crate::precision::Precision,
}

// SAFETY: the pointers address the frames' slabs, their arguments and the
// register files, which outlive the dispatch that uses them; every share
// reads the operands and writes only its own window's outputs and its own
// register file.
#[cfg(not(target_arch = "wasm32"))]
unsafe impl Sync for FramesJob<'_> {}

/// Run window `win` of group `w` through the SIMD clone `simd`.
///
/// # Safety
/// As for [`exec_fused_frames`].
unsafe fn run_frames_window(w: &FramesWork, regs: &mut [f64], simd: SimdLevel, win: &FramesWindow) {
    match simd {
        SimdLevel::Generic => unsafe { fused_frames_generic(w, regs, win) },
        #[cfg(target_arch = "x86_64")]
        SimdLevel::Avx2 => unsafe { fused_frames_avx2(w, regs, win) },
        #[cfg(target_arch = "x86_64")]
        SimdLevel::Avx512 => unsafe { fused_frames_avx512(w, regs, win) },
    }
}

#[inline(never)]
unsafe fn fused_frames_generic(w: &FramesWork, regs: &mut [f64], win: &FramesWindow) {
    unsafe { fused_frames(bin2_generic, w, regs, win) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn fused_frames_avx2(w: &FramesWork, regs: &mut [f64], win: &FramesWindow) {
    unsafe { fused_frames(bin2_avx2, w, regs, win) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(
    enable = "avx512f",
    enable = "avx512vl",
    enable = "avx512dq",
    enable = "avx512bw"
)]
unsafe fn fused_frames_avx512(w: &FramesWork, regs: &mut [f64], win: &FramesWindow) {
    unsafe { fused_frames(bin2_avx512, w, regs, win) }
}

/// How many frames [`fused_frames`] holds side by side when its longest run
/// has `longest` elements: as many as leave each frame's part of a chunk the
/// whole run, up to a whole chunk. Side by side, the frames share a
/// micro-op's dispatch, which pays while a frame has few elements; past
/// that, more frames only cut each one's elements into more, shorter kernel
/// calls.
fn frames_per_pass(longest: usize) -> usize {
    FCHUNK / longest.clamp(1, FCHUNK)
}

/// The chunk loop of [`exec_fused_frames`], over window `win`. Each run of
/// the schedule is cut into chunks of at most [`FCHUNK`] elements; each
/// micro-op is dispatched once per chunk and applied to every frame's part
/// of it in turn, its operands read in place: a register holds frame `k`'s
/// part at `k * cc`, an input is read from frame `k`'s own source, a scalar
/// is frame `k`'s value, and an output the micro-op writes last
/// (`FusedSpec::direct`) is written straight into frame `k`'s storage.
#[inline(always)]
unsafe fn fused_frames(
    bin2_chunk: Bin2Chunk,
    w: &FramesWork,
    regs: &mut [f64],
    win: &FramesWindow,
) {
    let FramesWork {
        fs,
        svals,
        bases,
        outs,
        runs,
    } = *w;
    let (f0, nk) = (win.frames.start, win.frames.end);
    let (ni, nsc, no) = (fs.inputs.len(), fs.scalars.len(), fs.outputs.len());
    let cs = FCHUNK;
    let rp = regs.as_mut_ptr();
    // Frames per pass: a register holds one chunk of every frame of a pass.
    let longest = runs.iter().map(|r| r.len as usize).max().unwrap_or(1);
    let per = (nk - f0.min(nk)).min(frames_per_pass(longest));
    let mut g0 = f0;
    while g0 < nk {
        let fk = (nk - g0).min(per);
        let cw = (cs / fk).max(1);
        let base = |k: usize, i: usize| bases[(g0 + k) * ni + i];
        // The run's first position among the runs laid end to end.
        let mut pos = 0usize;
        for run in runs {
            let len = run.len as usize;
            let first = pos;
            pos += len;
            // This window's part of the run: `done..len`.
            let len = win.elems.end.min(pos).saturating_sub(first);
            let mut done = win.elems.start.max(first) - first;
            while done < len {
                let cc = (len - done).min(cw);
                #[cfg(test)]
                FRAME_COUNTS.with(|c| {
                    let (pieces, dispatches) = c.get();
                    c.set((pieces + fk, dispatches + 1));
                });
                let at = run.out_off as usize + done;
                // A strided input is pre-loaded into its own register, frame
                // by frame.
                for (i, inp) in fs.inputs.iter().enumerate() {
                    let Some(sx) = inp.shifted_ix else { continue };
                    let o = run.in_off[sx as usize];
                    let st = inp.elem_stride as isize;
                    if o == GHOST_OFF || st == 0 || st == 1 {
                        continue;
                    }
                    let d = unsafe { rp.add((fs.n_regs as usize + i) * cs) };
                    for k in 0..fk {
                        // SAFETY: the run's source offsets lie in the input's
                        // box (the schedule's contract).
                        unsafe {
                            let src = base(k, i).offset(o as isize + done as isize * st);
                            let d = d.add(k * cc);
                            for e in 0..cc {
                                *d.add(e) = *src.offset(e as isize * st);
                            }
                        }
                    }
                }
                // Operand `m` for frame `k`.
                let msrc = |m: &MRef, k: usize| -> MSrc {
                    match *m {
                        MRef::Reg(r) => MSrc::P(unsafe { rp.add(r as usize * cs + k * cc) }),
                        MRef::Scal(i) => MSrc::C(svals[(g0 + k) * nsc + i as usize]),
                        MRef::In(i) => {
                            let i = i as usize;
                            let inp = &fs.inputs[i];
                            match inp.shifted_ix {
                                // SAFETY: an aligned input is read at the
                                // output's flat offset in its own box.
                                None => MSrc::P(unsafe { base(k, i).add(at) }),
                                Some(sx) => {
                                    let o = run.in_off[sx as usize];
                                    if o == GHOST_OFF {
                                        MSrc::C(0.0)
                                    } else {
                                        match inp.elem_stride {
                                            // Constant along the run.
                                            0 => MSrc::C(unsafe { *base(k, i).offset(o as isize) }),
                                            1 => MSrc::P(unsafe {
                                                base(k, i).offset(o as isize + done as isize)
                                            }),
                                            _ => MSrc::P(unsafe {
                                                rp.add((fs.n_regs as usize + i) * cs + k * cc)
                                            }),
                                        }
                                    }
                                }
                            }
                        }
                    }
                };
                // Where micro-op `mi` writes frame `k`'s part: its register,
                // or the output it is the last writer of.
                let direct_of = |mi: usize| -> Option<usize> {
                    fs.direct
                        .iter()
                        .find(|&&(m, _)| m as usize == mi)
                        .map(|&(_, o)| o as usize)
                };
                for (mi, op) in fs.micro.iter().enumerate() {
                    let out_reg = match op {
                        MicroOp::Bin { out, .. }
                        | MicroOp::Un { out, .. }
                        | MicroOp::Neg { out, .. }
                        | MicroOp::Select { out, .. }
                        | MicroOp::Mov { out, .. }
                        | MicroOp::Bin2 { out, .. } => *out as usize,
                        MicroOp::Load { .. } | MicroOp::Scan { .. } => {
                            unreachable!("`frames_ok` admits no load or scan")
                        }
                    };
                    let direct = direct_of(mi);
                    let dst = |k: usize| -> *mut f64 {
                        if let Some(o) = direct {
                            let p = outs[(g0 + k) * no + o];
                            if !p.is_null() {
                                return unsafe { p.add(at) };
                            }
                        }
                        unsafe { rp.add(out_reg * cs + k * cc) }
                    };
                    match op {
                        MicroOp::Bin { op, a, b, .. } => {
                            macro_rules! chunk {
                                ($f:expr) => {{
                                    let f = $f;
                                    for k in 0..fk {
                                        unsafe { fch2(dst(k), cc, msrc(a, k), msrc(b, k), f) }
                                    }
                                }};
                            }
                            dispatch_bin_kernel!(op, chunk);
                        }
                        MicroOp::Un { op, a, .. } => {
                            macro_rules! chunk {
                                ($f:expr) => {{
                                    let f = $f;
                                    for k in 0..fk {
                                        unsafe { fch1(dst(k), cc, msrc(a, k), f) }
                                    }
                                }};
                            }
                            dispatch_un_kernel!(op, chunk);
                        }
                        MicroOp::Neg { a, .. } => {
                            for k in 0..fk {
                                unsafe { fch1(dst(k), cc, msrc(a, k), |x| -x) };
                            }
                        }
                        MicroOp::Select { cond, a, b, .. } => {
                            for k in 0..fk {
                                unsafe {
                                    fch_sel(dst(k), cc, msrc(cond, k), msrc(a, k), msrc(b, k))
                                };
                            }
                        }
                        MicroOp::Mov { a, .. } => {
                            for k in 0..fk {
                                unsafe { fch1(dst(k), cc, msrc(a, k), |x| x) };
                            }
                        }
                        MicroOp::Bin2 {
                            op1,
                            a,
                            b,
                            op2,
                            c,
                            swap,
                            ..
                        } => {
                            for k in 0..fk {
                                unsafe {
                                    bin2_chunk(
                                        dst(k),
                                        cc,
                                        msrc(a, k),
                                        msrc(b, k),
                                        msrc(c, k),
                                        *op1,
                                        *op2,
                                        *swap,
                                    )
                                };
                            }
                        }
                        MicroOp::Load { .. } | MicroOp::Scan { .. } => unreachable!(),
                    }
                }
                for (o, &(r, _)) in fs.outputs.iter().enumerate() {
                    if fs.direct.iter().any(|&(_, d)| d as usize == o) {
                        continue;
                    }
                    for k in 0..fk {
                        let optr = outs[(g0 + k) * no + o];
                        if optr.is_null() {
                            continue;
                        }
                        // SAFETY: the output's box holds the chunk's
                        // positions; its storage is the frame's own.
                        unsafe { copy_short(rp.add(r as usize * cs + k * cc), optr.add(at), cc) };
                    }
                }
                done += cc;
            }
        }
        g0 += fk;
    }
}

#[cfg(test)]
thread_local! {
    static FRAME_COUNTS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Frame pieces and chunk dispatches for batched fused groups on this thread.
#[cfg(test)]
pub(in crate::simulate_array::tape) fn frame_counts() -> (usize, usize) {
    FRAME_COUNTS.with(std::cell::Cell::get)
}

/// Copy `n` values: a short copy inline, a long one through `memcpy`.
#[inline(always)]
unsafe fn copy_short(src: *const f64, dst: *mut f64, n: usize) {
    unsafe {
        if n <= 64 {
            for e in 0..n {
                *dst.add(e) = *src.add(e);
            }
        } else {
            std::ptr::copy_nonoverlapping(src, dst, n);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn split_call_plan_does_not_keep_gather_boxes() {
    use super::super::keep_reads_tests::{doc_with, fixtures};
    use super::super::test_support::{assert_bits_eq, compile, superop_cfg};
    use super::{CallInputs, ForcingView, TapeCtx, ZeroDy, force_split, run_tape_inputs};
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    let (_, rhs) = fixtures().pop().unwrap();
    let compiled = compile(doc_with("split_keep_reads", rhs));
    let prog = Arc::new(
        compiled
            .build_tape_opts(&HashSet::new(), Some(superop_cfg()))
            .0
            .unwrap(),
    );
    let state = vec![1.0; compiled.state_variable_names().len()];
    let inputs = CallInputs {
        state: &state,
        params: &[1.0],
        forcing: ForcingView::Map(&HashMap::new()),
        forcing_epoch: None,
        t: 0.0,
        declared: &HashSet::new(),
    };
    let mut serial = TapeCtx::new(Arc::clone(&prog));
    let mut want = vec![0.0; state.len()];
    force_split(Some(1));
    run_tape_inputs(&mut serial, &inputs, &mut want, ZeroDy::Unwritten);
    assert!(
        serial
            .exec
            .scratch
            .fscratch
            .kept
            .iter()
            .any(|b| !b.is_empty())
    );

    let mut split = TapeCtx::new(prog);
    let mut got = vec![0.0; state.len()];
    super::pool::with_test_pool(|| {
        force_split(Some(3));
        run_tape_inputs(&mut split, &inputs, &mut got, ZeroDy::Unwritten);
        force_split(None);
    });
    assert!(!split.exec.peers.is_empty(), "expected a split call plan");
    for scratch in std::iter::once(&split.exec.scratch).chain(&split.exec.peers) {
        assert!(scratch.fscratch.kept.iter().all(Vec::is_empty));
    }
    assert_bits_eq(&got, &want, "split whole reads");
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn split_repeating_reads_only_gather_ready_pre_reduction_columns() {
    use super::super::test_support::{ab_check_at_times, d_eq_over, faq, ix, op};
    use serde_json::json;

    let (cols, rows) = (48, 1024);
    let ranges = json!({"c": [1, cols], "r": [1, rows]});
    let u = ix("u", vec![json!("c"), json!("r")]);
    let sum = ix("H", vec![json!("c")]);
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "split_repeating_pre_reduce"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["c", "r"]},
                "H": {"type": "unknown", "shape": ["c"]}
            },
            "equations": [
                {"lhs": "H", "rhs": faq(&["c"], ranges.clone(), u.clone())},
                d_eq_over("u", &["c", "r"], ranges, op("/", vec![u, sum]))
            ]
        }}
    });
    let prog = super::pool::with_test_pool(|| {
        let before = super::pool::dispatches();
        let prog = ab_check_at_times(doc, 0.1, 2.0, &[0.0]);
        assert!(super::pool::dispatches() > before, "expected a split");
        prog
    });
    let (fs, pre) = prog
        .fused
        .iter()
        .find_map(|fs| fs.pre.as_ref().map(|pre| (fs, pre)))
        .expect("the group absorbs the column sum");
    let inp = fs
        .inputs
        .iter()
        .find(|inp| matches!(inp.src, SrcRef::Slot(s) if s == pre.out))
        .expect("the group reads the sum");
    let gather = inp.gather.as_deref().expect("the sum is broadcast");
    assert_eq!(gather.repeat, cols);
    let win = Window {
        lo: 0,
        hi: pre_cols(rows),
        period: cols,
        tiled_pre_out: Some(pre.out),
        node_elems: &[],
    };
    let n_win = win.len(fs.n_elems());
    // This tile is long enough to pay for a repeat but owns only part of it.
    // Checking the chosen period catches the out-of-tile read even when the
    // numerical results happen to match.
    assert!(win.hi < cols && n_win >= cols + FCHUNK);
    assert_eq!(repeat_period(inp, gather, n_win, win.tiled_pre_out), 0);
}
