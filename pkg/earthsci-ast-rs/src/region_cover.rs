//! The regions an arrayed unknown's equations write, and whether they cover
//! its index space exactly once (esm-spec §4.9.4 "Where the balance is
//! checked", item 2, the Q-149 ruling).
//!
//! An arrayed unknown counts as one unknown and the equations that write it
//! as one equation. At flatten, where the extents are known, the regions
//! their left-hand sides write must also cover the index space with no gap
//! and no overlap. The check sorts the boxes on their first axis and compares
//! only boxes whose first-axis ranges meet, so it never enumerates elements.

use crate::Expr;
use crate::types::{ExpressionNode, RangeSpec};
use std::collections::HashSet;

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

/// Whether `lhs` holds an `index` or a `faq` anywhere.
pub(crate) fn writes_elements(lhs: &Expr) -> bool {
    let Expr::Operator(node) = lhs else {
        return false;
    };
    node.op == "index" || crate::faq::is_faq_op(&node.op) || node.any_child(&mut writes_elements)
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

    // Overlaps: sorted on the first axis, each box is compared only with the
    // earlier boxes whose first-axis range reaches it.
    boxes.sort_by_key(|(i, b)| (b[0][0], *i));
    let mut active: Vec<(usize, &[[i64; 2]])> = Vec::new();
    for &(i, b) in &boxes {
        active.retain(|(_, a)| a[0][1] >= b[0][0]);
        for &(j, a) in &active {
            if a.iter().zip(b).all(|(x, y)| x[0] <= y[1] && y[0] <= x[1]) {
                return Some(CoverDefect::Overlap {
                    element: a.iter().zip(b).map(|(x, y)| x[0].max(y[0])).collect(),
                    first: i.min(j),
                    second: i.max(j),
                });
            }
        }
        active.push((i, b));
    }

    // Disjoint boxes inside the space cover it exactly when their volumes
    // add up to its volume.
    let volume = |extents: &mut dyn Iterator<Item = i64>| -> u128 {
        extents.fold(1u128, |v, n| v.saturating_mul(n.max(0) as u128))
    };
    let written: u128 = boxes
        .iter()
        .map(|(_, b)| volume(&mut b.iter().map(|[lo, hi]| hi - lo + 1)))
        .fold(0, u128::saturating_add);
    if written == volume(&mut space.iter().map(|[first, last]| last - first + 1)) {
        return None;
    }
    Some(CoverDefect::Gap {
        element: first_gap(&boxes, &space),
    })
}

/// The lexicographically smallest element of the space no box covers. Each
/// of its coordinates is the space's first index or one past some box's
/// upper end on that axis
/// (the element one below it on that axis is covered, by a box that stops
/// there), so only those candidates are tried. Reached only on a refusal.
fn first_gap(boxes: &[(usize, &[[i64; 2]])], space: &[[i64; 2]]) -> Vec<i64> {
    let candidates: Vec<Vec<i64>> = space
        .iter()
        .enumerate()
        .map(|(d, &[first, last])| {
            let mut c: Vec<i64> = std::iter::once(first)
                .chain(boxes.iter().map(|(_, b)| b[d][1] + 1))
                .filter(|&k| first <= k && k <= last)
                .collect();
            c.sort_unstable();
            c.dedup();
            c
        })
        .collect();
    let covered = |p: &[i64]| {
        boxes
            .iter()
            .any(|(_, b)| b.iter().zip(p).all(|([lo, hi], k)| lo <= k && k <= hi))
    };
    let mut cursor = vec![0usize; space.len()];
    loop {
        let point: Vec<i64> = cursor
            .iter()
            .enumerate()
            .map(|(d, &c)| candidates[d][c])
            .collect();
        if !covered(&point) {
            return point;
        }
        // Advance the odometer, last axis fastest.
        let mut d = space.len();
        loop {
            if d == 0 {
                return space.iter().map(|[first, _]| *first).collect(); // unreachable
            }
            d -= 1;
            cursor[d] += 1;
            if cursor[d] < candidates[d].len() {
                break;
            }
            cursor[d] = 0;
        }
    }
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
