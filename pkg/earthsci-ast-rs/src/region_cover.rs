//! The regions an arrayed unknown's equations write, and whether they cover
//! its index space exactly once (esm-spec §4.9.4 "Where the balance is
//! checked", item 2, the Q-149 ruling).
//!
//! An arrayed unknown counts as one unknown and the equations that write it
//! as one equation. At flatten, where the extents are known, the regions
//! their left-hand sides write must also cover the index space with no gap
//! and no overlap. A bounding-box tree prunes overlap queries on all axes,
//! arithmetic on starts and steps decides whether two stepped axes share an
//! index, and counts of written elements locate a gap, so no check enumerates
//! elements.

use crate::Expr;
use crate::operator_refs::Instances;
use crate::types::{ExpressionNode, RangeSpec};
use std::borrow::Cow;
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

/// The indices `lo, lo + step, …, hi` along one axis: `hi` is one of them,
/// `step` is positive, and it is 1 when there is a single index. Empty when
/// `hi < lo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Axis {
    lo: i64,
    hi: i64,
    step: i64,
}

impl Axis {
    const fn dense(lo: i64, hi: i64) -> Self {
        Self { lo, hi, step: 1 }
    }

    /// The indices of `[start, step, stop]`; `None` for a zero step.
    fn stepped(start: i64, step: i64, stop: i64) -> Option<Self> {
        let span = i128::from(stop) - i128::from(start);
        if step == 0 {
            return None;
        }
        if span.signum() * i128::from(step.signum()) < 0 {
            return Some(Self::dense(start, start.checked_sub(1)?));
        }
        // Between `start` and `stop`, so it fits.
        let last = (i128::from(start) + span / i128::from(step) * i128::from(step)) as i64;
        Some(Self {
            lo: start.min(last),
            hi: start.max(last),
            step: if last == start {
                1
            } else {
                step.checked_abs()?
            },
        })
    }

    fn shifted(self, offset: i64) -> Option<Self> {
        Some(Self {
            lo: self.lo.checked_add(offset)?,
            hi: self.hi.checked_add(offset)?,
            ..self
        })
    }

    const fn is_empty(self) -> bool {
        self.hi < self.lo
    }

    /// How many indices the axis holds, up to `upto`.
    fn count(self, upto: i64) -> u128 {
        let last = i128::from(self.hi.min(upto));
        let span = last - i128::from(self.lo);
        if span < 0 {
            0
        } else {
            (span / i128::from(self.step) + 1) as u128
        }
    }

    /// The axes' extents meet; when neither has a step, so do the axes.
    const fn extent_meets(self, other: Self) -> bool {
        self.lo <= other.hi && other.lo <= self.hi
    }

    /// The smallest index two axes share. This one's indices are `lo + step·k`;
    /// those the other's step also reaches recur every least common multiple of
    /// the two steps.
    fn first_common(self, other: Self) -> Option<i64> {
        let first = self.lo.max(other.lo);
        let last = self.hi.min(other.hi);
        if first > last {
            return None;
        }
        if self.step == 1 && other.step == 1 {
            return Some(first);
        }
        let [lo, step, other_lo, other_step] =
            [self.lo, self.step, other.lo, other.step].map(i128::from);
        let (divisor, inverse) = gcd_and_inverse(step, other_step);
        if (other_lo - lo) % divisor != 0 {
            return None;
        }
        // Each product is below the product of the two steps, so below 2^126.
        let period = other_step / divisor;
        let k =
            ((other_lo - lo) / divisor).rem_euclid(period) * inverse.rem_euclid(period) % period;
        let first = i128::from(first);
        let index = first + (lo + k * step - first).rem_euclid(step * period);
        (index <= i128::from(last)).then_some(index as i64)
    }
}

/// `(g, x)` with `g` the greatest common divisor of `a` and `m`, both positive,
/// and `a·x ≡ g (mod m)`.
fn gcd_and_inverse(a: i128, m: i128) -> (i128, i128) {
    let (mut r, mut x) = ((a, m), (1, 0));
    while r.1 != 0 {
        let q = r.0 / r.1;
        r = (r.1, r.0 - q * r.1);
        x = (x.1, x.0 - q * x.1);
    }
    (r.0, x.0)
}

/// The region of an arrayed unknown one left-hand side writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Region {
    /// Every element: a whole-variable left-hand side (`u`, `D(u)`).
    Whole,
    /// The box of elements whose index is on each axis.
    Box(Vec<Axis>),
    /// A form §4.9.4 does not analyse (a ragged range, a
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
            Expr::Integer(k) => Some(Axis::dense(*k, *k)),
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
/// `[start, step, stop]`, or a declared `interval` index set without `of`.
fn faq_box(node: &ExpressionNode, interval_size: &dyn Fn(&str) -> Option<i64>) -> Region {
    fn analyse(
        node: &ExpressionNode,
        interval_size: &dyn Fn(&str) -> Option<i64>,
    ) -> Option<Vec<Axis>> {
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
            let axis = match *ranges.get(s)? {
                RangeSpec::Interval([start, stop]) => Axis::stepped(start, 1, stop)?,
                RangeSpec::Strided([start, step, stop]) => Axis::stepped(start, step, stop)?,
                RangeSpec::IndexSetRef { ref from, of: None } => {
                    Axis::dense(1, interval_size(from)?)
                }
                _ => return None,
            };
            boxed.push(axis.shifted(c)?);
        }
        (used.len() == outputs.len()).then_some(boxed)
    }
    analyse(node, interval_size).map_or(Region::Unanalysable, Region::Box)
}

/// `lhs` with its loops written on it, or `None` when it has none to write. The
/// subscripts of a bare-index definition `index(u, k…) ~ faq{k…}(…)` are bound by
/// its right-hand side, read through references (esm-spec §6.3.1), so its left-hand
/// side alone is `faq{k…}(index(u, k…))`. Any other form is already complete, unless a
/// subscript reads a loop symbol, a name with no dot, that nothing binds this way.
pub(crate) fn with_own_loops<'e>(
    lhs: &'e Expr,
    rhs: &Expr,
    operators: &Instances,
) -> Option<Cow<'e, Expr>> {
    let Expr::Operator(index) = lhs else {
        return Some(Cow::Borrowed(lhs));
    };
    let subscripts = index.args.get(1..).unwrap_or_default();
    if index.op != "index" || !subscripts.iter().any(reads_loop_symbol) {
        return Some(Cow::Borrowed(lhs));
    }
    let array = operators.expanded_root(rhs);
    let Expr::Operator(faq) = array.as_ref() else {
        return None;
    };
    let outputs = faq.output_idx.as_ref()?;
    if !crate::faq::is_faq_op(&faq.op)
        || !matches!(index.args[0], Expr::Variable(_))
        || outputs.len() != subscripts.len()
    {
        return None;
    }
    let declared = faq.ranges.as_ref()?;
    let ranges = (outputs.iter().zip(subscripts))
        .map(|(s, subscript)| {
            let named = matches!(subscript, Expr::Variable(name) if name == s);
            named.then(|| Some((s.clone(), declared.get(s)?.clone())))?
        })
        .collect::<Option<_>>()?;
    Some(Cow::Owned(Expr::operator(ExpressionNode {
        op: "faq".to_string(),
        output_idx: Some(outputs.clone()),
        ranges: Some(ranges),
        expr: Some(Box::new(lhs.clone())),
        ..Default::default()
    })))
}

/// Whether `subscript` reads a name with no dot. In a flattened equation a
/// declared name has one.
fn reads_loop_symbol(subscript: &Expr) -> bool {
    match subscript {
        Expr::Variable(name) => !name.contains('.'),
        Expr::Operator(node) => node.args.iter().any(reads_loop_symbol),
        _ => false,
    }
}

/// Whether the left-hand sides `a` and `b` write the same elements of one
/// variable in the same loops, so their right-hand sides add element by element
/// (esm-libraries-spec §4.7.1 step 3).
///
/// Both name the same variable, whose declared `shape` is given when it has
/// one. Equal left-hand sides do, and two whole-variable ones. A whole-variable
/// and a per-cell one do when the per-cell one runs over the whole variable, one
/// loop per axis in axis order. Two per-cell ones do when, pairing their output
/// indices in order, the ranges visit the same indices in the same order and the
/// subscripts are equal. A form this cannot decide does not.
pub(crate) fn same_cells(
    a: &Expr,
    b: &Expr,
    shape: Option<&[String]>,
    interval_size: &dyn Fn(&str) -> Option<i64>,
) -> bool {
    let shape = shape.filter(|s| !s.is_empty());
    match (writes_whole_variable(a), writes_whole_variable(b)) {
        _ if a == b => true,
        (true, true) => true,
        (true, false) => Cells::of(b).is_some_and(|c| c.is_whole_variable(shape, interval_size)),
        (false, true) => Cells::of(a).is_some_and(|c| c.is_whole_variable(shape, interval_size)),
        (false, false) => match (Cells::of(a), Cells::of(b)) {
            (Some(a), Some(b)) => a.same_as(&b, shape, interval_size),
            _ => false,
        },
    }
}

/// `x` or `D(x)`, not an element or a per-cell form.
pub(crate) fn writes_whole_variable(lhs: &Expr) -> bool {
    matches!(strip_derivative(lhs), Some(Expr::Variable(_)))
}

/// `lhs` without one enclosing `D`.
fn strip_derivative(lhs: &Expr) -> Option<&Expr> {
    match lhs {
        Expr::Operator(node) if node.op == "D" => node.args.first(),
        _ => Some(lhs),
    }
}

/// A per-cell left-hand side: the output indices of its `faq` with their ranges
/// (none for `index(u, …)`), and the subscripts of the variable.
struct Cells<'e> {
    loops: Vec<(&'e str, &'e RangeSpec)>,
    subscripts: &'e [Expr],
}

impl<'e> Cells<'e> {
    /// `lhs` read as a per-cell write; `None` when it is not one, or its `faq`
    /// does more than range over its output indices.
    fn of(lhs: &'e Expr) -> Option<Self> {
        let mut node = strip_derivative(lhs)?;
        let mut loops = Vec::new();
        if let Expr::Operator(faq) = node
            && crate::faq::is_faq_op(&faq.op)
        {
            if faq.filter.is_some() || faq.join.is_some() || faq.key.is_some() {
                return None;
            }
            let ranges = faq.ranges.as_ref()?;
            for s in faq.output_idx.as_ref()? {
                loops.push((s.as_str(), ranges.get(s)?));
            }
            let distinct: HashSet<&str> = loops.iter().map(|(s, _)| *s).collect();
            if distinct.len() != loops.len() || ranges.len() != loops.len() {
                return None;
            }
            node = strip_derivative(faq.expr.as_deref()?)?;
        }
        let Expr::Operator(index) = node else {
            return None;
        };
        match index.args.split_first() {
            Some((Expr::Variable(_), subscripts))
                if index.op == "index" && !subscripts.is_empty() =>
            {
                Some(Self { loops, subscripts })
            }
            _ => None,
        }
    }

    fn is_whole_variable(
        &self,
        shape: Option<&[String]>,
        interval_size: &dyn Fn(&str) -> Option<i64>,
    ) -> bool {
        self.subscripts.len() == self.loops.len()
            && shape.is_none_or(|s| s.len() == self.loops.len())
            && self.loops.iter().zip(self.subscripts).enumerate().all(
                |(axis, ((s, range), subscript))| {
                    shifted_index(subscript) == Some((s, 0))
                        && match (shape, range) {
                            (Some(shape), _) => {
                                let whole = RangeSpec::IndexSetRef {
                                    from: shape[axis].clone(),
                                    of: None,
                                };
                                same_range(&whole, range, Some(&shape[axis]), interval_size)
                            }
                            (None, RangeSpec::IndexSetRef { of: None, .. }) => true,
                            // No declared extent: a range that starts at 1 may
                            // be all of it.
                            (None, _) => visited(range, None, interval_size)
                                .is_some_and(|(x, down)| !down && (x.lo, x.step) == (1, 1)),
                        }
                },
            )
    }

    fn same_as(
        &self,
        other: &Self,
        shape: Option<&[String]>,
        interval_size: &dyn Fn(&str) -> Option<i64>,
    ) -> bool {
        if self.loops.len() != other.loops.len() || self.subscripts.len() != other.subscripts.len()
        {
            return false;
        }
        let paired: HashMap<String, Expr> = (other.loops.iter().zip(&self.loops))
            .map(|((theirs, _), (ours, _))| (theirs.to_string(), Expr::Variable(ours.to_string())))
            .collect();
        self.subscripts.iter().zip(other.subscripts).all(|(x, y)| {
            let y = crate::substitute::substitute(y, &paired);
            *x == y || shifted_index(x).is_some_and(|x| shifted_index(&y) == Some(x))
        }) && (self.loops.iter().zip(&other.loops)).all(|((s, ours), (_, theirs))| {
            let theirs = renamed_range(theirs, &paired);
            same_range(ours, &theirs, self.axis_set(s, shape), interval_size)
        })
    }

    /// The index set `shape` names on the axis `s` subscripts.
    fn axis_set<'s>(&self, s: &str, shape: Option<&'s [String]>) -> Option<&'s str> {
        let shape = shape.filter(|shape| shape.len() == self.subscripts.len())?;
        let axis = self
            .subscripts
            .iter()
            .position(|sub| shifted_index(sub).is_some_and(|(name, _)| name == s))?;
        Some(&shape[axis])
    }
}

/// `range` with the parents its `of` names renamed.
fn renamed_range(range: &RangeSpec, names: &HashMap<String, Expr>) -> RangeSpec {
    match range {
        RangeSpec::IndexSetRef { from, of: Some(of) } => RangeSpec::IndexSetRef {
            from: from.clone(),
            of: Some(
                of.iter()
                    .map(|s| match names.get(s) {
                        Some(Expr::Variable(name)) => name.clone(),
                        _ => s.clone(),
                    })
                    .collect(),
            ),
        },
        _ => range.clone(),
    }
}

/// Two ranges visit the same indices in the same order. Two that both name an
/// index set name the same one: a `faq` aligns by the names of its sets
/// (esm-spec §4.3.4), not by their sizes.
fn same_range(
    a: &RangeSpec,
    b: &RangeSpec,
    axis: Option<&str>,
    interval_size: &dyn Fn(&str) -> Option<i64>,
) -> bool {
    match (a, b) {
        (RangeSpec::IndexSetRef { .. }, RangeSpec::IndexSetRef { .. }) => a == b,
        _ => {
            let indices = visited(a, axis, interval_size);
            indices.is_some() && indices == visited(b, axis, interval_size)
        }
    }
}

/// The indices a range visits, and whether in falling order. A
/// `{"from": <set>}` range is read only when `set` is the axis's own, or the
/// axis has none.
fn visited(
    range: &RangeSpec,
    axis: Option<&str>,
    interval_size: &dyn Fn(&str) -> Option<i64>,
) -> Option<(Axis, bool)> {
    match range {
        RangeSpec::Interval([start, stop]) => Some((Axis::stepped(*start, 1, *stop)?, false)),
        RangeSpec::Strided([start, step, stop]) => {
            let indices = Axis::stepped(*start, *step, *stop)?;
            Some((indices, *step < 0 && indices.lo < indices.hi))
        }
        RangeSpec::IndexSetRef { from, of: None } if axis.is_none_or(|set| set == from) => {
            Some((Axis::dense(1, interval_size(from)?), false))
        }
        _ => None,
    }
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
    let mut boxes: Vec<(usize, &[Axis])> = Vec::new();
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
    boxes.retain(|(_, b)| !b.iter().any(|axis| axis.is_empty()));
    let space: Vec<Axis> = match declared {
        Some(sizes) => sizes.iter().map(|&n| Axis::dense(1, n)).collect(),
        None => (0..rank.unwrap_or(0))
            .map(|d| {
                let lo = boxes.iter().map(|(_, b)| b[d].lo).min().unwrap_or(1);
                let hi = boxes.iter().map(|(_, b)| b[d].hi).max().unwrap_or(1);
                Axis::dense(lo, hi)
            })
            .collect(),
    };

    // An element past a declared extent is outside the space; an undeclared
    // space holds every element written by construction.
    for &(i, b) in &boxes {
        let outside = |(x, axis): (&Axis, &Axis)| x.lo < axis.lo || x.hi > axis.hi;
        if b.iter().zip(&space).any(outside) {
            let element = b
                .iter()
                .zip(&space)
                .map(|(x, axis)| if x.lo < axis.lo { x.lo } else { x.hi })
                .collect();
            return Some(CoverDefect::Outside {
                element,
                equation: i,
            });
        }
    }

    // A whole-variable equation covers everything, so anything else overlaps it.
    if let Some(&whole) = wholes.first() {
        let lower_corner = || -> Vec<i64> { space.iter().map(|axis| axis.lo).collect() };
        return match (wholes.get(1), boxes.first()) {
            (Some(&second), _) => Some(CoverDefect::Overlap {
                element: lower_corner(),
                first: whole,
                second,
            }),
            (None, Some(&(i, b))) => Some(CoverDefect::Overlap {
                element: b.iter().map(|axis| axis.lo).collect(),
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
    boxes.sort_by_key(|(i, b)| (b[0].lo, *i));
    if boxes
        .windows(2)
        .any(|pair| pair[0].1[0].hi >= pair[1].1[0].lo)
    {
        let mut order: Vec<_> = (0..boxes.len()).collect();
        let index = BoxIndex::build(&boxes, &mut order, 0);
        for (rank, &(i, b)) in boxes.iter().enumerate() {
            let other = index.first_before(b, rank);
            if other < rank {
                let (j, a) = boxes[other];
                return Some(CoverDefect::Overlap {
                    element: common_element(a, b).expect("the index found them to meet"),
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
        element: first_gap(boxes.iter().map(|(_, b)| *b).collect(), &space),
    })
}

/// The lowest element two boxes share.
fn common_element(a: &[Axis], b: &[Axis]) -> Option<Vec<i64>> {
    a.iter().zip(b).map(|(x, y)| x.first_common(*y)).collect()
}

fn is_dense(b: &[Axis]) -> bool {
    b.iter().all(|axis| axis.step == 1)
}

/// Certify an exact strip partition by chaining intervals along its only
/// varying axis. Invalid partitions go through the usual diagnostic sweep.
fn strips_cover(boxes: &[(usize, &[Axis])], space: &[Axis]) -> bool {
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
        if !is_dense(b)
            || b.iter()
                .zip(space)
                .enumerate()
                .any(|(d, (a, s))| d != axis && a != s)
        {
            return false;
        }
        let Axis { lo, hi, .. } = b[axis];
        if ends.insert(lo, hi).is_some() {
            return false;
        }
    }
    let Axis {
        lo: mut next,
        hi: last,
        ..
    } = space[axis];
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

fn volume(b: &[Axis]) -> u128 {
    b.iter()
        .fold(1, |v, axis| v.saturating_mul(axis.count(axis.hi)))
}

/// A balanced k-d tree of the 2d endpoint coordinates of d-dimensional boxes.
/// An overlap query is an orthogonal range query: each lower endpoint must be
/// at most the query's upper endpoint, and each upper endpoint at least the
/// query's lower endpoint. Only nodes cut by a query boundary need descent,
/// giving O(n^(1 - 1/(2d))) visits per query for fixed d. Each fully contained
/// node returns its earliest sweep rank directly. Two stepped boxes can
/// interleave, so a node holding one (`dense` is false) is searched to its leaves.
struct BoxIndex {
    bounds: Vec<Axis>,
    inner: Vec<Axis>,
    earliest: usize,
    dense: bool,
    children: Option<Box<[Self; 2]>>,
}

impl BoxIndex {
    fn build(boxes: &[(usize, &[Axis])], order: &mut [usize], depth: usize) -> Self {
        if let [rank] = *order {
            return Self {
                bounds: boxes[rank].1.to_vec(),
                inner: boxes[rank].1.to_vec(),
                earliest: rank,
                dense: is_dense(boxes[rank].1),
                children: None,
            };
        }
        let rank = boxes[order[0]].1.len();
        let axis = depth % rank;
        let upper = (depth / rank) % 2 == 1;
        let mid = order.len() / 2;
        order.select_nth_unstable_by_key(mid, |&i| {
            let axis = boxes[i].1[axis];
            if upper { axis.hi } else { axis.lo }
        });
        let (left, right) = order.split_at_mut(mid);
        let left = Self::build(boxes, left, depth + 1);
        let right = Self::build(boxes, right, depth + 1);
        let bounds = left
            .bounds
            .iter()
            .zip(&right.bounds)
            .map(|(a, b)| Axis::dense(a.lo.min(b.lo), a.hi.max(b.hi)))
            .collect();
        let inner = left
            .inner
            .iter()
            .zip(&right.inner)
            .map(|(a, b)| Axis::dense(a.lo.max(b.lo), a.hi.min(b.hi)))
            .collect();
        Self {
            bounds,
            inner,
            earliest: left.earliest.min(right.earliest),
            dense: left.dense && right.dense,
            children: Some(Box::new([left, right])),
        }
    }

    fn first_before(&self, b: &[Axis], before: usize) -> usize {
        #[cfg(test)]
        tests::VISITS.with(|visits| visits.set(visits.get() + 1));
        let meets = |bounds: &[Axis]| bounds.iter().zip(b).all(|(x, y)| x.extent_meets(*y));
        if self.earliest >= before || !meets(&self.bounds) {
            return before;
        }
        if self.dense && is_dense(b) && meets(&self.inner) {
            return self.earliest;
        }
        let Some([left, right]) = self.children.as_deref() else {
            return match common_element(&self.bounds, b) {
                Some(_) => self.earliest,
                None => before,
            };
        };
        right.first_before(b, left.first_before(b, before))
    }
}

/// The first element of `space` that none of the disjoint `boxes` inside it
/// writes, given that they fall short of its volume. The shortfall of the slabs
/// up to an index only grows with the index, so bisection finds the first slab
/// with a gap on each axis in turn, however long the axis is.
fn first_gap(mut boxes: Vec<&[Axis]>, space: &[Axis]) -> Vec<i64> {
    let mut element = Vec::with_capacity(space.len());
    for (d, &axis) in space.iter().enumerate() {
        let target = volume(&space[d + 1..]);
        let (mut lo, mut hi) = (axis.lo, axis.hi);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let written: u128 = boxes
                .iter()
                .map(|b| b[d].count(mid).saturating_mul(volume(&b[d + 1..])))
                .fold(0, u128::saturating_add);
            if written < axis.count(mid).saturating_mul(target) {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        element.push(lo);
        boxes.retain(|b| b[d].first_common(Axis::dense(lo, lo)).is_some());
    }
    element
}

/// `u[9]`, `u[2, 3]`, or `u` for an element of unknown rank.
pub(crate) fn element_label(name: &str, element: &[i64]) -> String {
    if element.is_empty() {
        return name.to_string();
    }
    let subscripts: Vec<String> = element.iter().map(i64::to_string).collect();
    format!("{name}[{}]", subscripts.join(", "))
}

/// A region as written in a message: `[2..9]`, `[1..3, 4..4]`,
/// `[1..9 step 2]`, or `whole`.
pub(crate) fn region_label(region: &Region) -> String {
    match region {
        Region::Whole => "whole".to_string(),
        Region::Box(b) => {
            let axes: Vec<String> = b
                .iter()
                .map(|Axis { lo, hi, step }| match step {
                    1 => format!("{lo}..{hi}"),
                    _ => format!("{lo}..{hi} step {step}"),
                })
                .collect();
            format!("[{}]", axes.join(", "))
        }
        Region::Unanalysable => "unanalysable".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(axes: &[[i64; 2]]) -> Region {
        Region::Box(axes.iter().map(|&[lo, hi]| Axis::dense(lo, hi)).collect())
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

    fn stepped(start: i64, step: i64, stop: i64) -> Region {
        Region::Box(vec![Axis::stepped(start, step, stop).unwrap()])
    }

    #[test]
    fn stepped_regions_agree_with_enumerating_the_elements() {
        let mut ranges = Vec::new();
        for start in [1, 2, 3, 6] {
            for step in [1, 2, 3, -2] {
                for stop in [1, 5, 6] {
                    let indices: Vec<i64> = (0..6)
                        .map(|k| start + k * step)
                        .filter(|i| (start.min(stop)..=start.max(stop)).contains(i))
                        .filter(|_| (stop - start) * step >= 0)
                        .collect();
                    ranges.push((stepped(start, step, stop), indices));
                }
            }
        }
        for (a, in_a) in &ranges {
            for (b, in_b) in &ranges {
                let times = |i: i64| in_a.iter().chain(in_b).filter(|&&j| i == j).count();
                match check_cover(&[a.clone(), b.clone()], Some(&[6])) {
                    None => assert!((1..=6).all(|i| times(i) == 1), "{a:?} {b:?}"),
                    Some(CoverDefect::Gap { element }) => {
                        assert_eq!((1..=6).find(|&i| times(i) == 0), Some(element[0]));
                    }
                    Some(CoverDefect::Overlap { element, .. }) => {
                        assert_eq!((1..=6).find(|&i| times(i) == 2), Some(element[0]));
                    }
                    Some(CoverDefect::Outside { .. }) => panic!("{a:?} {b:?} are inside"),
                }
            }
        }
    }

    #[test]
    fn long_stepped_ranges_are_decided_by_arithmetic() {
        let size = 3_000_000_000_000;
        let mut r: Vec<_> = (1..=3).map(|k| stepped(k, 3, size - 3 + k)).collect();
        assert_eq!(check_cover(&r, Some(&[size])), None);
        r.push(stepped(size - 1, 1, size - 1));
        assert_eq!(
            check_cover(&r, Some(&[size])),
            Some(CoverDefect::Overlap {
                element: vec![size - 1],
                first: 1,
                second: 3
            })
        );
        r.truncate(2);
        r.push(stepped(3, 3, size - 3));
        assert_eq!(
            check_cover(&r, Some(&[size])),
            Some(CoverDefect::Gap {
                element: vec![size]
            })
        );
        // The first shared index is past the end of both ranges.
        let (a, b) = (
            stepped(1, 1 << 40, i64::MAX),
            stepped(2, (1 << 40) + 1, i64::MAX),
        );
        assert_eq!(
            check_cover(&[a, b], None),
            Some(CoverDefect::Gap { element: vec![3] })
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
