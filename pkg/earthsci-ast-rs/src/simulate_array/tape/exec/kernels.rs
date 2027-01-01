//! The strided array kernels the unfused instructions execute: elementwise
//! maps, the `Select` pick, block copy, fill, and the precompiled
//! gather plans.
//!
//! Nothing here takes an `Env` or reads the program — the boundary keeps
//! instruction decoding (`interp`) and operand resolution (`resolve`) out
//! of the innermost loops, so a kernel body is exactly its arithmetic.

use super::resolve::{Rv, SrcView, rm_strides};
use super::*;

// ---------------------------------------------------------------------------
// Strided kernels. All pointers derive from live borrows held by the caller;
// shapes/strides come from the validated program, with the load-bearing
// invariants (equal boxes, in-bounds storages) established at lowering time
// and re-checked here as debug assertions (plus hard asserts on the runtime-
// shaped observed inputs).
// ---------------------------------------------------------------------------

/// `true` when `strides` is exactly the row-major layout of `shape`
/// (singleton axes are stride-agnostic).
fn is_contig(strides: &[i64], shape: &[usize]) -> bool {
    let mut acc = 1i64;
    for d in (0..shape.len()).rev() {
        if shape[d] != 1 && strides[d] != acc {
            return false;
        }
        acc *= shape[d] as i64;
    }
    true
}

fn total(shape: &[usize]) -> usize {
    shape.iter().product::<usize>()
}

/// The axes `shape` and the strides of `M` views over it, with axes of one
/// element dropped and neighbours every view walks as one axis merged.
/// Row-major order over the result is row-major order over `shape`.
fn merge_axes<const M: usize>(shape: &[usize], subs: &[Rv]) -> (CallDims, [DimI; M]) {
    let stride = |d: usize, a: usize| match &subs[d] {
        Rv::S(_) => 0,
        Rv::V { strides, .. } => strides[a],
    };
    let mut dims = CallDims::new();
    let mut st: [DimI; M] = std::array::from_fn(|_| DimI::new());
    for (a, &n) in shape.iter().enumerate() {
        if n == 1 {
            continue;
        }
        if let Some(last) = dims.len().checked_sub(1)
            && (0..M).all(|d| st[d][last] == stride(d, a) * n as i64)
        {
            dims[last] *= n;
            for (d, s) in st.iter_mut().enumerate() {
                s[last] = stride(d, a);
            }
        } else {
            dims.push(n);
            for (d, s) in st.iter_mut().enumerate() {
                s.push(stride(d, a));
            }
        }
    }
    (dims, st)
}

/// [`data_gather`] of `M` subscripts over a box of any number of axes, one
/// row of the innermost axis at a time. A subscript that does not vary along
/// the row is resolved once for it. An element
/// [`DataGatherSpec::direct_offset`] places reads its position directly; any
/// other goes through [`DataGatherSpec::at`].
///
/// # Safety
/// As for [`data_gather`], whose source has `M` axes.
unsafe fn gather_rows<const M: usize>(
    mut dst: *mut f64,
    spec: &DataGatherSpec,
    src: *const f64,
    subs: &[Rv],
    faulted: &mut bool,
) {
    let (dims, st) = merge_axes::<M>(&spec.shape, subs);
    let (outer, n) = match dims.split_last() {
        Some((&n, outer)) => (outer, n),
        None => (&dims[..], 1),
    };
    let nd = outer.len();
    let mut ps: [*const f64; M] = std::array::from_fn(|d| match &subs[d] {
        Rv::S(v) => std::ptr::from_ref(v),
        Rv::V { ptr, .. } => *ptr,
    });
    let step: [isize; M] = std::array::from_fn(|d| st[d].get(nd).map_or(0, |&s| s as isize));
    // The source's extents and strides, the row's varying subscripts first.
    let mut order: [usize; M] = std::array::from_fn(|d| d);
    order.sort_by_key(|&d| step[d] == 0);
    let vary = step.iter().filter(|&&s| s != 0).count();
    let mut weight = [1usize; M];
    for d in (0..M.saturating_sub(1)).rev() {
        weight[d] = weight[d + 1] * spec.src_shape[d + 1];
    }
    let row = GatherRow {
        spec,
        src,
        n,
        step: order.map(|d| step[d]),
        ext: order.map(|d| spec.src_shape[d]),
        weight: order.map(|d| weight[d]),
        order,
    };
    let mut pos = CallDims::from_elem(0, nd);
    for _ in 0..total(outer) {
        let at = order.map(|d| ps[d]);
        // SAFETY: the views hold the box, so every row's subscripts are read
        // inside them, and the rows fill `dst` once in order.
        unsafe {
            match vary {
                0 => row.run::<0>(dst, &at, faulted),
                1 => row.run::<1>(dst, &at, faulted),
                2 => row.run::<2>(dst, &at, faulted),
                3 => row.run::<3>(dst, &at, faulted),
                _ => row.run::<4>(dst, &at, faulted),
            }
            dst = dst.add(n);
        }
        for a in (0..nd).rev() {
            pos[a] += 1;
            let back = pos[a] == outer[a];
            for d in 0..M {
                let by = if back { 1 - outer[a] as i64 } else { 1 } * st[d][a];
                ps[d] = ps[d].wrapping_offset(by as isize);
            }
            if !back {
                break;
            }
            pos[a] = 0;
        }
    }
}

/// What every row of a [`gather_rows`] shares. The arrays are over the
/// subscripts, those that vary along the row first; `order` names the source
/// axis of each.
struct GatherRow<'a, const M: usize> {
    spec: &'a DataGatherSpec,
    src: *const f64,
    n: usize,
    step: [isize; M],
    ext: [usize; M],
    weight: [usize; M],
    order: [usize; M],
}

impl<const M: usize> GatherRow<'_, M> {
    /// One row, whose first `V` subscripts vary along it.
    ///
    /// # Safety
    /// `at[d].offset(k * step[d])` must be readable for `k < n`, `src` must
    /// hold the source box, and `dst` must take `n` elements.
    #[inline(never)]
    unsafe fn run<const V: usize>(&self, dst: *mut f64, at: &[*const f64; M], faulted: &mut bool) {
        let mut base = 0usize;
        let mut whole = true;
        for d in V..M {
            let (ok, i) = DataGatherSpec::whole_offset(self.ext[d], unsafe { *at[d] });
            whole &= ok;
            base = base.wrapping_add(i.wrapping_mul(self.weight[d]));
        }
        for k in 0..self.n {
            let mut flat = base;
            let mut inside = whole;
            for d in 0..V.min(M) {
                let x = unsafe { *at[d].offset(k as isize * self.step[d]) };
                let (ok, i) = DataGatherSpec::whole_offset(self.ext[d], x);
                inside &= ok;
                flat = flat.wrapping_add(i.wrapping_mul(self.weight[d]));
            }
            let y = if inside {
                unsafe { *self.src.add(flat) }
            } else {
                let mut v = [0.0f64; M];
                for d in 0..M {
                    v[self.order[d]] = unsafe { *at[d].offset(k as isize * self.step[d]) };
                }
                unsafe { gather_resolved(self.spec, self.src, &v, faulted) }
            };
            if V == 0 {
                unsafe { std::slice::from_raw_parts_mut(dst, self.n).fill(y) };
                return;
            }
            unsafe { *dst.add(k) = y };
        }
    }
}

#[cfg(test)]
thread_local! {
    static GATHER_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One element of a [`data_gather`] at subscripts `v` through
/// [`DataGatherSpec::at`]: the zero ghost, a boundary policy, or the fault
/// (`NaN`, `faulted` set).
///
/// # Safety
/// `src` must hold the spec's source box.
#[cold]
#[inline(never)]
unsafe fn gather_resolved(
    spec: &DataGatherSpec,
    src: *const f64,
    v: &[f64],
    faulted: &mut bool,
) -> f64 {
    #[cfg(test)]
    GATHER_RESOLUTIONS.set(GATHER_RESOLUTIONS.get() + 1);
    match spec.at(|d| v[d]) {
        DataAt::Elem(p) => unsafe { *src.add(p) },
        DataAt::Ghost => 0.0,
        DataAt::Fault { .. } => {
            *faulted = true;
            f64::NAN
        }
    }
}

/// Windows of at most this many entries are counted entry by entry even
/// when they are sorted: a branch-free scan of a short window is cheaper than
/// the bisection's chain of dependent, unpredictable steps.
pub(in crate::simulate_array::tape) const COUNT_SCAN_MAX: usize = 128;

/// The number of entries of `win` for which `p` holds, as an `f64`.
#[inline(always)]
fn scan_count(win: &[f64], p: impl Fn(f64) -> bool) -> f64 {
    let mut c = 0usize;
    for &a in win {
        c += usize::from(p(a));
    }
    c as f64
}

/// Whether [`Instr::Count`] over `win` bisects: a window known (or found)
/// non-decreasing and longer than [`COUNT_SCAN_MAX`]. The check of a window
/// the lowering could not see runs once per execution.
#[inline]
pub(super) fn count_bisects(win: &[f64], sorted: bool) -> bool {
    win.len() > COUNT_SCAN_MAX && (sorted || non_decreasing(win.len(), |j| win[j]))
}

/// One [`Instr::Count`] element: [`count_rel`]'s value, by a scan unless
/// `bisect` ([`count_bisects`]).
#[inline]
pub(super) fn count_one(rel: CountRel, win: &[f64], bisect: bool, x: f64) -> f64 {
    if bisect {
        return count_rel(rel, win.len(), |j| win[j], true, x);
    }
    match rel {
        CountRel::Le => scan_count(win, |a| a <= x),
        CountRel::Lt => scan_count(win, |a| a < x),
        CountRel::Ge => scan_count(win, |a| a >= x),
        CountRel::Gt => scan_count(win, |a| a > x),
    }
}

/// [`Instr::Count`] over an array of queries: `dst[k]` is the count of
/// `win`'s entries standing in `rel` to `x[k]`, one monomorphic loop per
/// relation.
pub(super) unsafe fn count_many(
    dst: *mut f64,
    shape: &[usize],
    x: &Rv,
    rel: CountRel,
    win: &[f64],
    sorted: bool,
) {
    unsafe {
        if count_bisects(win, sorted) {
            ew1(dst, shape, x, |q| {
                count_rel(rel, win.len(), |j| win[j], true, q)
            });
            return;
        }
        match rel {
            CountRel::Le => ew1(dst, shape, x, |q| scan_count(win, |a| a <= q)),
            CountRel::Lt => ew1(dst, shape, x, |q| scan_count(win, |a| a < q)),
            CountRel::Ge => ew1(dst, shape, x, |q| scan_count(win, |a| a >= q)),
            CountRel::Gt => ew1(dst, shape, x, |q| scan_count(win, |a| a > q)),
        }
    }
}

/// `dst[k] = f(a[k])` — dst contiguous row-major over `shape`.
#[inline(never)]
pub(super) unsafe fn ew1(dst: *mut f64, shape: &[usize], a: &Rv, f: impl Fn(f64) -> f64 + Copy) {
    let za: f64;
    let zero;
    let (ap, astr): (*const f64, &[i64]) = match a {
        Rv::S(v) => {
            za = *v;
            zero = DimI::from_elem(0, shape.len());
            (&za as *const f64, &zero[..])
        }
        Rv::V { ptr, strides } => (*ptr, &strides[..]),
    };
    let n = total(shape);
    // Slab/state/observed buffers either coincide EXACTLY (an alias-safe
    // in-place reuse at the same storage offset) or are disjoint, so the
    // contiguous fast paths can be expressed through slices — which is what
    // lets LLVM prove no partial aliasing and vectorize the loops.
    unsafe {
        if is_contig(astr, shape) {
            let d = std::slice::from_raw_parts_mut(dst, n);
            if std::ptr::eq(ap, dst as *const f64) {
                for x in d.iter_mut() {
                    *x = f(*x);
                }
            } else {
                let a = std::slice::from_raw_parts(ap, n);
                for (x, &v) in d.iter_mut().zip(a) {
                    *x = f(v);
                }
            }
        } else if astr.iter().all(|&s| s == 0) {
            let v = f(*ap);
            let d = std::slice::from_raw_parts_mut(dst, n);
            for x in d.iter_mut() {
                *x = v;
            }
        } else {
            zip_loop2(dst, shape, ap, astr, ap, astr, |x, _| f(x));
        }
    }
}

/// `dst[k] = f(a[k], b[k])` — dst contiguous row-major over `shape`.
#[inline(never)]
pub(super) unsafe fn ew2(
    dst: *mut f64,
    shape: &[usize],
    a: &Rv,
    b: &Rv,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    let za: f64;
    let zb: f64;
    let zeroa;
    let zerob;
    let (ap, astr): (*const f64, &[i64]) = match a {
        Rv::S(v) => {
            za = *v;
            zeroa = DimI::from_elem(0, shape.len());
            (&za as *const f64, &zeroa[..])
        }
        Rv::V { ptr, strides } => (*ptr, &strides[..]),
    };
    let (bp, bstr): (*const f64, &[i64]) = match b {
        Rv::S(v) => {
            zb = *v;
            zerob = DimI::from_elem(0, shape.len());
            (&zb as *const f64, &zerob[..])
        }
        Rv::V { ptr, strides } => (*ptr, &strides[..]),
    };
    let n = total(shape);
    let ac = is_contig(astr, shape);
    let bc = is_contig(bstr, shape);
    let az = astr.iter().all(|&s| s == 0);
    let bz = bstr.iter().all(|&s| s == 0);
    // See `ew1`: contiguous operands either coincide exactly with `dst` or
    // are disjoint from it, so slice-based loops are sound and vectorizable.
    unsafe {
        if ac && bc {
            let d = std::slice::from_raw_parts_mut(dst, n);
            let a_al = std::ptr::eq(ap, dst as *const f64);
            let b_al = std::ptr::eq(bp, dst as *const f64);
            match (a_al, b_al) {
                (true, true) => {
                    for x in d.iter_mut() {
                        *x = f(*x, *x);
                    }
                }
                (true, false) => {
                    let b = std::slice::from_raw_parts(bp, n);
                    for (x, &y) in d.iter_mut().zip(b) {
                        *x = f(*x, y);
                    }
                }
                (false, true) => {
                    let a = std::slice::from_raw_parts(ap, n);
                    for (x, &v) in d.iter_mut().zip(a) {
                        *x = f(v, *x);
                    }
                }
                (false, false) => {
                    let a = std::slice::from_raw_parts(ap, n);
                    let b = std::slice::from_raw_parts(bp, n);
                    for k in 0..n {
                        *d.get_unchecked_mut(k) = f(*a.get_unchecked(k), *b.get_unchecked(k));
                    }
                }
            }
        } else if ac && bz {
            let y = *bp;
            let d = std::slice::from_raw_parts_mut(dst, n);
            if std::ptr::eq(ap, dst as *const f64) {
                for x in d.iter_mut() {
                    *x = f(*x, y);
                }
            } else {
                let a = std::slice::from_raw_parts(ap, n);
                for (x, &v) in d.iter_mut().zip(a) {
                    *x = f(v, y);
                }
            }
        } else if az && bc {
            let x0 = *ap;
            let d = std::slice::from_raw_parts_mut(dst, n);
            if std::ptr::eq(bp, dst as *const f64) {
                for x in d.iter_mut() {
                    *x = f(x0, *x);
                }
            } else {
                let b = std::slice::from_raw_parts(bp, n);
                for (x, &y) in d.iter_mut().zip(b) {
                    *x = f(x0, y);
                }
            }
        } else {
            zip_loop2(dst, shape, ap, astr, bp, bstr, f);
        }
    }
}

/// General two-source odometer loop; dst contiguous row-major over `shape`.
unsafe fn zip_loop2(
    dst: *mut f64,
    shape: &[usize],
    a: *const f64,
    astr: &[i64],
    b: *const f64,
    bstr: &[i64],
    f: impl Fn(f64, f64) -> f64,
) {
    let n = shape.len();
    unsafe {
        if n == 0 {
            *dst = f(*a, *b);
            return;
        }
        let inner = shape[n - 1];
        let (ai, bi) = (astr[n - 1], bstr[n - 1]);
        let tot = total(shape);
        if tot == 0 || inner == 0 {
            return;
        }
        let outer = tot / inner;
        let mut idx = CallDims::from_elem(0, n);
        let (mut aoff, mut boff) = (0i64, 0i64);
        let mut dp = dst;
        for _ in 0..outer {
            let mut ap = a.offset(aoff as isize);
            let mut bp = b.offset(boff as isize);
            for k in 0..inner {
                *dp.add(k) = f(*ap, *bp);
                ap = ap.offset(ai as isize);
                bp = bp.offset(bi as isize);
            }
            dp = dp.add(inner);
            let mut d = n - 1;
            while d > 0 {
                d -= 1;
                idx[d] += 1;
                aoff += astr[d];
                boff += bstr[d];
                if idx[d] < shape[d] {
                    break;
                }
                aoff -= astr[d] * shape[d] as i64;
                boff -= bstr[d] * shape[d] as i64;
                idx[d] = 0;
            }
        }
    }
}

/// `dst[k] = cond[k] != 0 ? a[k] : b[k]` — the `Select` kernel.
#[inline(never)]
pub(super) unsafe fn ew_select(dst: *mut f64, shape: &[usize], cond: &Rv, a: &Rv, b: &Rv) {
    // A scalar condition is the filter-gate broadcast: whole-array pick.
    if let Rv::S(c) = cond {
        let pick = if *c != 0.0 { a } else { b };
        unsafe { ew1(dst, shape, pick, |x| x) };
        return;
    }
    let za: f64;
    let zb: f64;
    let zeroa;
    let zerob;
    let (cp, cstr): (*const f64, &[i64]) = match cond {
        Rv::V { ptr, strides } => (*ptr, &strides[..]),
        Rv::S(_) => unreachable!(),
    };
    let (ap, astr): (*const f64, &[i64]) = match a {
        Rv::S(v) => {
            za = *v;
            zeroa = DimI::from_elem(0, shape.len());
            (&za as *const f64, &zeroa[..])
        }
        Rv::V { ptr, strides } => (*ptr, &strides[..]),
    };
    let (bp, bstr): (*const f64, &[i64]) = match b {
        Rv::S(v) => {
            zb = *v;
            zerob = DimI::from_elem(0, shape.len());
            (&zb as *const f64, &zerob[..])
        }
        Rv::V { ptr, strides } => (*ptr, &strides[..]),
    };
    let n = shape.len();
    // Contiguous fast path (see `ew1`/`ew2` on why slices + exact-alias
    // branches are sound): the mask select is the hot limiter idiom, so it
    // deserves a vectorizable loop. Exact aliasing of `dst` with any operand
    // is handled by reading through `dst` itself.
    let tot = total(shape);
    if is_contig(cstr, shape) && is_contig(astr, shape) && is_contig(bstr, shape) {
        unsafe {
            let dc = dst as *const f64;
            let anyal = std::ptr::eq(cp, dc) || std::ptr::eq(ap, dc) || std::ptr::eq(bp, dc);
            if anyal {
                // An operand is `dst` itself: every access stays a raw
                // pointer, so no `&mut` slice over `dst` is live while the
                // operands read the same memory.
                for k in 0..tot {
                    let c = *cp.add(k);
                    let v = if c != 0.0 { *ap.add(k) } else { *bp.add(k) };
                    *dst.add(k) = v;
                }
            } else {
                let d = std::slice::from_raw_parts_mut(dst, tot);
                let c = std::slice::from_raw_parts(cp, tot);
                let a = std::slice::from_raw_parts(ap, tot);
                let b = std::slice::from_raw_parts(bp, tot);
                for k in 0..tot {
                    *d.get_unchecked_mut(k) = if *c.get_unchecked(k) != 0.0 {
                        *a.get_unchecked(k)
                    } else {
                        *b.get_unchecked(k)
                    };
                }
            }
        }
        return;
    }
    unsafe {
        if n == 0 {
            *dst = if *cp != 0.0 { *ap } else { *bp };
            return;
        }
        let inner = shape[n - 1];
        if tot == 0 || inner == 0 {
            return;
        }
        let (ci, ai, bi) = (cstr[n - 1], astr[n - 1], bstr[n - 1]);
        let outer = tot / inner;
        let mut idx = CallDims::from_elem(0, n);
        let (mut coff, mut aoff, mut boff) = (0i64, 0i64, 0i64);
        let mut dp = dst;
        for _ in 0..outer {
            let mut cpp = cp.offset(coff as isize);
            let mut app = ap.offset(aoff as isize);
            let mut bpp = bp.offset(boff as isize);
            for k in 0..inner {
                *dp.add(k) = if *cpp != 0.0 { *app } else { *bpp };
                cpp = cpp.offset(ci as isize);
                app = app.offset(ai as isize);
                bpp = bpp.offset(bi as isize);
            }
            dp = dp.add(inner);
            let mut d = n - 1;
            while d > 0 {
                d -= 1;
                idx[d] += 1;
                coff += cstr[d];
                aoff += astr[d];
                boff += bstr[d];
                if idx[d] < shape[d] {
                    break;
                }
                coff -= cstr[d] * shape[d] as i64;
                aoff -= astr[d] * shape[d] as i64;
                boff -= bstr[d] * shape[d] as i64;
                idx[d] = 0;
            }
        }
    }
}

/// The row length from which a per-row `memmove`/`memset` call beats the
/// inline element loop; shorter rows pay the call more than they save.
const ROW_CALL_MIN: usize = 64;

/// Strided-to-strided block copy (pure data movement).
pub(super) unsafe fn copy_strided(
    dst: *mut f64,
    dstr: &[i64],
    src: *const f64,
    sstr: &[i64],
    shape: &[usize],
) {
    let n = shape.len();
    unsafe {
        if n == 0 {
            *dst = *src;
            return;
        }
        let tot = total(shape);
        if tot == 0 {
            return;
        }
        if is_contig(dstr, shape) && is_contig(sstr, shape) {
            if !std::ptr::eq(dst as *const f64, src) {
                std::ptr::copy_nonoverlapping(src, dst, tot);
            }
            return;
        }
        // Fold trailing axes that are contiguous on BOTH sides into the
        // innermost one, so a sub-box of whole rows copies in long runs.
        let (di, si) = (dstr[n - 1], sstr[n - 1]);
        let mut n = n;
        let mut inner = shape[n - 1];
        while n > 1
            && dstr[n - 2] == dstr[n - 1] * shape[n - 1] as i64
            && sstr[n - 2] == sstr[n - 1] * shape[n - 1] as i64
        {
            n -= 1;
            inner *= shape[n - 1];
        }
        if inner == 0 {
            return;
        }
        let outer = tot / inner;
        let mut idx = CallDims::from_elem(0, n);
        let (mut doff, mut soff) = (0i64, 0i64);
        for _ in 0..outer {
            let mut dp = dst.offset(doff as isize);
            let mut sp = src.offset(soff as isize);
            if di == 1 && si == 1 && inner >= ROW_CALL_MIN {
                std::ptr::copy(sp, dp, inner);
            } else {
                for _ in 0..inner {
                    *dp = *sp;
                    dp = dp.offset(di as isize);
                    sp = sp.offset(si as isize);
                }
            }
            let mut d = n - 1;
            while d > 0 {
                d -= 1;
                idx[d] += 1;
                doff += dstr[d];
                soff += sstr[d];
                if idx[d] < shape[d] {
                    break;
                }
                doff -= dstr[d] * shape[d] as i64;
                soff -= sstr[d] * shape[d] as i64;
                idx[d] = 0;
            }
        }
    }
}

/// Whether position `p` along output axis `d` lies in one of the plan's
/// copy segments for that axis.
#[inline]
fn seg_covers(plan: &GatherPlan, d: usize, p: usize) -> bool {
    plan.segs[d].iter().any(|&(o, l, _)| p >= o && p < o + l)
}

/// Zero the elements of `out` (contiguous row-major over the plan's box)
/// that no segment block writes; unless `exact`, with rows shorter than
/// [`ROW_CALL_MIN`] the whole box, which the blocks must then overwrite. The blocks are the Cartesian products
/// of one segment per axis, so an element is covered iff every one of its
/// coordinates lies in a segment of its axis: a row whose outer coordinates
/// are not all covered is zeroed whole, any other row only in the gaps
/// between its last axis' segments.
///
/// # Safety
/// `out` must hold the plan box's elements.
unsafe fn zero_uncovered(plan: &GatherPlan, out: *mut f64, exact: bool) {
    let nd = plan.shape.len();
    let tot = total(&plan.shape);
    if nd == 0 || tot == 0 {
        if nd == 0 {
            unsafe { *out = 0.0 };
        }
        return;
    }
    let inner = plan.shape[nd - 1];
    if inner < ROW_CALL_MIN && !exact {
        // Short rows: one fill of the whole box is cheaper than the walk.
        unsafe { std::slice::from_raw_parts_mut(out, tot).fill(0.0) };
        return;
    }
    let mut gaps: SmallVec<[(usize, usize); 4]> = SmallVec::new();
    let mut segs: SmallVec<[(usize, usize); 4]> = plan.segs[nd - 1]
        .iter()
        .map(|&(o, l, _)| (o, o + l))
        .collect();
    segs.sort_unstable();
    let mut next = 0usize;
    for (a, b) in segs {
        if a > next {
            gaps.push((next, a));
        }
        next = next.max(b);
    }
    if next < inner {
        gaps.push((next, inner));
    }
    let mut idx = CallDims::from_elem(0, nd);
    for row in 0..tot / inner {
        let p = unsafe { out.add(row * inner) };
        if (0..nd - 1).all(|d| seg_covers(plan, d, idx[d])) {
            for &(a, b) in &gaps {
                unsafe { std::slice::from_raw_parts_mut(p.add(a), b - a).fill(0.0) };
            }
        } else {
            unsafe { std::slice::from_raw_parts_mut(p, inner).fill(0.0) };
        }
        let mut d = nd - 1;
        while d > 0 {
            d -= 1;
            idx[d] += 1;
            if idx[d] < plan.shape[d] {
                break;
            }
            idx[d] = 0;
        }
    }
}

/// Strided fill with a scalar.
pub(super) unsafe fn fill_strided(dst: *mut f64, dstr: &[i64], shape: &[usize], v: f64) {
    let n = shape.len();
    unsafe {
        if n == 0 {
            *dst = v;
            return;
        }
        let tot = total(shape);
        if tot == 0 {
            return;
        }
        if is_contig(dstr, shape) {
            for k in 0..tot {
                *dst.add(k) = v;
            }
            return;
        }
        let inner = shape[n - 1];
        if inner == 0 {
            return;
        }
        let di = dstr[n - 1];
        let outer = tot / inner;
        let mut idx = CallDims::from_elem(0, n);
        let mut doff = 0i64;
        for _ in 0..outer {
            let mut dp = dst.offset(doff as isize);
            for _ in 0..inner {
                *dp = v;
                dp = dp.offset(di as isize);
            }
            let mut d = n - 1;
            while d > 0 {
                d -= 1;
                idx[d] += 1;
                doff += dstr[d];
                if idx[d] < shape[d] {
                    break;
                }
                doff -= dstr[d] * shape[d] as i64;
                idx[d] = 0;
            }
        }
    }
}

/// Execute one precompiled gather plan into a contiguous row-major `out` —
/// the raw-strides transliteration of the reference executor's
/// `exec_gather`.
///
/// # Safety
/// `src` must address the plan's whole source box and `out` its whole
/// output box.
#[inline(never)]
pub(super) unsafe fn exec_gather(
    plan: &GatherPlan,
    src: &SrcView,
    out: *mut f64,
    full_cover: bool,
) {
    // SAFETY: the caller's contract; every segment copy lies in both boxes.
    unsafe {
        gather_with(
            plan,
            src,
            out,
            Zero::fill(!full_cover),
            |dst, dstr, s, sstr, shape| copy_strided(dst, dstr, s, sstr, shape),
        )
    }
}

/// Which elements a gather zeroes before its segment copies.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Zero {
    /// None (the segments tile the box, or another share zeroes).
    No,
    /// The uncovered ones, possibly by filling the whole box first.
    Fill,
    /// Exactly the uncovered ones, which no segment copy writes: safe while
    /// other threads copy segments.
    Exact,
}

impl Zero {
    fn fill(zero: bool) -> Self {
        if zero { Zero::Fill } else { Zero::No }
    }
}

/// Source base offset and strides in output axis order.
#[inline]
pub(in crate::simulate_array::tape) fn gather_strides(
    plan: &GatherPlan,
    strides: &[i64],
) -> (i64, DimI) {
    // 1. Reduce fixed axes: advance the base pointer, keep the rest ascending
    //    (fixed_desc is sorted descending, but we rebuild by skipping).
    let mut base = 0;
    let mut fixed_mask = [false; 16];
    for &(d, i0) in &plan.fixed_desc {
        fixed_mask[d] = true;
        base += strides[d] * i0 as i64;
    }
    let reduced: DimI = (0..strides.len())
        .filter(|d| !fixed_mask[*d])
        .map(|d| strides[d])
        .collect();
    // 2. Permute the mapped source axes into output order; broadcast axes get
    //    stride 0 (`insert_axis` + `broadcast`).
    let mut eff = DimI::from_elem(0, plan.shape.len());
    let mut mpos = 0usize;
    for a in 0..plan.shape.len() {
        if plan.mapped[a] {
            eff[a] = reduced[plan.perm[mpos]];
            mpos += 1;
        }
    }
    (base, eff)
}

/// [`exec_gather`] with each segment block moved by `copy(dst, dst
/// strides, src, src strides, block shape)`, after zeroing as `zero` says.
///
/// # Safety
/// As for [`exec_gather`], and `copy` must write only within the block it
/// is handed.
#[inline(always)]
pub(super) unsafe fn gather_with(
    plan: &GatherPlan,
    src: &SrcView,
    out: *mut f64,
    zero: Zero,
    copy: impl Fn(*mut f64, &[i64], *const f64, &[i64], &[usize]),
) {
    assert_eq!(
        src.shape,
        &plan.src_shape[..],
        "gather source shape mismatch"
    );
    let out_ndim = plan.shape.len();
    let (offset, eff) = gather_strides(plan, src.strides);
    let base = unsafe { src.ptr.offset(offset as isize) };
    // 3. Ghost fill: `+0.0` (ArrayD::zeros semantics) on every element the
    //    segment schedule leaves uncovered — skipped when it provably
    //    overwrites every element.
    if zero != Zero::No {
        // SAFETY: `out` addresses the output box.
        unsafe { zero_uncovered(plan, out, zero == Zero::Exact) };
    }
    // 4. Segment-copy schedule (mixed-radix over per-axis segment picks,
    //    axis 0 fastest — disjoint blocks, so order is immaterial).
    let out_rm = rm_strides(&plan.shape);
    let mut pick = CallDims::from_elem(0, out_ndim);
    let mut bshape = CallDims::from_elem(0, out_ndim);
    loop {
        let mut dbase = 0i64;
        let mut sbase = 0i64;
        for d in 0..out_ndim {
            let (o, l, s) = plan.segs[d][pick[d]];
            dbase += out_rm[d] * o as i64;
            sbase += eff[d] * s as i64;
            bshape[d] = l;
        }
        // SAFETY: the segment block lies in both boxes (the plan's
        // segments are within its axes).
        unsafe {
            copy(
                out.offset(dbase as isize),
                &out_rm,
                base.offset(sbase as isize),
                &eff,
                &bshape,
            );
        }
        let mut d = 0;
        let mut done = false;
        loop {
            if d == out_ndim {
                done = true;
                break;
            }
            pick[d] += 1;
            if pick[d] < plan.segs[d].len() {
                break;
            }
            pick[d] = 0;
            d += 1;
        }
        if done {
            break;
        }
    }
}

/// `Instr::Scan`: `dst` (contiguous row-major over `src.shape`) receives the
/// running fold of `src` along `axis`, from `init`, independently for every
/// position of the other axes — inclusive (`dst[k] = f(dst[k-1], src[k])`,
/// `dst[0] = f(init, src[0])`) or exclusive (`dst[0] = init`, `dst[k] =
/// f(dst[k-1], src[k-1])`). A `reverse` scan is the same with the axis walked
/// from its high end (`k+1` for `k-1`, `len-1` for `0`). Every position folds
/// its window in the sweep's order, one combine per step, in
/// `run_prefix_scan`'s association; walking the scanned axis outermost lets
/// each step be one contiguous row of the other axes. `dst` never aliases
/// `src` (a scan is not alias-safe in the slab coloring).
pub(super) unsafe fn scan_axis(
    dst: *mut f64,
    src: &SrcView,
    axis: usize,
    init: f64,
    inclusive: bool,
    reverse: bool,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    let shape = &src.shape;
    let pre: usize = shape[..axis].iter().product();
    let len = shape[axis];
    let post: usize = shape[axis + 1..].iter().product();
    // Source offset of row-major flat position `k`, through the source's own
    // strides (every tape source is row-major, but an observed need not be).
    let contig = is_contig(src.strides, shape);
    let src_at = |k: usize| -> *const f64 {
        if contig {
            return unsafe { src.ptr.add(k) };
        }
        let mut rest = k;
        let mut off = 0i64;
        for d in (0..shape.len()).rev() {
            off += (rest % shape[d]) as i64 * src.strides[d];
            rest /= shape[d];
        }
        unsafe { src.ptr.offset(off as isize) }
    };
    // Step `t` of the sweep visits axis position `at(t)`.
    let at = |t: usize| if reverse { len - 1 - t } else { t };
    unsafe {
        if contig && post == 1 {
            // A scan along the innermost axis: one running accumulator per
            // lane, the same fold as the row form below.
            for p in 0..pre {
                let (s, d) = (src.ptr.add(p * len), dst.add(p * len));
                let mut acc = init;
                for t in 0..len {
                    let k = at(t);
                    let x = *s.add(k);
                    if inclusive {
                        acc = f(acc, x);
                        *d.add(k) = acc;
                    } else {
                        *d.add(k) = acc;
                        acc = f(acc, x);
                    }
                }
            }
            return;
        }
        for p in 0..pre {
            let base = p * len * post;
            for t in 0..len {
                let row = base + at(t) * post;
                // The row the sweep visited just before this one.
                let prev = if t == 0 { 0 } else { base + at(t - 1) * post };
                match (inclusive, t) {
                    (true, 0) => {
                        for q in 0..post {
                            *dst.add(row + q) = f(init, *src_at(row + q));
                        }
                    }
                    (true, _) => {
                        for q in 0..post {
                            *dst.add(row + q) = f(*dst.add(prev + q), *src_at(row + q));
                        }
                    }
                    (false, 0) => {
                        for q in 0..post {
                            *dst.add(row + q) = init;
                        }
                    }
                    (false, _) => {
                        for q in 0..post {
                            *dst.add(row + q) = f(*dst.add(prev + q), *src_at(prev + q));
                        }
                    }
                }
            }
        }
    }
}

/// [`scan_axis`] along axis 0 of a contiguous source of `len` rows of
/// `post` inner positions, over the inner positions `[q_lo, q_hi)` only:
/// each is a lane of its own, so a split by inner positions runs the same
/// folds in the same order as the whole scan.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn scan_leading_cols(
    dst: *mut f64,
    src: *const f64,
    len: usize,
    post: usize,
    init: f64,
    inclusive: bool,
    reverse: bool,
    q_lo: usize,
    q_hi: usize,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    let at = |t: usize| if reverse { len - 1 - t } else { t };
    unsafe {
        for t in 0..len {
            let row = at(t) * post;
            let prev = if t == 0 { 0 } else { at(t - 1) * post };
            for q in q_lo..q_hi {
                let v = match (inclusive, t) {
                    (true, 0) => f(init, *src.add(row + q)),
                    (true, _) => f(*dst.add(prev + q), *src.add(row + q)),
                    (false, 0) => init,
                    (false, _) => f(*dst.add(prev + q), *src.add(prev + q)),
                };
                *dst.add(row + q) = v;
            }
        }
    }
}

/// `Instr::Reduce` over the LEADING axes of a contiguous row-major source:
/// `acc[o] = f(acc[o], src[r * n + o])` for every row `r` in order — the
/// row-major visiting order, one contiguous row at a time. `acc` holds `n`
/// elements, already seeded with the identity, and never aliases `src`.
pub(super) unsafe fn reduce_rows(
    acc: *mut f64,
    n: usize,
    src: *const f64,
    rows: usize,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    unsafe {
        let a = std::slice::from_raw_parts_mut(acc, n);
        for r in 0..rows {
            let row = std::slice::from_raw_parts(src.add(r * n), n);
            for (y, &x) in a.iter_mut().zip(row) {
                *y = f(*y, x);
            }
        }
    }
}

/// `Instr::Reduce` over any set of axes of a strided source: every source
/// element in the reduction's visiting order, folded into the output cell its
/// kept axes name, `acc[cell] = f(acc[cell], x)`. The folded `axes` are walked
/// with the first outermost: in ascending order that is the source's ROW-MAJOR
/// walk; any other order runs them outside the kept axes, so that each step
/// folds a whole row of cells.
/// `acc` is the row-major output box, already seeded with the identity, and
/// never aliases `src`. With `reverse`, the one folded axis `axes[0]` is
/// walked from its end.
///
/// Each output cell receives its own terms in the same order as an
/// element-at-a-time row-major walk, so the result is that walk's, bit for
/// bit; only the bookkeeping differs:
///
/// * axes of extent 1 are dropped, and two neighbouring axes merge into one
///   when the outer one's source step is the inner one's step times its
///   extent and the same holds of their output steps (both folded, or both
///   kept and neighbours in the output), which enumerates the same elements
///   in the same order;
/// * the innermost axis runs as a loop with constant steps, the odometer
///   advancing once per row;
/// * when the innermost axis is folded and the next one is kept, up to
///   [`FOLD_LANES`] neighbouring output cells fold side by side, each in its
///   own accumulator, so the sequential dependence of one cell's fold no
///   longer bounds the loop.
pub(super) unsafe fn reduce_strided(
    acc: *mut f64,
    src: *const f64,
    shape: &[usize],
    strides: &[i64],
    axes: &[u8],
    reverse: bool,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    let nd = shape.len();
    if shape.contains(&0) {
        return;
    }
    // Output (row-major) step of each kept source axis; 0 for a folded one.
    let folded = |d: usize| axes.contains(&(d as u8));
    let ostep = |d: usize| -> i64 {
        let after = (d + 1..nd).filter(|&k| !folded(k));
        if folded(d) {
            0
        } else {
            after.map(|k| shape[k] as i64).product()
        }
    };
    // `(extent, source step, output step)`, outermost first, with the
    // reversed axis walked by a negative step from its last element.
    let mut base = 0i64;
    let mut dims: SmallVec<[(usize, i64, i64); CALL_AXES]> = SmallVec::new();
    let sorted = axes.is_sorted();
    for k in 0..nd {
        // The `k`-th axis of the walk.
        let d = match axes.get(k) {
            _ if sorted => k,
            Some(&a) => a as usize,
            None => (0..nd)
                .filter(|&d| !folded(d))
                .nth(k - axes.len())
                .expect("the kept axes follow the folded ones"),
        };
        let mut s = strides[d];
        if reverse && axes.first() == Some(&(d as u8)) {
            base += s * (shape[d] as i64 - 1);
            s = -s;
        }
        if shape[d] == 1 {
            continue;
        }
        let o = ostep(d);
        if let Some(last) = dims.last_mut() {
            let n = shape[d] as i64;
            if last.1 == s * n && last.2 == o * n {
                *last = (last.0 * shape[d], s, o);
                continue;
            }
        }
        dims.push((shape[d], s, o));
    }
    unsafe {
        let src = src.offset(base as isize);
        if dims.is_empty() {
            *acc = f(*acc, *src);
            return;
        }
        let (len, ss, os) = dims[dims.len() - 1];
        let outer = &dims[..dims.len() - 1];
        // Folded innermost axis under a kept one: interleave its cells.
        let lanes = match outer.last() {
            Some(&(n, _, o)) if os == 0 && o != 0 => n.min(FOLD_LANES),
            _ => 1,
        };
        if lanes > 1 {
            let (n2, s2, o2) = outer[outer.len() - 1];
            let rest = &outer[..outer.len() - 1];
            for_rows(rest, |soff, doff| {
                let mut i = 0;
                while i + FOLD_LANES <= n2 {
                    let mut y = [0.0f64; FOLD_LANES];
                    for (l, y) in y.iter_mut().enumerate() {
                        *y = *acc.offset((doff + (i + l) as i64 * o2) as isize);
                    }
                    for j in 0..len as i64 {
                        for (l, y) in y.iter_mut().enumerate() {
                            let x = *src.offset((soff + (i + l) as i64 * s2 + j * ss) as isize);
                            *y = f(*y, x);
                        }
                    }
                    for (l, y) in y.iter().enumerate() {
                        *acc.offset((doff + (i + l) as i64 * o2) as isize) = *y;
                    }
                    i += FOLD_LANES;
                }
                for i in i..n2 {
                    let p = acc.offset((doff + i as i64 * o2) as isize);
                    let mut y = *p;
                    for j in 0..len as i64 {
                        y = f(y, *src.offset((soff + i as i64 * s2 + j * ss) as isize));
                    }
                    *p = y;
                }
            });
            return;
        }
        for_rows(outer, |soff, doff| {
            let row = src.offset(soff as isize);
            let a = acc.offset(doff as isize);
            if os == 0 {
                let mut y = *a;
                if ss == 1 {
                    for &x in std::slice::from_raw_parts(row, len) {
                        y = f(y, x);
                    }
                } else {
                    for j in 0..len as i64 {
                        y = f(y, *row.offset((j * ss) as isize));
                    }
                }
                *a = y;
            } else if ss == 1 && os == 1 {
                let d = std::slice::from_raw_parts_mut(a, len);
                for (y, &x) in d.iter_mut().zip(std::slice::from_raw_parts(row, len)) {
                    *y = f(*y, x);
                }
            } else {
                for j in 0..len as i64 {
                    let p = a.offset((j * os) as isize);
                    *p = f(*p, *row.offset((j * ss) as isize));
                }
            }
        });
    }
}

/// Output cells [`reduce_strided`] folds side by side.
const FOLD_LANES: usize = 4;

/// Call `row(source offset, output offset)` for every position of `dims`
/// (`(extent, source step, output step)`, outermost first) in row-major
/// order.
#[inline(always)]
fn for_rows(dims: &[(usize, i64, i64)], mut row: impl FnMut(i64, i64)) {
    let n = dims.len();
    let rows: usize = dims.iter().map(|d| d.0).product();
    let mut idx: CallDims = SmallVec::from_elem(0, n);
    let (mut soff, mut doff) = (0i64, 0i64);
    for _ in 0..rows {
        row(soff, doff);
        let mut d = n;
        while d > 0 {
            d -= 1;
            idx[d] += 1;
            soff += dims[d].1;
            doff += dims[d].2;
            if idx[d] < dims[d].0 {
                break;
            }
            soff -= dims[d].1 * dims[d].0 as i64;
            doff -= dims[d].2 * dims[d].0 as i64;
            idx[d] = 0;
        }
    }
}

/// `Instr::IndexGather`: `dst` (contiguous row-major over `spec.shape`)
/// receives, per output position, the source element the data subscript
/// `idx` selects along the spec's data axis (the zero ghost when
/// [`data_subscript`] says it is out of range), the other source axes being
/// affine in an output axis or fixed.
///
/// # Safety
/// `src` must be a live view of `spec.src_shape`, `idx` a scalar or a live
/// view aligned to `spec.shape`, and `dst` must hold `spec.shape`'s elements
/// without aliasing either (the coloring treats the instruction as
/// alias-unsafe).
pub(super) unsafe fn index_gather(dst: *mut f64, spec: &IndexGatherSpec, src: &SrcView, idx: &Rv) {
    debug_assert_eq!(src.shape, &spec.src_shape[..], "IndexGather source box");
    let shape = &spec.shape[..];
    let nd = shape.len();
    let data_d = spec.data_axis();
    let n_data = src.shape[data_d];
    let s_data = src.strides[data_d];
    // The source offset of every non-data axis, as `base + Σ step[a]·pos[a]`.
    let mut base = 0i64;
    let mut step_out: DimI = DimI::from_elem(0, nd);
    for (d, ax) in spec.axes.iter().enumerate() {
        match *ax {
            GatherAxis::Data => {}
            GatherAxis::Fixed(i) => base += src.strides[d] * i as i64,
            GatherAxis::Affine { axis, off } => {
                base += src.strides[d] * off;
                step_out[axis as usize] += src.strides[d];
            }
        }
    }
    let (ip, istr): (*const f64, DimI) = match idx {
        Rv::S(v) => (v as *const f64, DimI::from_elem(0, nd)),
        Rv::V { ptr, strides } => (*ptr, strides.clone()),
    };
    if shape.contains(&0) {
        return;
    }
    if nd == 0 {
        let v = unsafe { *ip };
        let x = match data_subscript(v, n_data) {
            Some(p) => unsafe { *src.ptr.offset((base + s_data * p as i64) as isize) },
            None => 0.0,
        };
        unsafe { *dst = x };
        return;
    }
    // A subscript that does not vary along the innermost axes is resolved
    // once per run of them, and the run is a plain copy.
    let head = (0..nd)
        .rev()
        .find(|&a| shape[a] > 1 && istr[a] != 0)
        .map_or(0, |a| a + 1);
    if total(&shape[head..]) > 1 {
        // SAFETY: the caller's contract.
        unsafe {
            index_gather_runs(
                dst,
                shape,
                head,
                &step_out,
                base,
                src,
                (n_data, s_data),
                ip,
                &istr,
            )
        };
        return;
    }
    // The last output axis runs as a tight inner loop with constant steps;
    // the odometer advances once per row.
    let last = nd - 1;
    let row = shape[last];
    let (s_step, i_step) = (step_out[last], istr[last]);
    let rows = total(&shape[..last]);
    // A subscript that varies along the last axis alone (one per lane) is
    // resolved once for all rows.
    if rows > 1 && (0..last).all(|a| shape[a] == 1 || istr[a] == 0) {
        let outer: SmallVec<[(usize, i64, i64); CALL_AXES]> =
            (0..last).map(|a| (shape[a], step_out[a], 0)).collect();
        let mut offsets = [0i64; 128];
        'gather: {
            for start in (0..row).step_by(offsets.len()) {
                let len = (row - start).min(offsets.len());
                let at = &mut offsets[..len];
                for (i, offset) in at.iter_mut().enumerate() {
                    let j = (start + i) as i64;
                    // SAFETY: the caller's contract.
                    let v = unsafe { *ip.offset((j * i_step) as isize) };
                    let Some(p) = data_subscript(v, n_data) else {
                        // A ghost read takes the general loop for the whole box.
                        break 'gather;
                    };
                    *offset = p as i64 * s_data + j * s_step;
                }
                let mut k = start;
                for_rows(&outer, |soff, _| {
                    // SAFETY: the caller's contract; every position is in range.
                    unsafe {
                        let from = src.ptr.offset((base + soff) as isize);
                        let to = std::slice::from_raw_parts_mut(dst.add(k), len);
                        for (d, &p) in to.iter_mut().zip(at.iter()) {
                            *d = *from.offset(p as isize);
                        }
                    }
                    k += row;
                });
            }
            return;
        }
    }
    let mut pos: CallDims = CallDims::from_elem(0, last);
    let (mut soff, mut ioff) = (base, 0i64);
    let mut k = 0usize;
    for _ in 0..rows {
        let (mut so, mut io) = (soff, ioff);
        for _ in 0..row {
            let v = unsafe { *ip.offset(io as isize) };
            let x = match data_subscript(v, n_data) {
                Some(p) => unsafe { *src.ptr.offset((so + s_data * p as i64) as isize) },
                None => 0.0,
            };
            unsafe { *dst.add(k) = x };
            k += 1;
            so += s_step;
            io += i_step;
        }
        // Row-major odometer over the leading axes.
        let mut d = last;
        while d > 0 {
            d -= 1;
            pos[d] += 1;
            soff += step_out[d];
            ioff += istr[d];
            if pos[d] < shape[d] {
                break;
            }
            soff -= step_out[d] * shape[d] as i64;
            ioff -= istr[d] * shape[d] as i64;
            pos[d] = 0;
        }
    }
}

/// [`index_gather`] where the subscript varies along the output axes before
/// `head` only: one resolution per position of those, then the box of the
/// other axes copied whole (or filled with the ghost zero). `data` is the
/// data axis's extent and source stride, `base` and `step_out` the source
/// offset of the other axes.
///
/// # Safety
/// As [`index_gather`].
#[allow(clippy::too_many_arguments)]
unsafe fn index_gather_runs(
    dst: *mut f64,
    shape: &[usize],
    head: usize,
    step_out: &[i64],
    base: i64,
    src: &SrcView,
    data: (usize, i64),
    ip: *const f64,
    istr: &[i64],
) {
    let (n_data, s_data) = data;
    let nd = shape.len();
    let run = total(&shape[head..]);
    // The innermost axes over which the source is contiguous: one copy each.
    let (mut split, mut row) = (nd, 1usize);
    while split > head && (shape[split - 1] == 1 || step_out[split - 1] == row as i64) {
        split -= 1;
        row *= shape[split];
    }
    // No contiguous axis: one strided loop over the last one of more than one
    // element.
    let strided = row == 1;
    if strided {
        split -= 1;
        row = shape[split];
    }
    let step = if strided { step_out[split] } else { 1 };
    #[cfg(test)]
    if step != 1 && row == run {
        FULL_STRIDED_RUNS.set(FULL_STRIDED_RUNS.get() + 1);
    }
    // Row steps of the output within one run.
    let mut rows: SmallVec<[(usize, i64, i64); CALL_AXES]> = SmallVec::new();
    let mut out_step = run as i64;
    for a in head..split {
        out_step /= shape[a] as i64;
        rows.push((shape[a], step_out[a], out_step));
    }
    let mut lead: SmallVec<[(usize, i64, i64); CALL_AXES]> = SmallVec::new();
    for a in 0..head {
        lead.push((shape[a], step_out[a], istr[a]));
    }
    let mut k = 0usize;
    for_rows(&lead, |soff, ioff| {
        // SAFETY: the caller's contract: `idx` is live at every position of
        // the box, the resolved position lies on the data axis, and `dst`
        // holds the box.
        unsafe {
            let d0 = dst.add(k);
            k += run;
            let Some(p) = data_subscript(*ip.offset(ioff as isize), n_data) else {
                std::slice::from_raw_parts_mut(d0, run).fill(0.0);
                return;
            };
            let s0 = src.ptr.offset((base + soff + s_data * p as i64) as isize);
            for_rows(&rows, |so, dof| {
                let (s, d) = (s0.offset(so as isize), d0.offset(dof as isize));
                if step == 1 {
                    std::ptr::copy_nonoverlapping(s, d, row);
                } else {
                    for j in 0..row {
                        *d.add(j) = *s.offset(j as isize * step as isize);
                    }
                }
            });
        }
    });
}

/// Whether any element is `NaN`: a branch-free pass over each block of
/// elements, so that the loop vectorizes.
pub(super) fn any_nan(a: &[f64]) -> bool {
    a.chunks(256)
        .any(|c| c.iter().fold(false, |any, v| any | v.is_nan()))
}

/// `Instr::DataGather`: `dst` (contiguous row-major over `spec.shape`)
/// receives, per element, what [`DataGatherSpec::at`] resolves its
/// subscripts `subs` to: the source element, the zero ghost, or `NaN` at a
/// fault. Returns whether any element faulted; the caller then finds the
/// one the oracle latches first ([`DataGatherSpec::first_fault`]).
///
/// # Safety
/// `src` must be a live row-major view of `spec.src_shape`, each `subs[d]` a
/// scalar or a live view aligned to `spec.shape`, and `dst` must hold
/// `spec.shape`'s elements without aliasing any of them.
pub(super) unsafe fn data_gather(
    dst: *mut f64,
    spec: &DataGatherSpec,
    src: &SrcView,
    subs: &[Rv],
) -> bool {
    debug_assert_eq!(src.shape, &spec.src_shape[..], "DataGather source box");
    debug_assert!(src.strides[..] == rm_strides(src.shape)[..]);
    let shape = &spec.shape[..];
    let nd = shape.len();
    let n = total(shape);
    let mut faulted = false;
    let read = |at: DataAt, faulted: &mut bool| -> f64 {
        match at {
            DataAt::Elem(p) => unsafe { *src.ptr.add(p) },
            DataAt::Ghost => 0.0,
            DataAt::Fault { .. } => {
                *faulted = true;
                f64::NAN
            }
        }
    };
    let m = subs.len();
    if n == 0 {
        return false;
    }
    debug_assert_eq!(m, spec.src_shape.len());
    if (1..=4).contains(&m) {
        unsafe {
            match m {
                1 => gather_rows::<1>(dst, spec, src.ptr, subs, &mut faulted),
                2 => gather_rows::<2>(dst, spec, src.ptr, subs, &mut faulted),
                3 => gather_rows::<3>(dst, spec, src.ptr, subs, &mut faulted),
                _ => gather_rows::<4>(dst, spec, src.ptr, subs, &mut faulted),
            }
        }
        return faulted;
    }
    let mut ptrs: SmallVec<[*const f64; CALL_AXES]> = SmallVec::with_capacity(m);
    let mut strs: SmallVec<[DimI; CALL_AXES]> = SmallVec::with_capacity(m);
    for sub in subs {
        match sub {
            Rv::S(v) => {
                ptrs.push(v as *const f64);
                strs.push(DimI::from_elem(0, nd));
            }
            Rv::V { ptr, strides } => {
                ptrs.push(*ptr);
                strs.push(strides.clone());
            }
        }
    }
    let mut offs: DimI = DimI::from_elem(0, m);
    let mut pos: CallDims = CallDims::from_elem(0, nd);
    for k in 0..n {
        let at = spec.at(|d| unsafe { *ptrs[d].offset(offs[d] as isize) });
        let x = read(at, &mut faulted);
        unsafe { *dst.add(k) = x };
        let mut a = nd;
        while a > 0 {
            a -= 1;
            pos[a] += 1;
            for d in 0..m {
                offs[d] += strs[d][a];
            }
            if pos[a] < shape[a] {
                break;
            }
            for d in 0..m {
                offs[d] -= strs[d][a] * shape[a] as i64;
            }
            pos[a] = 0;
        }
    }
    faulted
}

/// Subscript `d` of a [`data_gather`] at row-major element `k` of `shape`.
///
/// # Safety
/// As for [`data_gather`].
pub(super) unsafe fn data_gather_sub(sub: &Rv, shape: &[usize], k: usize) -> f64 {
    match sub {
        Rv::S(v) => *v,
        Rv::V { ptr, strides } => {
            let mut rest = k;
            let mut off = 0i64;
            for a in (0..shape.len()).rev() {
                let n = shape[a].max(1);
                off += (rest % n) as i64 * strides[a];
                rest /= n;
            }
            unsafe { *ptr.offset(off as isize) }
        }
    }
}

/// `Instr::TableGather`: `dst[k] = src[pos[k]]`, the zero ghost where
/// `pos[k]` is [`GATHER_GHOST`]. `pos` holds ROW-MAJOR flat positions into
/// `src.shape`, which a source with other strides (a state array read in
/// place, column-major) reaches by unravelling each one.
///
/// With `run > 1` the positions are runs of that many consecutive elements,
/// copied run by run.
pub(super) unsafe fn table_gather(dst: *mut f64, src: &SrcView, pos: &[u32], run: usize) {
    let rm = rm_strides(src.shape);
    unsafe {
        if src.strides[..] == rm[..] {
            if run > 1 {
                for (r, p) in pos.chunks_exact(run).enumerate() {
                    std::ptr::copy_nonoverlapping(
                        src.ptr.add(p[0] as usize),
                        dst.add(r * run),
                        run,
                    );
                }
                return;
            }
            for (k, &p) in pos.iter().enumerate() {
                *dst.add(k) = if p == GATHER_GHOST {
                    0.0
                } else {
                    *src.ptr.add(p as usize)
                };
            }
            return;
        }
        for (k, &p) in pos.iter().enumerate() {
            *dst.add(k) = if p == GATHER_GHOST {
                0.0
            } else {
                let mut rest = p as i64;
                let mut off = 0i64;
                for d in 0..src.shape.len() {
                    off += (rest / rm[d]) * src.strides[d];
                    rest %= rm[d];
                }
                *src.ptr.offset(off as isize)
            };
        }
    }
}

/// `Instr::SegReduce` over a list grouped by lanes ([`SegTable::lanes`]): row
/// `q` of `dst` folds the rows of terms `rows[q] .. rows[q + 1]` from `init`,
/// one row after another, skipping a lane's term whose `mask` entry is `0`.
pub(super) unsafe fn seg_reduce_lanes(
    dst: *mut f64,
    src: *const f64,
    mask: Option<*const f64>,
    rows: &[u32],
    lanes: usize,
    init: f64,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    unsafe {
        for q in 0..rows.len() - 1 {
            let acc = std::slice::from_raw_parts_mut(dst.add(q * lanes), lanes);
            let term = |j: usize| std::slice::from_raw_parts(src.add(j * lanes), lanes);
            let (mut j, b) = (rows[q] as usize, rows[q + 1] as usize);
            if let Some(m) = mask {
                acc.fill(init);
                for j in j..b {
                    let keep = std::slice::from_raw_parts(m.add(j * lanes), lanes);
                    for ((y, &x), &k) in acc.iter_mut().zip(term(j)).zip(keep) {
                        *y = if k != 0.0 { f(*y, x) } else { *y };
                    }
                }
                continue;
            }
            if j == b {
                acc.fill(init);
                continue;
            }
            for (y, &x) in acc.iter_mut().zip(term(j)) {
                *y = f(init, x);
            }
            j += 1;
            // Two terms a pass, in order: half the loads and stores of the row.
            while j + 1 < b {
                for ((y, &x), &z) in acc.iter_mut().zip(term(j)).zip(term(j + 1)) {
                    *y = f(f(*y, x), z);
                }
                j += 2;
            }
            if j < b {
                for (y, &x) in acc.iter_mut().zip(term(j)) {
                    *y = f(*y, x);
                }
            }
        }
    }
}

/// `Instr::SegReduce`: output cell `c` folds `src[rows[c] .. rows[c + 1]]`
/// from `init`, in order, skipping every term whose `mask` entry is `0`.
/// `src` and `mask` start at tuple `base`.
pub(super) unsafe fn seg_reduce(
    dst: *mut f64,
    src: *const f64,
    mask: Option<*const f64>,
    rows: &[u32],
    base: usize,
    init: f64,
    f: impl Fn(f64, f64) -> f64 + Copy,
) {
    unsafe {
        for c in 0..rows.len() - 1 {
            let (a, b) = (rows[c] as usize - base, rows[c + 1] as usize - base);
            let mut acc = init;
            match mask {
                None => {
                    for k in a..b {
                        acc = f(acc, *src.add(k));
                    }
                }
                Some(m) => {
                    for k in a..b {
                        if *m.add(k) != 0.0 {
                            acc = f(acc, *src.add(k));
                        }
                    }
                }
            }
            *dst.add(c) = acc;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every element of a `shape` box, as its multi-index, row-major.
    fn cells(shape: &[usize]) -> Vec<Vec<usize>> {
        let mut out = vec![vec![]];
        for &n in shape {
            out = out
                .into_iter()
                .flat_map(|c| {
                    (0..n).map(move |i| {
                        let mut c = c.clone();
                        c.push(i);
                        c
                    })
                })
                .collect();
        }
        out
    }

    fn off(ix: &[usize], st: &[i64]) -> usize {
        ix.iter().zip(st).map(|(&i, &s)| i as i64 * s).sum::<i64>() as usize
    }

    /// [`data_gather`] places every element as [`DataGatherSpec::at`] does,
    /// for one to five subscripts over boxes of one to five axes, each
    /// subscript a scalar or a view that is contiguous, transposed, or the
    /// same along some axes, with whole, fractional and outside values under
    /// every boundary.
    #[test]
    fn data_gather_reads_what_the_spec_resolves() {
        use super::super::super::ir::{DataAt, ScalarReadKind};
        use crate::value_invention::BoundaryKind;
        let shapes: [&[usize]; 8] = [
            &[],
            &[7],
            &[3, 5],
            &[1, 6],
            &[2, 3, 4],
            &[4, 3, 2, 1],
            &[2, 3, 2, 3],
            &[2, 1, 3, 2, 2],
        ];
        let boundaries = [
            Some(BoundaryKind::Error),
            Some(BoundaryKind::Clamp),
            Some(BoundaryKind::Periodic),
            None,
        ];
        let mut seen = [0usize; 3];
        for (m, shape, forms) in (1..=5usize)
            .flat_map(|m| shapes.map(|s| (m, s)))
            .flat_map(|(m, s)| (0..5usize).map(move |f| (m, s, f)))
        {
            for boundary in boundaries {
                let n = total(shape);
                let spec = DataGatherSpec {
                    subs: SmallVec::new(),
                    kind: match boundary {
                        Some(b) => ScalarReadKind::ConstArray {
                            name: "C".into(),
                            policy: SmallVec::from_elem(b, m),
                        },
                        None => ScalarReadKind::ZeroGhost,
                    },
                    src_shape: (0..m).map(|d| 2 + d % 3).collect(),
                    shape: shape.iter().copied().collect(),
                    order: None,
                    reversed: forms % 2 == 1,
                };
                let src: Vec<f64> = (0..total(&spec.src_shape)).map(|v| v as f64).collect();
                let src_strides = rm_strides(&spec.src_shape);
                let view = SrcView {
                    ptr: src.as_ptr(),
                    shape: &spec.src_shape,
                    strides: &src_strides,
                };
                let vals: Vec<Vec<f64>> = (0..m)
                    .map(|d| {
                        let value = |k: usize| match (k * 7 + d * 3 + forms) % 19 {
                            0 => 0.0,
                            1 => 6.0,
                            2 => 1.5,
                            3 => f64::NAN,
                            v => (v % 2 + 1) as f64,
                        };
                        (0..n.max(1)).map(value).collect()
                    })
                    .collect();
                let subs: Vec<Rv> = vals
                    .iter()
                    .enumerate()
                    .map(|(d, v)| {
                        let mut strides = match (d + forms) % 5 {
                            0 => return Rv::S(v[0]),
                            1 => cm_strides(shape),
                            _ => rm_strides(shape),
                        };
                        // The same along one axis, or along all but one.
                        for (a, s) in strides.iter_mut().enumerate() {
                            match (d + forms) % 5 {
                                3 if a == forms % shape.len().max(1) => *s = 0,
                                4 if a != d % shape.len().max(1) => *s = 0,
                                _ => {}
                            }
                        }
                        Rv::V {
                            ptr: v.as_ptr(),
                            strides,
                        }
                    })
                    .collect();
                let mut dst = vec![-1.0; n];
                GATHER_RESOLUTIONS.set(0);
                let faulted = unsafe { data_gather(dst.as_mut_ptr(), &spec, &view, &subs) };
                // A scalar zero subscript broadcasts one boundary lookup across the row.
                if m == 1 && forms == 0 && shape == [7] {
                    assert_eq!(GATHER_RESOLUTIONS.get(), 1);
                }
                let mut any = false;
                for (k, got) in dst.iter().enumerate() {
                    let at = spec.at(|d| unsafe { data_gather_sub(&subs[d], &spec.shape, k) });
                    let want = match at {
                        DataAt::Elem(p) => {
                            seen[0] += 1;
                            src[p]
                        }
                        DataAt::Ghost => {
                            seen[1] += 1;
                            0.0
                        }
                        DataAt::Fault { .. } => {
                            seen[2] += 1;
                            any = true;
                            f64::NAN
                        }
                    };
                    assert_eq!(
                        got.to_bits(),
                        want.to_bits(),
                        "{m} subscripts over {shape:?}, form {forms}, {boundary:?}, element {k}"
                    );
                }
                assert_eq!(faulted, any, "{m} subscripts over {shape:?}, form {forms}");
            }
        }
        assert!(seen.iter().all(|&s| s > 100), "{seen:?}");
    }

    /// The row-folding and row-copy paths move exactly the elements the
    /// per-element walk moves, for sub-boxes of whole rows, partial rows,
    /// transposed and strided views.
    #[test]
    fn copy_strided_matches_the_element_walk() {
        let cases: Vec<(Vec<usize>, Vec<i64>, Vec<i64>)> = vec![
            // A sub-box of whole rows of a [6, 4, 5] box into a dense one.
            (vec![2, 4, 5], vec![20, 5, 1], vec![20, 5, 1]),
            // Partial rows: [3, 2, 3] out of [6, 4, 5].
            (vec![3, 2, 3], vec![20, 5, 1], vec![6, 3, 1]),
            // Transposed source.
            (vec![4, 5], vec![1, 4], vec![5, 1]),
            // Strided inner axis on one side only.
            (vec![3, 4], vec![8, 2], vec![4, 1]),
            // Contiguous inner pair, strided outer.
            (vec![2, 3, 4], vec![40, 4, 1], vec![12, 4, 1]),
            // Rows long enough for the row copy: whole rows, then partial.
            (vec![2, 3, 80], vec![480, 80, 1], vec![240, 80, 1]),
            (vec![2, 3, 70], vec![480, 80, 1], vec![210, 70, 1]),
        ];
        for (shape, sst, dst_st) in cases {
            let span = |st: &[i64]| -> usize {
                shape
                    .iter()
                    .zip(st)
                    .map(|(&n, &s)| (n - 1) as i64 * s)
                    .sum::<i64>() as usize
                    + 1
            };
            let src: Vec<f64> = (0..span(&sst)).map(|k| k as f64 + 0.5).collect();
            let mut got = vec![-1.0f64; span(&dst_st)];
            let mut want = got.clone();
            unsafe { copy_strided(got.as_mut_ptr(), &dst_st, src.as_ptr(), &sst, &shape) };
            for c in cells(&shape) {
                want[off(&c, &dst_st)] = src[off(&c, &sst)];
            }
            assert_eq!(got, want, "shape {shape:?} src {sst:?} dst {dst_st:?}");
        }
    }

    /// `zero_uncovered` zeroes exactly the elements outside every segment
    /// block and leaves the covered ones alone: on long rows always, on
    /// short rows when asked to be exact (a split gather's other shares copy
    /// meanwhile).
    #[test]
    fn zero_uncovered_zeroes_exactly_the_ghosts() {
        for (inner, exact) in [(70, false), (10, true)] {
            let shape: DimU = SmallVec::from_slice(&[4, 3, inner]);
            let last: SmallVec<[(usize, usize, usize); 2]> = if inner == 70 {
                SmallVec::from_slice(&[(30, 35, 0), (0, 20, 0)])
            } else {
                SmallVec::from_slice(&[(6, 3, 0), (0, 2, 0)])
            };
            let segs: SmallVec<[SmallVec<[(usize, usize, usize); 2]>; 4]> =
                SmallVec::from_vec(vec![
                    SmallVec::from_slice(&[(1, 3, 0)]),
                    SmallVec::from_slice(&[(0, 1, 0), (2, 1, 0)]),
                    last,
                ]);
            let plan = GatherPlan {
                fixed_desc: SmallVec::new(),
                perm: SmallVec::from_slice(&[0, 1, 2]),
                mapped: SmallVec::from_slice(&[true, true, true]),
                segs,
                shape: shape.clone(),
                origin: SmallVec::from_slice(&[1, 1, 1]),
                src_shape: shape.clone(),
                src_origin: SmallVec::from_slice(&[1, 1, 1]),
            };
            let mut out = vec![7.0f64; 4 * 3 * inner];
            unsafe { zero_uncovered(&plan, out.as_mut_ptr(), exact) };
            for (k, c) in cells(&shape).iter().enumerate() {
                let covered = (0..3).all(|d| seg_covers(&plan, d, c[d]));
                assert_eq!(out[k], if covered { 7.0 } else { 0.0 }, "cell {c:?}");
            }
        }
    }

    /// `ChunkGather::fill` writes, over any window of the box, exactly the
    /// per-element definition (`src_offset`): unit and wider shifts along
    /// every axis (the flat-shift path), and plans it does not take
    /// (two segments on an axis, a source of another layout).
    #[test]
    fn chunk_gather_fill_matches_its_definition() {
        type Segs = SmallVec<[SmallVec<[(usize, usize, usize); 2]>; 4]>;
        let shift = |n: usize, d: i64| -> SmallVec<[(usize, usize, usize); 2]> {
            let k = d.unsigned_abs() as usize;
            if d >= 0 {
                SmallVec::from_slice(&[(0, n - k, k)])
            } else {
                SmallVec::from_slice(&[(k, n - k, 0)])
            }
        };
        let rm = |shape: &[usize]| -> SmallVec<[i64; 4]> {
            let mut st: SmallVec<[i64; 4]> = SmallVec::from_elem(1, shape.len());
            for a in (0..shape.len().saturating_sub(1)).rev() {
                st[a] = st[a + 1] * shape[a + 1] as i64;
            }
            st
        };
        let mut cases: Vec<(DimU, Segs, SmallVec<[i64; 4]>)> = Vec::new();
        for shape in [vec![7usize], vec![10, 10], vec![3, 4, 5], vec![4, 3, 2, 6]] {
            let nd = shape.len();
            for a in 0..nd {
                for d in [-2i64, -1, 1, 2] {
                    if d.unsigned_abs() as usize >= shape[a] {
                        continue;
                    }
                    let segs: Segs = (0..nd)
                        .map(|b| {
                            if b == a {
                                shift(shape[b], d)
                            } else {
                                shift(shape[b], 0)
                            }
                        })
                        .collect();
                    cases.push((SmallVec::from_slice(&shape), segs, rm(&shape)));
                }
            }
            // Every axis shifted at once.
            let segs: Segs = (0..nd).map(|b| shift(shape[b], 1)).collect();
            cases.push((SmallVec::from_slice(&shape), segs, rm(&shape)));
        }
        // Two segments on an axis, and a wider source: the row walk.
        let mut two: Segs = SmallVec::new();
        two.push(SmallVec::from_slice(&[(0, 2, 1), (3, 1, 0)]));
        two.push(shift(5, 1));
        cases.push((SmallVec::from_slice(&[4, 5]), two, rm(&[4, 5])));
        let mut wide: Segs = SmallVec::new();
        wide.push(shift(4, 1));
        wide.push(shift(5, 0));
        cases.push((
            SmallVec::from_slice(&[4, 5]),
            wide,
            SmallVec::from_slice(&[7, 1]),
        ));
        // Whole-box covers: a broadcast axis (stride 0) over a fixed slice of
        // a wider source (the `base` offset), and a plain permuted read.
        let full = |n: usize| -> SmallVec<[(usize, usize, usize); 2]> {
            SmallVec::from_slice(&[(0, n, 0)])
        };
        let mut bc: Segs = SmallVec::new();
        bc.push(full(5));
        bc.push(full(3));
        bc.push(full(4));
        cases.push((
            SmallVec::from_slice(&[5, 3, 4]),
            bc.clone(),
            SmallVec::from_slice(&[8, 2, 0]),
        ));
        // A contiguous inner row broadcast across the middle axis.
        cases.push((
            SmallVec::from_slice(&[5, 3, 4]),
            bc.clone(),
            SmallVec::from_slice(&[4, 0, 1]),
        ));
        cases.push((
            SmallVec::from_slice(&[5, 3, 4]),
            bc,
            SmallVec::from_slice(&[1, 20, 5]),
        ));
        for (i, (shape, segs, strides)) in cases.into_iter().enumerate() {
            let g = ChunkGather {
                base: (i % 3) as i64,
                segs,
                strides,
                shape: shape.clone(),
                whole: false,
                offsets: None,
                repeat: 0,
                invariant: false,
            };
            let n: usize = shape.iter().product();
            let src: Vec<f64> = (0..4 * n).map(|k| k as f64 + 0.25).collect();
            let want: Vec<f64> = (0..n)
                .map(|f| g.src_offset(f).map_or(0.0, |o| src[o as usize]))
                .collect();
            // Read row by row and, where it applies, through the inner
            // offsets.
            for g in [g.clone(), g.with_offsets()] {
                for (at, c) in [(0, n), (1, n - 1), (n / 3, n / 2), (n - 1, 1), (2, 3)] {
                    if c == 0 || at + c > n {
                        continue;
                    }
                    let mut got = vec![f64::NAN; c];
                    unsafe { g.fill(src.as_ptr(), at, c, got.as_mut_ptr()) };
                    assert_eq!(got, want[at..at + c], "{g:?} window {at}+{c}");
                }
            }
        }
    }

    /// A box whose leading axes are broadcast repeats after the rest of its
    /// axes, and one period laid out holds every position's element. A box
    /// that repeats only within each step of a leading axis, one with a
    /// ghost along a broadcast axis, and one with no broadcast axis in front
    /// do not repeat.
    #[test]
    fn only_a_leading_broadcast_repeats() {
        let gather = |shape: &[usize], strides: &[i64], first: (usize, usize, usize)| ChunkGather {
            segs: shape
                .iter()
                .enumerate()
                .map(|(a, &n)| SmallVec::from_slice(&[if a == 0 { first } else { (0, n, 0) }]))
                .collect(),
            strides: SmallVec::from_slice(strides),
            shape: SmallVec::from_slice(shape),
            whole: false,
            base: 2,
            offsets: None,
            repeat: 0,
            invariant: false,
        };
        let all = (0, 4, 0);
        for (g, want) in [
            // A row over the leading axis; over the two leading axes; a
            // broadcast axis inside the period; a value constant over the box.
            (gather(&[4, 5], &[0, 1], all), Some(5)),
            (gather(&[4, 3, 5], &[0, 0, 1], all), Some(5)),
            (gather(&[4, 3, 5], &[0, 7, 0], all), Some(15)),
            (gather(&[4, 3], &[0, 0], all), Some(1)),
            // An axis of one position in front does not matter.
            (gather(&[1, 4, 5], &[9, 0, 1], (0, 1, 0)), Some(5)),
            (gather(&[1, 5], &[9, 1], (0, 1, 0)), None),
            // The row repeats along the middle axis, and the leading axis
            // selects another one.
            (gather(&[4, 3, 5], &[6, 0, 1], all), None),
            (gather(&[4, 5], &[5, 1], all), None),
            // A broadcast axis with a ghost: its last position is zero.
            (gather(&[4, 5], &[0, 1], (0, 3, 0)), None),
        ] {
            assert_eq!(g.period(), want, "{g:?}");
            let Some(p) = want else { continue };
            let src: Vec<f64> = (0..64).map(|k| k as f64 + 0.25).collect();
            let g = ChunkGather { repeat: p, ..g }.with_offsets();
            for len in [p, p + 1, 2 * p, 3 * p + 2] {
                let mut got = vec![f64::NAN; len];
                unsafe { g.fill_repeated(src.as_ptr(), len, got.as_mut_ptr()) };
                let n: usize = g.shape.iter().product();
                for (k, x) in got.iter().enumerate() {
                    let o = g.src_offset(k % p).expect("no ghost");
                    assert_eq!(*x, src[o as usize], "{g:?} position {k}");
                }
                for k in 0..n {
                    assert_eq!(g.src_offset(k), g.src_offset(k % p), "{g:?} position {k}");
                }
            }
        }
    }

    /// The scan and the bisection both give the `+0.0`-seeded fold of the
    /// 0/1 indicator, over windows on both sides of [`COUNT_SCAN_MAX`],
    /// sorted (with duplicates and signed zeros) and not (with NaN keys), at
    /// queries including NaN, the infinities and both zeros; one query at a
    /// time and over a strided array of queries.
    #[test]
    fn count_kernels_match_the_fold() {
        let pool = [-2.0, -0.0, 0.0, 0.5, 0.5, 1.0, 3.0, f64::NAN];
        let queries = [
            f64::NEG_INFINITY,
            -3.0,
            -0.0,
            0.0,
            0.5,
            1.0,
            2.0,
            9.0,
            f64::INFINITY,
            f64::NAN,
        ];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for trial in 0..600 {
            let len = (next() % (2 * COUNT_SCAN_MAX as u64 + 8)) as usize;
            let mut w: Vec<f64> = (0..len)
                .map(|_| pool[(next() % pool.len() as u64) as usize])
                .collect();
            if trial % 2 == 0 {
                w.retain(|v| !v.is_nan());
                w.sort_by(|a, b| a.partial_cmp(b).unwrap());
            }
            let flag = trial % 4 == 0 && non_decreasing(w.len(), |j| w[j]);
            for rel in [CountRel::Le, CountRel::Lt, CountRel::Ge, CountRel::Gt] {
                let fold = |x: f64| {
                    w.iter().fold(0.0f64, |acc, &a| {
                        acc + if rel.holds(a, x) { 1.0 } else { 0.0 }
                    })
                };
                let bisect = count_bisects(&w, flag);
                for &x in &queries {
                    let got = count_one(rel, &w, bisect, x);
                    assert_eq!(got.to_bits(), fold(x).to_bits(), "{rel:?} {x} on {w:?}");
                }
                // Every other query of a doubled list, as a strided view.
                let xs: Vec<f64> = queries.iter().flat_map(|&q| [q, 7.0]).collect();
                let mut dst = vec![0.0f64; queries.len()];
                let xv = Rv::V {
                    ptr: xs.as_ptr(),
                    strides: DimI::from_slice(&[2]),
                };
                unsafe { count_many(dst.as_mut_ptr(), &[queries.len()], &xv, rel, &w, flag) };
                for (k, &x) in queries.iter().enumerate() {
                    assert_eq!(dst[k].to_bits(), fold(x).to_bits(), "{rel:?} {x} on {w:?}");
                }
            }
        }
    }

    /// Every path of [`data_gather`] (one subscript, two to four direct ones,
    /// the nested loops, the odometer) writes `NaN` at an element whose
    /// subscript is outside the source, and only there: what a rule's fault
    /// scan starts from.
    #[test]
    fn every_data_gather_path_marks_its_faults_with_nan() {
        use super::super::super::ir::{DataAt, ScalarReadKind};
        use crate::value_invention::BoundaryKind;
        for m in 1..=5usize {
            for shape in [&[7usize][..], &[3, 5], &[2, 3, 4], &[2, 3, 2, 2]] {
                for contiguous in [true, false] {
                    let n = total(shape);
                    let spec = DataGatherSpec {
                        subs: SmallVec::new(),
                        kind: ScalarReadKind::ConstArray {
                            name: "C".into(),
                            policy: SmallVec::from_elem(BoundaryKind::Error, m),
                        },
                        src_shape: SmallVec::from_elem(3, m),
                        shape: shape.iter().copied().collect(),
                        order: None,
                        reversed: false,
                    };
                    let src: Vec<f64> = (0..3usize.pow(m as u32)).map(|v| v as f64).collect();
                    let src_strides = rm_strides(&spec.src_shape);
                    let view = SrcView {
                        ptr: src.as_ptr(),
                        shape: &spec.src_shape,
                        strides: &src_strides,
                    };
                    // Subscripts 1 to 3, and past either end at a few cells.
                    let vals: Vec<Vec<f64>> = (0..m)
                        .map(|d| {
                            (0..n)
                                .map(|k| match (k * 5 + d * 3) % 11 {
                                    0 => 0.0,
                                    1 => 4.0,
                                    v => (v % 3 + 1) as f64,
                                })
                                .collect()
                        })
                        .collect();
                    let strides = if contiguous {
                        rm_strides(shape)
                    } else {
                        cm_strides(shape)
                    };
                    let subs: Vec<Rv> = vals
                        .iter()
                        .map(|v| Rv::V {
                            ptr: v.as_ptr(),
                            strides: strides.clone(),
                        })
                        .collect();
                    let mut dst = vec![-1.0; n];
                    let faulted = unsafe { data_gather(dst.as_mut_ptr(), &spec, &view, &subs) };
                    let mut any = false;
                    for (k, got) in dst.iter().enumerate() {
                        let at = spec.at(|d| unsafe { data_gather_sub(&subs[d], &spec.shape, k) });
                        let what = format!("{m} subscripts over {shape:?}, element {k}");
                        match at {
                            DataAt::Elem(p) => assert_eq!(*got, src[p], "{what}"),
                            DataAt::Ghost => panic!("{what}: a const array has no ghost"),
                            DataAt::Fault { .. } => {
                                any = true;
                                assert!(got.is_nan(), "{what}: {got}");
                            }
                        }
                    }
                    assert!(any && faulted && any_nan(&dst));
                }
            }
        }
        assert!(!any_nan(&[0.0; 600]));
        for k in [0, 255, 256, 599] {
            let mut a = [0.0; 600];
            a[k] = f64::NAN;
            assert!(any_nan(&a), "element {k}");
        }
    }
}
