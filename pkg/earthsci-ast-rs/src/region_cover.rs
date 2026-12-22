//! The regions an arrayed unknown's equations write, and whether they cover
//! its index space exactly once (esm-spec §4.9.4 "Where the balance is
//! checked", item 2, the Q-149 ruling).
//!
//! An arrayed unknown counts as one unknown and the equations that write it
//! as one equation. At flatten, where the extents are known, the regions
//! their left-hand sides write must also cover the index space with no gap
//! and no overlap. A bounding-box tree prunes overlap queries on all axes,
//! and the volume check never enumerates elements.

use crate::Expr;
use crate::types::{ExpressionNode, RangeSpec};
use std::collections::{HashMap, HashSet};

/// The variable a left-hand side writes, and whether it writes it element by
/// element (through an `index` or a `faq`): `u`, `D(u)`, `index(u, …)` or its
/// `D`, or a `faq` whose `expr` is one of those. `None` for any other
/// left-hand side (an implicit expression such as `x * y ~ k`).
pub(crate) fn lhs_target(lhs: &Expr) -> Option<(&str, bool)> {
    match lhs {
        Expr::Variable(name) => Some((name, false)),
        Expr::Operator(node) => match node.op.as_str() {
            "D" => lhs_target(node.args.first()?),
            "index" => lhs_target(node.args.first()?).map(|(name, _)| (name, true)),
            op if crate::faq::is_faq_op(op) => {
                lhs_target(node.expr.as_deref()?).map(|(name, _)| (name, true))
            }
            _ => None,
        },
        Expr::Integer(_) | Expr::Number(_) => None,
    }
}

/// The region of an arrayed unknown one left-hand side writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Region {
    /// Every element: a whole-variable left-hand side (`u`, `D(u)`).
    Whole,
    /// The box `[lo, hi]` on each axis, inclusive.
    Box(Vec<[i64; 2]>),
    /// A form §4.9.4 does not analyse (a strided or ragged range, a
    /// subscript that is neither an integer literal nor `s`, `s + c`, `s - c`).
    Unanalysable,
}

/// The region `lhs` writes, given `interval_size`, the size of a declared
/// `interval` index set by name (`None` for any other kind, or no size).
pub(crate) fn lhs_region(lhs: &Expr, interval_size: &dyn Fn(&str) -> Option<i64>) -> Region {
    let Expr::Operator(node) = lhs else {
        return match lhs {
            Expr::Variable(_) => Region::Whole,
            _ => Region::Unanalysable,
        };
    };
    match node.op.as_str() {
        "D" => node
            .args
            .first()
            .map_or(Region::Unanalysable, |a| lhs_region(a, interval_size)),
        "index" => element_box(node),
        op if crate::faq::is_faq_op(op) => faq_box(node, interval_size),
        _ => Region::Unanalysable,
    }
}

/// `index(u, k₁, …, kₙ)` with every subscript an integer literal: one element.
fn element_box(node: &ExpressionNode) -> Region {
    let Some((Expr::Variable(_), subscripts)) = node.args.split_first() else {
        return Region::Unanalysable;
    };
    subscripts
        .iter()
        .map(|s| match s {
            Expr::Integer(k) => Some([*k, *k]),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .map_or(Region::Unanalysable, Region::Box)
}

/// A subscript `s`, `s + c`, `c + s` or `s - c` over a `faq` output index:
/// the index and the offset.
fn shifted_index(subscript: &Expr) -> Option<(&str, i64)> {
    match subscript {
        Expr::Variable(s) => Some((s, 0)),
        Expr::Operator(op) if op.args.len() == 2 => match (op.op.as_str(), &op.args[..]) {
            (
                "+",
                [Expr::Variable(s), Expr::Integer(c)] | [Expr::Integer(c), Expr::Variable(s)],
            ) => Some((s, *c)),
            ("-", [Expr::Variable(s), Expr::Integer(c)]) => Some((s, c.checked_neg()?)),
            _ => None,
        },
        _ => None,
    }
}

/// The box a `faq` left-hand side writes: its `expr` is `index(u, …)` (or
/// its `D`), each subscript an output index shifted by an integer literal,
/// every output index used exactly once and ranging over `[start, stop]`,
/// `[start, 1, stop]`, or a declared `interval` index set without `of`.
fn faq_box(node: &ExpressionNode, interval_size: &dyn Fn(&str) -> Option<i64>) -> Region {
    fn analyse(
        node: &ExpressionNode,
        interval_size: &dyn Fn(&str) -> Option<i64>,
    ) -> Option<Vec<[i64; 2]>> {
        if !node.args.is_empty() {
            return None;
        }
        let mut target = node.expr.as_deref()?;
        while let Expr::Operator(op) = target
            && op.op == "D"
        {
            target = op.args.first()?;
        }
        let Expr::Operator(index) = target else {
            return None;
        };
        if index.op != "index" {
            return None;
        }
        let (Expr::Variable(_), subscripts) = index.args.split_first()? else {
            return None;
        };
        let outputs = node.output_idx.as_ref()?;
        let ranges = node.ranges.as_ref()?;
        let mut used: HashSet<&str> = HashSet::new();
        let mut boxed = Vec::with_capacity(subscripts.len());
        for subscript in subscripts {
            let (s, c) = shifted_index(subscript)?;
            if !outputs.iter().any(|o| o == s) || !used.insert(s) {
                return None;
            }
            let [start, stop] = match ranges.get(s)? {
                RangeSpec::Interval([a, b]) | RangeSpec::Strided([a, 1, b]) => [*a, *b],
                RangeSpec::IndexSetRef { from, of: None } => [1, interval_size(from)?],
                _ => return None,
            };
            boxed.push([start.checked_add(c)?, stop.checked_add(c)?]);
        }
        (used.len() == outputs.len()).then_some(boxed)
    }
    analyse(node, interval_size).map_or(Region::Unanalysable, Region::Box)
}

/// Why the regions writing one arrayed unknown do not cover its index space
/// exactly once. Each names one element (1-based subscripts, one per axis;
/// empty when the unknown's rank is unknown) and the equations involved, by
/// their position in the slice handed to [`check_cover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoverDefect {
    /// No equation writes `element`.
    Gap { element: Vec<i64> },
    /// The equations `first` and `second` both write `element`.
    Overlap {
        element: Vec<i64>,
        first: usize,
        second: usize,
    },
    /// The equation `equation` writes `element`, outside the index space.
    Outside { element: Vec<i64>, equation: usize },
}

/// Check that `regions` cover the index space exactly once. `declared` is
/// the extent of each axis of the unknown's declared shape when every index
/// set in it has a known size, each axis being `[1, size]`; otherwise the
/// space is the smallest box holding every element written, from the
/// smallest index written to the largest on each axis. `None` (nothing to report) when a
/// region is unanalysable or the regions disagree on the rank, since the
/// cover of such an unknown is not checked.
pub(crate) fn check_cover(regions: &[Region], declared: Option<&[i64]>) -> Option<CoverDefect> {
    let mut wholes: Vec<usize> = Vec::new();
    let mut boxes: Vec<(usize, &[[i64; 2]])> = Vec::new();
    for (i, region) in regions.iter().enumerate() {
        match region {
            Region::Unanalysable => return None,
            Region::Whole => wholes.push(i),
            Region::Box(b) => boxes.push((i, b)),
        }
    }
    let rank = declared
        .map(<[i64]>::len)
        .or_else(|| boxes.first().map(|(_, b)| b.len()));
    if boxes.iter().any(|(_, b)| Some(b.len()) != rank) {
        return None;
    }
    // A box empty on some axis writes nothing.
    boxes.retain(|(_, b)| b.iter().all(|[lo, hi]| lo <= hi));
    let space: Vec<[i64; 2]> = match declared {
        Some(sizes) => sizes.iter().map(|&n| [1, n]).collect(),
        None => (0..rank.unwrap_or(0))
            .map(|d| {
                let lo = boxes.iter().map(|(_, b)| b[d][0]).min().unwrap_or(1);
                let hi = boxes.iter().map(|(_, b)| b[d][1]).max().unwrap_or(1);
                [lo, hi]
            })
            .collect(),
    };

    // An element past a declared extent is outside the space; an undeclared
    // space holds every element written by construction.
    for &(i, b) in &boxes {
        let outside = |[lo, hi]: &[i64; 2], [first, last]: &[i64; 2]| lo < first || hi > last;
        if b.iter().zip(&space).any(|(x, y)| outside(x, y)) {
            let element = b
                .iter()
                .zip(&space)
                .map(|([lo, hi], [first, _])| if lo < first { *lo } else { *hi })
                .collect();
            return Some(CoverDefect::Outside {
                element,
                equation: i,
            });
        }
    }

    // A whole-variable equation covers everything, so anything else overlaps it.
    if let Some(&whole) = wholes.first() {
        let lower_corner = || -> Vec<i64> { space.iter().map(|[first, _]| *first).collect() };
        return match (wholes.get(1), boxes.first()) {
            (Some(&second), _) => Some(CoverDefect::Overlap {
                element: lower_corner(),
                first: whole,
                second,
            }),
            (None, Some(&(i, b))) => Some(CoverDefect::Overlap {
                element: b.iter().map(|[lo, _]| *lo).collect(),
                first: whole.min(i),
                second: whole.max(i),
            }),
            (None, None) => None,
        };
    }
    if space.is_empty() {
        return None; // no region at all: the count reports the missing equation
    }
    if strips_cover(&boxes, &space) {
        return None;
    }

    // Preserve the first-axis sweep order for overlap diagnostics.
    boxes.sort_by_key(|(i, b)| (b[0][0], *i));
    if boxes
        .windows(2)
        .any(|pair| pair[0].1[0][1] >= pair[1].1[0][0])
    {
        let mut order: Vec<_> = (0..boxes.len()).collect();
        let index = BoxIndex::build(&boxes, &mut order, 0);
        for (rank, &(i, b)) in boxes.iter().enumerate() {
            let other = index.first_before(b, rank);
            if other < rank {
                let (j, a) = boxes[other];
                return Some(CoverDefect::Overlap {
                    element: a.iter().zip(b).map(|(x, y)| x[0].max(y[0])).collect(),
                    first: i.min(j),
                    second: i.max(j),
                });
            }
        }
    }

    // Disjoint boxes inside the space cover it exactly when their volumes
    // add up to its volume.
    let written = boxes
        .iter()
        .map(|(_, b)| volume(b))
        .fold(0, u128::saturating_add);
    if written == volume(&space) {
        return None;
    }
    Some(CoverDefect::Gap {
        element: first_gap(
            &boxes.iter().map(|(_, b)| *b).collect::<Vec<_>>(),
            &space,
            0,
        ),
    })
}

/// Certify an exact strip partition by chaining intervals along its only
/// varying axis. Invalid partitions go through the usual diagnostic sweep.
fn strips_cover(boxes: &[(usize, &[[i64; 2]])], space: &[[i64; 2]]) -> bool {
    let [(_, first), _, ..] = boxes else {
        return false;
    };
    let Some(axis) = first.iter().zip(space).position(|(a, b)| a != b) else {
        return false;
    };
    let mut ends = HashMap::new();
    for &(_, b) in boxes {
        #[cfg(test)]
        tests::VISITS.with(|visits| visits.set(visits.get() + 1));
        if b.iter()
            .zip(space)
            .enumerate()
            .any(|(d, (a, s))| d != axis && a != s)
        {
            return false;
        }
        let [lo, hi] = b[axis];
        if ends.insert(lo, hi).is_some() {
            return false;
        }
    }
    let [mut next, last] = space[axis];
    for remaining in (0..boxes.len()).rev() {
        #[cfg(test)]
        tests::VISITS.with(|visits| visits.set(visits.get() + 1));
        let Some(&end) = ends.get(&next) else {
            return false;
        };
        if end == last {
            return remaining == 0;
        }
        next = end + 1;
    }
    false
}

fn volume(b: &[[i64; 2]]) -> u128 {
    b.iter().fold(1, |v, &[lo, hi]| {
        v.saturating_mul((i128::from(hi) - i128::from(lo) + 1).max(0) as u128)
    })
}

/// A balanced k-d tree of the 2d endpoint coordinates of d-dimensional boxes.
/// An overlap query is an orthogonal range query: each lower endpoint must be
/// at most the query's upper endpoint, and each upper endpoint at least the
/// query's lower endpoint. Only nodes cut by a query boundary need descent,
/// giving O(n^(1 - 1/(2d))) visits per query for fixed d. Each fully contained
/// node returns its earliest sweep rank directly.
struct BoxIndex {
    bounds: Vec<[i64; 2]>,
    inner: Vec<[i64; 2]>,
    earliest: usize,
    children: Option<Box<[Self; 2]>>,
}

impl BoxIndex {
    fn build(boxes: &[(usize, &[[i64; 2]])], order: &mut [usize], depth: usize) -> Self {
        if let [rank] = *order {
            return Self {
                bounds: boxes[rank].1.to_vec(),
                inner: boxes[rank].1.to_vec(),
                earliest: rank,
                children: None,
            };
        }
        let rank = boxes[order[0]].1.len();
        let axis = depth % rank;
        let end = (depth / rank) % 2;
        let mid = order.len() / 2;
        order.select_nth_unstable_by_key(mid, |&i| boxes[i].1[axis][end]);
        let (left, right) = order.split_at_mut(mid);
        let left = Self::build(boxes, left, depth + 1);
        let right = Self::build(boxes, right, depth + 1);
        let bounds = left
            .bounds
            .iter()
            .zip(&right.bounds)
            .map(|(a, b)| [a[0].min(b[0]), a[1].max(b[1])])
            .collect();
        let inner = left
            .inner
            .iter()
            .zip(&right.inner)
            .map(|(a, b)| [a[0].max(b[0]), a[1].min(b[1])])
            .collect();
        Self {
            bounds,
            inner,
            earliest: left.earliest.min(right.earliest),
            children: Some(Box::new([left, right])),
        }
    }

    fn first_before(&self, b: &[[i64; 2]], before: usize) -> usize {
        #[cfg(test)]
        tests::VISITS.with(|visits| visits.set(visits.get() + 1));
        if self.earliest >= before
            || !self
                .bounds
                .iter()
                .zip(b)
                .all(|(x, y)| x[0] <= y[1] && y[0] <= x[1])
        {
            return before;
        }
        if self
            .inner
            .iter()
            .zip(b)
            .all(|(x, y)| x[0] <= y[1] && y[0] <= x[1])
        {
            return self.earliest;
        }
        let [left, right] = self.children.as_deref().expect("leaf already matched");
        right.first_before(b, left.first_before(b, before))
    }
}

/// Track projected volumes at slab boundaries, then recurse only into the
/// first deficient slab. Axes are visited in order for a lexicographic witness.
fn first_gap(boxes: &[&[[i64; 2]]], space: &[[i64; 2]], axis: usize) -> Vec<i64> {
    let [lo, hi] = space[axis];
    let mut events = vec![(lo, true, 0)];
    for b in boxes {
        let [start, end] = b[axis];
        let projected = volume(&b[axis + 1..]);
        events.push((start, true, projected));
        if end < hi {
            events.push((end + 1, false, projected));
        }
    }
    events.sort_unstable_by_key(|event| event.0);
    let target = volume(&space[axis + 1..]);
    let mut covered = 0;
    for group in events.chunk_by(|a, b| a.0 == b.0) {
        let at = group[0].0;
        for &(_, entering, projected) in group {
            if entering {
                covered += projected;
            } else {
                covered -= projected;
            }
        }
        if covered < target {
            let mut point = vec![at];
            if axis + 1 < space.len() {
                let slab: Vec<_> = boxes
                    .iter()
                    .copied()
                    .filter(|b| b[axis][0] <= at && at <= b[axis][1])
                    .collect();
                point.extend(first_gap(&slab, space, axis + 1));
            }
            return point;
        }
    }
    unreachable!("a gap search starts with a deficient volume");
}

/// `u[9]`, `u[2, 3]`, or `u` for an element of unknown rank.
pub(crate) fn element_label(name: &str, element: &[i64]) -> String {
    if element.is_empty() {
        return name.to_string();
    }
    let subscripts: Vec<String> = element.iter().map(i64::to_string).collect();
    format!("{name}[{}]", subscripts.join(", "))
}

/// A region as written in a message: `[2..9]`, `[1..3, 4..4]`, or `whole`.
pub(crate) fn region_label(region: &Region) -> String {
    match region {
        Region::Whole => "whole".to_string(),
        Region::Box(b) => {
            let axes: Vec<String> = b.iter().map(|[lo, hi]| format!("{lo}..{hi}")).collect();
            format!("[{}]", axes.join(", "))
        }
        Region::Unanalysable => "unanalysable".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(axes: &[[i64; 2]]) -> Region {
        Region::Box(axes.to_vec())
    }

    #[test]
    fn an_interior_and_two_ends_cover_exactly() {
        let r = [b(&[[2, 9]]), b(&[[1, 1]]), b(&[[10, 10]])];
        assert_eq!(check_cover(&r, Some(&[10])), None);
        assert_eq!(check_cover(&r, None), None);
    }

    #[test]
    fn a_gap_names_the_first_uncovered_element() {
        let r = [b(&[[2, 8]]), b(&[[1, 1]]), b(&[[10, 10]])];
        assert_eq!(
            check_cover(&r, Some(&[10])),
            Some(CoverDefect::Gap { element: vec![9] })
        );
        // 2-D: the corner [3, 3] of a 3x3 space is left out.
        let r = [b(&[[1, 2], [1, 3]]), b(&[[3, 3], [1, 2]])];
        assert_eq!(
            check_cover(&r, Some(&[3, 3])),
            Some(CoverDefect::Gap {
                element: vec![3, 3]
            })
        );
    }

    #[test]
    fn large_partitions_cover_strips_and_find_a_late_gap() {
        let size = 16_000;
        for width in [256, 1024, 4096, 16_384] {
            let strips: Vec<_> = (1..=width).rev().map(|j| b(&[[1, 2], [j, j]])).collect();
            VISITS.with(|visits| visits.set(0));
            assert_eq!(check_cover(&strips, Some(&[2, width])), None);
            let visits = VISITS.with(std::cell::Cell::get);
            assert!(
                visits <= 2 * strips.len(),
                "{visits} visits at width {width}"
            );
        }
        let cells: Vec<_> = (1..size).map(|i| b(&[[i, i]])).collect();
        assert_eq!(
            check_cover(&cells, Some(&[size])),
            Some(CoverDefect::Gap {
                element: vec![size]
            })
        );
    }

    thread_local! {
        pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn staggered_exact_cover_prunes_overlap_queries() {
        let m = 100;
        let width = 3 * m + 1;
        let mut regions = Vec::new();
        for row in 1..=m {
            for (y, cut) in [(row, 2 * row), (2 * m + row, 2 * row + 1)] {
                regions.push(b(&[[1, cut - 1], [y, y]]));
                regions.push(b(&[[cut, width], [y, y]]));
            }
            let y = m + row;
            regions.push(b(&[[1, 2 * m + 1], [y, y]]));
            for x in (2 * m + 2)..=width {
                regions.push(b(&[[x, x], [y, y]]));
            }
        }
        VISITS.with(|visits| visits.set(0));
        assert_eq!(check_cover(&regions, Some(&[width, 3 * m])), None);
        let visits = VISITS.with(std::cell::Cell::get);
        assert!(visits < 80 * regions.len(), "{visits} node visits");
    }

    #[test]
    fn an_overlap_names_an_element_written_twice() {
        let r = [b(&[[2, 9]]), b(&[[1, 1]]), b(&[[9, 9]]), b(&[[10, 10]])];
        assert_eq!(
            check_cover(&r, Some(&[10])),
            Some(CoverDefect::Overlap {
                element: vec![9],
                first: 0,
                second: 2
            })
        );
        let r = [Region::Whole, b(&[[4, 4]])];
        assert_eq!(
            check_cover(&r, Some(&[10])),
            Some(CoverDefect::Overlap {
                element: vec![4],
                first: 0,
                second: 1
            })
        );
    }

    #[test]
    fn an_element_past_a_declared_extent_is_outside() {
        let r = [b(&[[1, 10]]), b(&[[11, 11]])];
        assert_eq!(
            check_cover(&r, Some(&[10])),
            Some(CoverDefect::Outside {
                element: vec![11],
                equation: 1
            })
        );
    }

    #[test]
    fn an_undeclared_space_starts_at_the_smallest_index_written() {
        let r = [b(&[[3, 4]]), b(&[[5, 6]])];
        assert_eq!(check_cover(&r, None), None);
        let r = [b(&[[3, 4]]), b(&[[6, 6]])];
        assert_eq!(
            check_cover(&r, None),
            Some(CoverDefect::Gap { element: vec![5] })
        );
    }

    #[test]
    fn an_unanalysable_region_is_not_checked() {
        let r = [b(&[[2, 8]]), Region::Unanalysable];
        assert_eq!(check_cover(&r, Some(&[10])), None);
    }

    #[test]
    fn a_single_whole_equation_covers() {
        assert_eq!(check_cover(&[Region::Whole], Some(&[4])), None);
        assert_eq!(check_cover(&[Region::Whole], None), None);
    }
}
