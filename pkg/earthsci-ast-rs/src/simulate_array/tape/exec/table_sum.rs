//! [`Instr::TableSum`]: a sum of products whose table is read in the loop.

use super::super::ir::*;
use super::super::table_sum::MAX_AXES;
use super::kernels::gather_strides;
use super::resolve::{Rv, SrcView};

/// Lanes summed at once, each sum held in a register over all its terms: one
/// vector of four, or two of two.
const WIDTH: usize = 4;
/// The lanes whose positions are found ahead of their sums.
const AHEAD: usize = 128;
/// The position of a lane that reads the zero ghost.
const GHOST: i64 = i64::MIN;

/// An axis walked beside the lanes: its extent and the steps of the two
/// factors along it.
#[derive(Clone, Copy)]
struct Axis {
    n: usize,
    x: i64,
    table: i64,
}

/// A few axes, outermost first.
struct Axes {
    of: [Axis; MAX_AXES],
    n: usize,
}

impl Axes {
    fn new(of: impl Iterator<Item = Axis>) -> Self {
        let none = Axis {
            n: 1,
            x: 0,
            table: 0,
        };
        let mut axes = Axes {
            of: [none; MAX_AXES],
            n: 0,
        };
        for a in of {
            axes.of[axes.n] = a;
            axes.n += 1;
        }
        axes
    }

    /// `f` at the two offsets of every position, the last axis fastest.
    #[inline(always)]
    fn each(&self, mut f: impl FnMut(i64, i64)) {
        let axes = &self.of[..self.n];
        if axes.iter().any(|a| a.n == 0) {
            return;
        }
        let mut at = [0usize; MAX_AXES];
        let (mut x, mut table) = (0i64, 0i64);
        loop {
            f(x, table);
            let mut d = axes.len();
            loop {
                if d == 0 {
                    return;
                }
                d -= 1;
                let a = &axes[d];
                at[d] += 1;
                x += a.x;
                table += a.table;
                if at[d] < a.n {
                    break;
                }
                at[d] = 0;
                x -= a.x * a.n as i64;
                table -= a.table * a.n as i64;
            }
        }
    }
}

/// The sum's walk, worked out once per call.
struct Walk<'a> {
    /// The first factor's first element and its step from lane to lane.
    x: *const f64,
    x_lane: i64,
    /// The table's first element at position 0 of its data axis, without the
    /// part of the offset a lane's position gives.
    table: *const f64,
    kept: Axes,
    /// The folded axes but the last one, and that one.
    folded: Axes,
    row: Axis,
    init: f64,
    /// The kept rows to sum; empty for all.
    rows: &'a [bool],
}

/// `out` (contiguous over the axes the sum keeps) receives, for every kept
/// position and lane, `init + Σ x * table[.., pos[lane], ..]` over the folded
/// axes in their visiting order.
///
/// # Safety
/// `x` and `src` must be live views of the plan's and the gather's source
/// boxes, `idx` a live view whose strides follow the gather's box, and `out`
/// must hold the kept box without aliasing any of them.
pub(super) unsafe fn table_sum(
    out: *mut f64,
    sum: &TableSumSpec,
    plan: &GatherPlan,
    gather: &IndexGatherSpec,
    x: &SrcView,
    src: &SrcView,
    idx: &Rv,
) {
    let last = gather.shape.len() - 1;
    let lanes = gather.shape[last];
    let (mut x_base, x_step) = gather_strides(plan, x.strides);
    for (segs, step) in plan.segs.iter().zip(&x_step) {
        x_base += step * segs[0].2 as i64;
    }
    let (base, step) = gather.source_steps::<MAX_AXES>(src.strides);
    let axis = |a: usize| Axis {
        n: gather.shape[a],
        x: x_step[a],
        table: step[a],
    };
    let (row, folded) = sum.axes.split_last().expect("a sum folds an axis");
    // SAFETY: the offsets of position 0 along every axis lie in the views.
    let w = unsafe {
        Walk {
            x: x.ptr.offset(x_base as isize),
            x_lane: x_step[last],
            table: src.ptr.offset(base as isize),
            kept: Axes::new(
                (0..last)
                    .filter(|a| !sum.axes.contains(&(*a as u8)))
                    .map(axis),
            ),
            folded: Axes::new(folded.iter().map(|&a| axis(a as usize))),
            row: axis(*row as usize),
            init: sum.init,
            rows: &sum.rows,
        }
    };
    let data = gather.data_axis();
    let (n, s_data) = (src.shape[data], src.strides[data]);
    let (at, at_step) = match idx {
        Rv::S(v) => (v as *const f64, 0),
        Rv::V { ptr, strides } => (*ptr, strides[last]),
    };
    let single = crate::precision::is_f32();
    let mut pos = [0i64; AHEAD];
    for first in (0..lanes).step_by(AHEAD) {
        let pos = &mut pos[..(lanes - first).min(AHEAD)];
        for (i, p) in pos.iter_mut().enumerate() {
            let lane = (first + i) as i64;
            // SAFETY: the view holds one position per lane.
            let v = unsafe { *at.offset((lane * at_step) as isize) };
            *p = data_subscript(v, n).map_or(GHOST, |d| d as i64 * s_data + lane * step[last]);
        }
        // SAFETY: the caller's contract; every position but a ghost is in the
        // table.
        unsafe {
            if single {
                run::<true>(&w, out.add(first), lanes, first, pos);
            } else {
                run::<false>(&w, out.add(first), lanes, first, pos);
            }
        }
    }
}

/// The sums of the lanes from `first` on, one per entry of `pos`; `out` is the
/// first one's, and the kept axes' rows are `lanes` apart.
unsafe fn run<const F32: bool>(w: &Walk, out: *mut f64, lanes: usize, first: usize, pos: &[i64]) {
    #[cfg(target_arch = "x86_64")]
    if super::simd_level() != super::SimdLevel::Generic {
        // SAFETY: the level says the processor has AVX2.
        return unsafe { run_avx2::<F32>(w, out, lanes, first, pos) };
    }
    unsafe { run_body::<F32>(w, out, lanes, first, pos) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn run_avx2<const F32: bool>(
    w: &Walk,
    out: *mut f64,
    lanes: usize,
    first: usize,
    pos: &[i64],
) {
    unsafe { run_body::<F32>(w, out, lanes, first, pos) }
}

#[inline(always)]
unsafe fn run_body<const F32: bool>(
    w: &Walk,
    out: *mut f64,
    lanes: usize,
    first: usize,
    pos: &[i64],
) {
    let (blocks, rest) = pos.as_chunks::<WIDTH>();
    let (mut out, mut row) = (out, 0);
    w.kept.each(|x, table| unsafe {
        let read = w.rows.get(row).is_none_or(|&r| r);
        row += 1;
        if !read {
            out = out.add(lanes);
            return;
        }
        let x = w.x.offset((x + w.x_lane * first as i64) as isize);
        let table = w.table.offset(table as isize);
        for (b, pos) in blocks.iter().enumerate() {
            let (x, out) = (
                x.offset((w.x_lane * (b * WIDTH) as i64) as isize),
                out.add(b * WIDTH),
            );
            if pos.contains(&GHOST) {
                for (k, p) in pos.iter().enumerate() {
                    let x = x.offset((w.x_lane * k as i64) as isize);
                    *out.add(k) = lanes_sum::<1, false, F32>(w, x, table, &[*p])[0];
                }
            } else {
                let sums = if w.x_lane == 1 {
                    lanes_sum::<WIDTH, true, F32>(w, x, table, pos)
                } else {
                    lanes_sum::<WIDTH, false, F32>(w, x, table, pos)
                };
                out.cast::<[f64; WIDTH]>().write_unaligned(sums);
            }
        }
        for (k, p) in (blocks.len() * WIDTH..).zip(rest) {
            let x = x.offset((w.x_lane * k as i64) as isize);
            *out.add(k) = lanes_sum::<1, false, F32>(w, x, table, &[*p])[0];
        }
        // After the last row, the chunk offset can take us past one-past-end.
        out = out.wrapping_add(lanes);
    });
}

/// A value of the working precision, binary32 under `F32`.
#[inline(always)]
fn round<const F32: bool>(v: f64) -> f64 {
    if F32 { f64::from(v as f32) } else { v }
}

/// The sums of `N` lanes at one kept position, all their terms. `NEXT` says
/// that the first factor's lanes are next to each other. A ghost reads zero;
/// with more than one lane there is none.
#[inline(always)]
unsafe fn lanes_sum<const N: usize, const NEXT: bool, const F32: bool>(
    w: &Walk,
    x: *const f64,
    table: *const f64,
    pos: &[i64; N],
) -> [f64; N] {
    let ghost = N == 1 && pos[0] == GHOST;
    let at: [*const f64; N] = std::array::from_fn(|k| {
        if ghost {
            table
        } else {
            unsafe { table.offset(pos[k] as isize) }
        }
    });
    let mut acc = [w.init; N];
    w.folded.each(|xo, to| {
        for r in 0..w.row.n as i64 {
            let (xo, to) = (xo + r * w.row.x, to + r * w.row.table);
            // SAFETY: the caller's contract.
            let (x, v): ([f64; N], [f64; N]) = unsafe {
                let x = x.offset(xo as isize);
                (
                    if NEXT {
                        x.cast::<[f64; N]>().read_unaligned()
                    } else {
                        std::array::from_fn(|k| *x.offset((w.x_lane * k as i64) as isize))
                    },
                    if ghost {
                        [0.0; N]
                    } else {
                        std::array::from_fn(|k| *at[k].offset(to as isize))
                    },
                )
            };
            acc = std::array::from_fn(|k| round::<F32>(acc[k] + round::<F32>(x[k] * v[k])));
        }
    });
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box `[rows, kept, lanes]`, the table `[rows, kept, 5]`: every form
    /// gives the bits of the sum written out, with lanes outside the table, a
    /// not-a-number position and infinite terms among them.
    #[test]
    fn every_form_has_the_bits_of_the_plain_sum() {
        for lanes in [2usize, 3, 4, 7, 8, AHEAD + 1, 130, 259] {
            let (rows, kept, deep) = (6usize, 3usize, 5usize);
            let noise = |k: usize| ((k * 7919 + 13) % 1009) as f64 / 97.0 - 5.0;
            let mut x: Vec<f64> = (0..rows * lanes).map(noise).collect();
            x[lanes + 1] = f64::INFINITY;
            let table: Vec<f64> = (0..rows * kept * deep).map(|k| noise(k + 31)).collect();
            let at: Vec<Option<usize>> = (0..lanes)
                .map(|l| (l % 11 != 6).then_some((l * 3) % deep))
                .collect();
            let pos: Vec<i64> = at.iter().map(|p| p.map_or(GHOST, |p| p as i64)).collect();
            let axis = |n: usize, x: usize, table: usize| Axis {
                n,
                x: x as i64,
                table: table as i64,
            };
            let w = Walk {
                x: x.as_ptr(),
                x_lane: 1,
                table: table.as_ptr(),
                kept: Axes::new([axis(kept, 0, deep)].into_iter()),
                folded: Axes::new([axis(2, 3 * lanes, 3 * kept * deep)].into_iter()),
                row: axis(3, lanes, kept * deep),
                init: 0.0,
                rows: &[],
            };
            let mut want = Vec::new();
            for e in 0..kept {
                for l in 0..lanes {
                    let term = |f: usize| at[l].map_or(0.0, |p| table[(f * kept + e) * deep + p]);
                    want.push(
                        (0..rows)
                            .fold(0.0f64, |s, f| s + x[f * lanes + l] * term(f))
                            .to_bits(),
                    );
                }
            }
            type Run = unsafe fn(&Walk, *mut f64, usize, usize, &[i64]);
            let mut forms: Vec<Run> = vec![run_body::<false>];
            #[cfg(target_arch = "x86_64")]
            if std::arch::is_x86_feature_detected!("avx2") {
                forms.push(run_avx2::<false>);
            }
            for run in forms {
                let mut got = vec![f64::NAN; kept * lanes];
                for (i, pos) in pos.chunks(AHEAD).enumerate() {
                    let first = i * AHEAD;
                    unsafe { run(&w, got.as_mut_ptr().add(first), lanes, first, pos) };
                }
                let got: Vec<u64> = got.iter().map(|v| v.to_bits()).collect();
                assert_eq!(got, want, "{lanes} lanes");
            }
        }
    }
}
