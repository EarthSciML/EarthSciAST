//! Equations with an indexed left-hand side, written in the frame of the array.
//!
//! An arrayed unknown may be defined by several equations whose left-hand sides
//! cover it exactly once (esm-spec §4.9.4, §6.3.1): `w[1] ~ a` beside
//! `faq{k in 2..5}(w[k]) ~ b`. [`combine_pieces`] rewrites them as the one
//! whole-array definition they denote, so every later stage sees a single
//! `w ~ …`:
//!
//! * pieces that do not read `w` become a `makearray`: a region per piece, or,
//!   where some range over a stepped axis, a region per box of [`Part`];
//! * pieces that read `w` become one `faq` over `w` whose body finds the piece a
//!   cell belongs to by the cuts of [`Part`]: an ordinary recurrence (§4.3.1.1).
//!
//! [`place_derivatives`] reads the arrays under `faq(D(w[k])) ~ …` at the cells
//! the left-hand side writes. In both, an array aligns with those cells by
//! index-set name, or by position when it has no names (§4.3.4).

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;
use serde_json::Value;

use crate::binders::Binders;
use crate::compile_error::{ARRAY_EVALUATOR, CompileError, SPLIT_DEFINITION};
use crate::diagnostic::codes;
use crate::elementwise_lift::{CellPosition, EwContext, Lift, fresh_loops};
use crate::faq::is_faq_op;
use crate::operator_refs::Instances;
use crate::region_cover::{Axis, Region, WrittenAxis, check_cover, with_own_loops, written_axes};
use crate::shape_cover::{operand_shapes, unnamed_extents};
use crate::structural::producer_index_sets;
use crate::substitute::substitute_shared;
use crate::types::{Equation, Expr, ExpressionNode, IndexSet, Model, RangeSpec, RegionBound};

type IndexSets = HashMap<String, IndexSet>;
type Shapes = HashMap<String, Vec<String>>;

/// One equation that writes some cells of an array.
struct Piece<'m> {
    rhs: Cow<'m, Expr>,
    /// What it writes along each axis of the array.
    axes: Vec<WrittenAxis>,
    /// The axis each output index of the left-hand side writes, in `output_idx`
    /// order: the frame an array without names aligns with.
    frame: Vec<usize>,
    /// The index set each axis is over, by name: the one its range names, else
    /// the declared one.
    sets: Vec<Option<String>>,
    /// The left-hand side's own range on each axis. Where it names the index set,
    /// that set's index is the output index and not the cell.
    ranges: Vec<Option<RangeSpec>>,
    /// Loop symbols bound around the right-hand side besides those of the left.
    scope: BTreeSet<String>,
}

impl<'m> Piece<'m> {
    /// `None` when the left-hand side is neither an element nor a box of cells.
    fn of(
        eq: &'m Equation,
        declared: Option<&[String]>,
        set_size: &dyn Fn(&str) -> Option<i64>,
        operators: &Instances,
    ) -> Option<Self> {
        let lhs = with_own_loops(&eq.lhs, &eq.rhs, operators)?;
        let Expr::Operator(node) = lhs.as_ref() else {
            return None;
        };
        let rhs = Cow::Borrowed(cell_expression(&eq.lhs, &eq.rhs).unwrap_or(&eq.rhs));
        if node.op == "index" {
            let literal = |e: &Expr| match e {
                Expr::Integer(k) => Some(WrittenAxis::literal(*k)),
                _ => None,
            };
            let axes: Vec<_> = node.args[1..].iter().map(literal).collect::<Option<_>>()?;
            let sets = (0..axes.len()).map(|d| declared?.get(d).cloned()).collect();
            let ranges = vec![None; axes.len()];
            return Some(Self {
                rhs,
                axes,
                frame: Vec::new(),
                sets,
                ranges,
                scope: BTreeSet::new(),
            });
        }
        if !is_faq_op(&node.op) || is_gated(node) || node.filter.is_some() {
            return None;
        }
        let axes = written_axes(node, set_size)?;
        let writes = |a: &WrittenAxis, s: &String| a.symbol.as_ref().is_some_and(|(n, _)| n == s);
        let frame = node.output_idx.iter().flatten();
        let frame = frame
            .map(|s| axes.iter().position(|a| writes(a, s)))
            .collect::<Option<_>>()?;
        // The ranges of a bare-index left-hand side are the right-hand side's.
        let own = matches!(&eq.lhs, Expr::Operator(l) if is_faq_op(&l.op));
        let range = |a: &WrittenAxis| node.ranges.as_ref()?.get(&a.symbol.as_ref()?.0).cloned();
        let range = |a| range(a).filter(|_| own);
        let ranges: Vec<Option<RangeSpec>> = axes.iter().map(range).collect();
        let sets = (ranges.iter().enumerate())
            .map(|(d, range)| match range {
                Some(RangeSpec::IndexSetRef { from, .. }) => Some(from.clone()),
                _ => declared?.get(d).cloned(),
            })
            .collect();
        Some(Self {
            rhs,
            axes,
            frame,
            sets,
            ranges,
            scope: BTreeSet::new(),
        })
    }

    /// The cells of the `faq` `node`, one per output index, as the frame of `body`,
    /// its `expr` or `filter`, inside loops that bind `scope`. `None` when an output
    /// range is not static.
    fn of_body(
        node: &ExpressionNode,
        body: &'m Expr,
        scope: &BTreeSet<String>,
        set_size: &dyn Fn(&str) -> Option<i64>,
    ) -> Option<Self> {
        let outputs = node.output_idx.as_deref().unwrap_or_default();
        let range = |s: &String| node.ranges.as_ref()?.get(s).cloned();
        let ranges: Vec<Option<RangeSpec>> = outputs.iter().map(range).collect();
        let axis = |(s, range): (&String, &Option<RangeSpec>)| match range {
            None => (s == "1").then(|| WrittenAxis::literal(1)),
            Some(range) => WrittenAxis::over(s, 0, range, set_size),
        };
        let source = |range: &Option<RangeSpec>| match range {
            Some(RangeSpec::IndexSetRef { from, .. }) => Some(from.clone()),
            _ => None,
        };
        Some(Self {
            rhs: Cow::Borrowed(body),
            axes: outputs
                .iter()
                .zip(&ranges)
                .map(axis)
                .collect::<Option<_>>()?,
            frame: (0..outputs.len()).collect(),
            sets: ranges.iter().map(source).collect(),
            ranges,
            scope: scope.clone(),
        })
    }

    fn region(&self) -> Vec<Axis> {
        self.axes.iter().map(|a| a.axis).collect()
    }

    fn count(&self, d: usize) -> i64 {
        i64::try_from(self.axes[d].axis.count(i64::MAX)).unwrap_or(i64::MAX)
    }

    /// Whether the left-hand side writes `1, 2, 3, …` on each axis through the
    /// output indices in order.
    fn is_identity(&self) -> bool {
        self.in_order() && self.axes.iter().all(|a| a.first == 1)
    }

    /// Whether each cell is the output indices themselves, in order.
    fn in_order(&self) -> bool {
        let plain =
            |a: &WrittenAxis| a.step == 1 && a.symbol.as_ref().is_some_and(|(_, by)| *by == 0);
        self.frame.iter().copied().eq(0..self.axes.len()) && self.axes.iter().all(plain)
    }

    /// Whether no output index of `arrays` has the name of the symbol of another axis.
    fn keeps_symbols(&self, arrays: &[&Arc<ExpressionNode>]) -> bool {
        let axis_of = |s: &String| {
            let own = |a: &WrittenAxis| a.symbol.as_ref().is_some_and(|(own, _)| own == s);
            self.axes.iter().position(own)
        };
        arrays.iter().all(|array| {
            let outputs = array.output_idx.iter().flatten().enumerate();
            let mut placed = outputs.filter_map(|(d, s)| axis_of(s).map(|axis| (d, axis)));
            placed.all(|(d, axis)| d == axis)
        })
    }

    fn symbols(&self) -> impl Iterator<Item = &(String, i64)> {
        self.axes.iter().filter_map(|a| a.symbol.as_ref())
    }

    /// The axis each of `sets`, the index sets of an array, lies along, when they
    /// name distinct ones. Axes over one set are told apart by their order, which
    /// only an array over the same sets has.
    fn axes_along(&self, sets: &[String]) -> Option<Vec<usize>> {
        if self
            .sets
            .iter()
            .map(Option::as_ref)
            .eq(sets.iter().map(Some))
        {
            return Some((0..sets.len()).collect());
        }
        let axis_over = |set: &String| {
            let mut over = (0..self.sets.len()).filter(|&d| self.sets[d].as_ref() == Some(set));
            over.next().filter(|_| over.next().is_none())
        };
        let along: Vec<usize> = sets.iter().map(axis_over).collect::<Option<_>>()?;
        let distinct: HashSet<&usize> = along.iter().collect();
        (distinct.len() == along.len()).then_some(along)
    }

    /// The cell `cell` as the index of the index set axis `d` is over.
    fn index_of(&self, d: usize, cell: &Expr) -> Expr {
        match &self.axes[d].symbol {
            Some((_, by)) if matches!(self.ranges[d], Some(RangeSpec::IndexSetRef { .. })) => {
                plus(cell, -by)
            }
            _ => cell.clone(),
        }
    }

    /// The position of `cell` among those written along axis `d`, counted from
    /// `from`.
    fn position(&self, d: usize, cell: &Expr, from: i64) -> Expr {
        let WrittenAxis { first, step, .. } = self.axes[d];
        if step == 1 || self.count(d) == 1 {
            return plus(cell, from - first);
        }
        let steps = op("/", vec![plus(cell, -first), Expr::Integer(step)]);
        plus(&steps, from)
    }
}

/// Whether a `faq` keeps only some of its tuples through something other than
/// its `filter`.
fn is_gated(node: &ExpressionNode) -> bool {
    node.join.is_some() || node.key.is_some() || node.distinct == Some(true)
}

/// `expr` as a `faq` that builds an array.
fn array_faq(expr: &Expr) -> Option<&ExpressionNode> {
    match expr {
        Expr::Operator(node)
            if is_faq_op(&node.op) && node.output_idx.as_ref().is_some_and(|o| !o.is_empty()) =>
        {
            Some(node)
        }
        _ => None,
    }
}

/// The array nodes `e` is, or combines elementwise.
fn arrays(e: &Expr) -> Vec<&Arc<ExpressionNode>> {
    let mut found = Vec::new();
    let mut seen: HashSet<*const ExpressionNode> = HashSet::new();
    let mut stack = vec![e];
    while let Some(e) = stack.pop() {
        let Expr::Operator(node) = e else {
            continue;
        };
        if !seen.insert(Arc::as_ptr(node)) {
            continue;
        }
        if array_faq(e).is_some() || is_anonymous_array(node) {
            found.push(node);
        } else if crate::op_registry::is_elementwise_node(node) {
            stack.extend(&node.args);
        }
    }
    found
}

/// Whether `node` is an array that is not a `faq`: a `makearray`, a literal one,
/// or one arranged from others.
fn is_anonymous_array(node: &ExpressionNode) -> bool {
    match node.op.as_str() {
        "const" => node.value.as_ref().is_some_and(|v| v.is_array()),
        op => matches!(op, "makearray" | "reshape" | "transpose" | "concat"),
    }
}

/// The right-hand side `e` of `faq{k}(w[k]) ~ e` that flattening put in the
/// left-hand side's frame, `faq{k}(e)`, because it reads `k`
/// ([`crate::binders::in_left_hand_frame`]), when `e` is or combines an array,
/// whose element at the cell is meant. `None` for every other right-hand side.
fn cell_expression<'e>(lhs: &Expr, rhs: &'e Expr) -> Option<&'e Expr> {
    let Expr::Operator(lhs) = lhs else {
        return None;
    };
    let node = array_faq(rhs).filter(|n| !is_gated(n) && n.filter.is_none())?;
    let framed =
        is_faq_op(&lhs.op) && node.output_idx == lhs.output_idx && node.ranges == lhs.ranges;
    let body = node.expr.as_deref().filter(|_| framed)?;
    (!arrays(body).is_empty()).then_some(body)
}

fn op(name: &str, args: Vec<Expr>) -> Expr {
    Expr::operator(ExpressionNode {
        op: name.to_string(),
        args,
        ..Default::default()
    })
}

fn plus(z: &Expr, by: i64) -> Expr {
    match z {
        _ if by == 0 => z.clone(),
        Expr::Integer(k) => Expr::Integer(k + by),
        _ => op("+", vec![z.clone(), Expr::Integer(by)]),
    }
}

/// Whether `rhs` reads `name`, by name or through `index`.
fn reads(rhs: &Expr, name: &str) -> bool {
    let mut found = false;
    crate::binders::for_each_distinct_expr(rhs, &mut |e| {
        found |= matches!(e, Expr::Variable(v) if v == name);
    });
    found
}

/// Whether `array` reads a symbol of the left-hand side of `piece`, or of a loop
/// around it, by name or as the parent of a ragged range.
fn reads_symbol_in(array: &Arc<ExpressionNode>, piece: &Piece<'_>) -> bool {
    let array = Expr::Operator(array.clone());
    let free = crate::binders::free_names(&array, Binders::SCOPE);
    let mut symbols = piece.symbols().map(|(s, _)| s).chain(&piece.scope);
    symbols.any(|s| free.contains(s) || names_parent(&array, s, &mut HashSet::new()))
}

/// Whether a ragged range in `e` has `s` for its parent, where `e` does not bind `s`.
fn names_parent(e: &Expr, s: &String, seen: &mut HashSet<*const ExpressionNode>) -> bool {
    let Expr::Operator(node) = e else {
        return false;
    };
    if !seen.insert(Arc::as_ptr(node)) {
        return false;
    }
    let mut bound = false;
    node.for_each_binder(Binders::SCOPE, |b| bound |= b == s);
    let ragged = |range: &RangeSpec| matches!(range, RangeSpec::IndexSetRef { of: Some(of), .. } if of.contains(s));
    !bound
        && (node.ranges.iter().flat_map(|r| r.values()).any(ragged)
            || node.any_child(&mut |child| names_parent(child, s, seen)))
}

fn mismatch(name: &str, detail: &str) -> CompileError {
    let code = codes::ARRAY_SHAPE_MISMATCH;
    CompileError::coded_build_err(
        code,
        format!("{code}: an equation for '{name}' {detail} (esm-spec §4.3.4)"),
    )
}

fn unsupported(detail: String) -> CompileError {
    CompileError::UnsupportedConstruct {
        construct: SPLIT_DEFINITION,
        evaluator: ARRAY_EVALUATOR,
        detail,
    }
}

/// Loop symbols no name in the equations being rewritten uses.
struct Loops {
    /// The cell, one per axis of the array.
    cell: Vec<String>,
    /// Stand-ins, in what [`Lift`] returns, for the index each axis has in its
    /// index set and for the position along each output index.
    index: Vec<String>,
    position: Vec<String>,
}

impl Loops {
    fn new(ctx: &mut EwContext<'_>, rank: usize, pieces: &[&Piece<'_>]) -> Self {
        let read = op("+", pieces.iter().map(|p| p.rhs.as_ref().clone()).collect());
        Self::not_in(ctx, rank, &read)
    }

    /// Loops no name in `read` uses.
    fn not_in(ctx: &mut EwContext<'_>, rank: usize, read: &Expr) -> Self {
        let mut cell = fresh_loops(ctx, read, 3 * rank);
        let position = cell.split_off(2 * rank);
        let index = cell.split_off(rank);
        Self {
            cell,
            index,
            position,
        }
    }

    fn cell(&self, d: usize) -> Expr {
        Expr::Variable(self.cell[d].clone())
    }
}

/// Reads right-hand sides at a cell.
struct Reader<'c, 'r, 'a> {
    ctx: &'c mut EwContext<'r>,
    shapes: &'a Shapes,
    set_size: &'a dyn Fn(&str) -> Option<i64>,
    applied: Applied,
}

/// The definitions a model applies.
#[derive(Default)]
struct Applied {
    instances: crate::operator_refs::Instances,
    /// Whether the body of each combines an array in the body of a `faq`.
    nested: HashMap<String, bool>,
}

impl Reader<'_, '_, '_> {
    /// Whether the right-hand side of `piece` runs as it stands: a value per cell
    /// that combines no arrays, or arrays that have one element per cell the
    /// left-hand side writes, in its order.
    fn is_filled(&mut self, piece: &Piece<'_>) -> bool {
        if self.varies_with_cell(piece) {
            return false;
        }
        let stepped = piece.axes.iter().any(|a| a.step != 1);
        if let Some(node) = array_faq(&piece.rhs) {
            let ranges = node.ranges.as_ref();
            let range = |s: &String| ranges?.get(s);
            let outputs = node.output_idx.iter().flatten();
            if stepped
                || outputs
                    .clone()
                    .any(|s| range(s).is_some_and(|r| r.stepped().is_some()))
            {
                let own = piece.axes.iter().zip(&piece.ranges);
                let own = own.map(|(a, range)| Some((&a.symbol.as_ref()?.0, range.as_ref()?)));
                return outputs.map(|s| Some((s, range(s)?))).eq(own);
            }
            if let Some(sets) = producer_index_sets(node) {
                let frame = piece.frame.iter().map(|&d| piece.sets[d].as_ref());
                if frame.clone().all(|s| s.is_some()) && !frame.eq(sets.iter().map(Some)) {
                    return false;
                }
            }
            return self.extents(node).is_none_or(|n| piece.has_extents(&n));
        }
        if self.array_of_unknown_extents(piece).is_some() {
            return false;
        }
        let bound: BTreeSet<String> = piece.symbols().map(|(s, _)| s.clone()).collect();
        let (named, unnamed) = self.ctx.arrays_combined(&piece.rhs, &bound, self.shapes);
        if named.is_empty() && !unnamed {
            return !stepped || !self.reads_symbol(piece);
        }
        if !piece.keeps_symbols(&arrays(&piece.rhs))
            || unnamed && !self.over_own_box(piece, &piece.rhs, &bound, &mut HashSet::new())
        {
            return false;
        }
        if named.is_empty() {
            return piece.in_order();
        }
        let sets = piece.sets.iter().map(Option::as_ref);
        piece.is_identity()
            && named.iter().all(|n| n.iter().map(Some).eq(sets.clone()))
            && (piece.sets.iter().enumerate()).all(|(d, set)| {
                let size = set.as_deref().and_then(self.set_size);
                size.is_none_or(|n| n == piece.count(d))
            })
    }

    /// Whether every array without named axes that `e` combines is a `faq` over
    /// the bounds of the loops of `piece`, and so has its value at the cell.
    fn over_own_box(
        &mut self,
        piece: &Piece<'_>,
        e: &Expr,
        bound: &BTreeSet<String>,
        seen: &mut HashSet<*const ExpressionNode>,
    ) -> bool {
        let Expr::Operator(node) = e else {
            return true;
        };
        if !seen.insert(Arc::as_ptr(node)) {
            return true;
        }
        if is_faq_op(&node.op) && producer_index_sets(node).is_none() {
            let range = |s: &String| node.ranges.as_ref()?.get(s)?.bounds();
            let own =
                (piece.axes.iter()).map(|a| (a.axis.step == 1).then_some([a.axis.lo, a.axis.hi]));
            let outputs = node.output_idx.as_deref().unwrap_or_default();
            return outputs.is_empty()
                || outputs.len() == piece.axes.len()
                    && outputs
                        .iter()
                        .map(range)
                        .zip(own)
                        .all(|(r, own)| r.is_some() && r == own);
        }
        if crate::op_registry::is_elementwise_node(node) {
            return (node.args.iter()).all(|arg| self.over_own_box(piece, arg, bound, seen));
        }
        !self.ctx.arrays_combined(e, bound, self.shapes).1
    }

    /// Whether an array the right-hand side combines reads a symbol of the
    /// left-hand side, which names the cell written there too (esm-spec §6.3.1),
    /// so that no one array holds the elements of every cell.
    fn varies_with_cell(&self, piece: &Piece<'_>) -> bool {
        (piece.symbols().next().is_some() || !piece.scope.is_empty())
            && (arrays(&piece.rhs).into_iter()).any(|array| reads_symbol_in(array, piece))
    }

    fn reads_symbol(&self, piece: &Piece<'_>) -> bool {
        let free = crate::binders::free_names(&piece.rhs, Binders::SCOPE);
        piece.symbols().any(|(s, _)| free.contains(s))
    }

    /// An array that is not a `faq`, which the right-hand side combines, whose
    /// elements cannot be told apart because its extents are not known here.
    fn array_of_unknown_extents<'p>(&self, piece: &'p Piece<'_>) -> Option<&'p ExpressionNode> {
        let extents = |node| unnamed_extents(node, &[], self.set_size, self.shapes);
        (arrays(&piece.rhs).into_iter().map(Arc::as_ref))
            .find(|node| is_anonymous_array(node) && extents(node).is_none())
    }

    /// The extents of a `faq`, where they are known.
    fn extents(&self, node: &ExpressionNode) -> Option<Vec<i64>> {
        let extent = |s: &String| match node.ranges.as_ref().and_then(|r| r.get(s)) {
            None => (s == "1").then_some(1),
            Some(RangeSpec::IndexSetRef { from, of: None }) => (self.set_size)(from),
            Some(range) => range.count(),
        };
        node.output_idx.iter().flatten().map(extent).collect()
    }

    /// The right-hand side of `piece`, an equation for `name`, at the cell
    /// `loops` names.
    fn value(
        &mut self,
        name: &str,
        piece: &Piece<'_>,
        loops: &Loops,
    ) -> Result<Expr, CompileError> {
        if let Some(node) = array_faq(&piece.rhs)
            && let Some(element) = self.inlined(name, node, piece, loops, false)?
        {
            return Ok(element);
        }
        self.combined(name, piece, loops)
    }

    /// The right-hand side of `piece` at the cell `loops` names, with an array that
    /// is the same at every cell read as it stands.
    fn combined(
        &mut self,
        name: &str,
        piece: &Piece<'_>,
        loops: &Loops,
    ) -> Result<Expr, CompileError> {
        if let Some(array) = self.array_of_unknown_extents(piece) {
            return Err(unsupported(format!(
                "of '{name}' that reads a `{}` whose extents are not known at build time",
                array.op
            )));
        }
        let mut elements: HashMap<*const ExpressionNode, Expr> = HashMap::new();
        for array in arrays(&piece.rhs) {
            let own = reads(&Expr::Operator(array.clone()), name);
            // A reshape dropping only literal singleton axes preserves every
            // position. Restrict its producer directly so outer symbols stay
            // bound at the reading cell instead of materializing a whole array.
            if array.op == "reshape"
                && reads_symbol_in(array, piece)
                && let Some(source) = array.args.first().and_then(array_faq)
                && let Some(outputs) = &source.output_idx
                && let Some(shape) = &array.shape
            {
                let mut squeezed = source.clone();
                squeezed.output_idx = Some(outputs.iter().filter(|s| *s != "1").cloned().collect());
                if self.extents(&squeezed).as_ref() == Some(shape)
                    && let Some(element) = self.inlined(name, &squeezed, piece, loops, true)?
                {
                    elements.insert(Arc::as_ptr(array), element);
                    continue;
                }
            }
            // Lift indexes shape operators at the cell. The final substitution
            // also reaches loop symbols inside their operands.
            if !own
                && (matches!(array.op.as_str(), "reshape" | "transpose" | "concat")
                    || !reads_symbol_in(array, piece))
            {
                continue;
            }
            let element = match array_faq(&Expr::Operator(array.clone())) {
                Some(node) => self.inlined(name, node, piece, loops, false)?,
                None => None,
            };
            let element = element.ok_or_else(|| {
                let what = if own {
                    format!("'{name}'")
                } else {
                    "a symbol of the left-hand side".to_string()
                };
                unsupported(format!(
                    "of '{name}' that reads {what} inside a `{}` that is not a `faq` over plain \
                     ranges",
                    array.op
                ))
            })?;
            elements.insert(Arc::as_ptr(array), element);
        }
        let rhs = with_elements(&piece.rhs, &mut elements);
        let mut bound: BTreeSet<String> = piece.symbols().map(|(s, _)| s.clone()).collect();
        bound.extend(loops.cell.iter().chain(&piece.scope).cloned());
        let sets: Vec<String> = (piece.sets.iter())
            .map(|s| s.clone().unwrap_or_default())
            .collect();
        let positions: Vec<CellPosition> = (piece.frame.iter().zip(&loops.position))
            .map(|(&d, symbol)| CellPosition {
                symbol: symbol.clone(),
                extent: Some(piece.count(d)),
            })
            .collect();
        let body = Lift::new(self.ctx, &sets, &loops.index, self.shapes, name)
            .over_cells(&positions)
            .at_cell(&rhs, &bound, false)
            .map_err(|e| CompileError::coded_build_err(codes::ARRAY_SHAPE_MISMATCH, e))?;
        let mut by = piece.symbols_at(loops);
        for (d, s) in loops.index.iter().enumerate() {
            by.insert(s.clone(), piece.index_of(d, &loops.cell(d)));
        }
        for (&d, s) in piece.frame.iter().zip(&loops.position) {
            by.insert(s.clone(), piece.position(d, &loops.cell(d), 1));
        }
        at_cell(name, &body, &by)
    }

    /// The element at the cell of `node`, an array-valued `faq` the right-hand
    /// side is or combines: its body, with what its output indices are at the cell
    /// for them, so that a self-read names a cell of the array, and what the
    /// left-hand side's symbols are where `node` does not bind them. `None` for a
    /// `faq` with a join or without static extents.
    fn inlined(
        &self,
        name: &str,
        node: &ExpressionNode,
        piece: &Piece<'_>,
        loops: &Loops,
        positional: bool,
    ) -> Result<Option<Expr>, CompileError> {
        if is_gated(node) {
            return Ok(None);
        }
        let mut by = piece.symbols_at(loops);
        let outputs = node.output_idx.as_deref().unwrap_or_default();
        let named = (!positional).then(|| producer_index_sets(node)).flatten();
        if let Some(along) = named.as_ref().and_then(|sets| piece.axes_along(sets)) {
            for (s, d) in outputs.iter().zip(along) {
                by.insert(s.clone(), piece.index_of(d, &loops.cell(d)));
            }
        } else {
            let over = piece.frame.iter().map(|&d| piece.sets[d].as_ref());
            if let (Some(sets), Some(over)) = (&named, over.collect::<Option<Vec<_>>>())
                && !over.iter().copied().eq(sets)
            {
                return Err(mismatch(
                    name,
                    &format!(
                        "writes cells over the index sets {over:?}, but reads a faq over {sets:?}"
                    ),
                ));
            }
            let Some(extents) = self.extents(node) else {
                return Ok(None);
            };
            if !piece.takes(&extents) {
                let cells: Vec<i64> = piece.frame.iter().map(|&d| piece.count(d)).collect();
                return Err(mismatch(
                    name,
                    &format!(
                        "writes cells over extents {cells:?}, but its right-hand faq has extents \
                         {extents:?}"
                    ),
                ));
            }
            for ((s, n), &d) in outputs.iter().zip(extents).zip(&piece.frame) {
                let range = node.ranges.as_ref().and_then(|r| r.get(s));
                let Some((first, step)) = range.and_then(RangeSpec::first_and_step) else {
                    continue; // a singleton `1`
                };
                let value = if n == 1 && piece.count(d) != 1 {
                    Expr::Integer(first)
                } else if n == 1 || step == piece.axes[d].step {
                    plus(&loops.cell(d), first - piece.axes[d].first)
                } else {
                    let from_first = piece.position(d, &loops.cell(d), 0);
                    let steps = match step {
                        1 => from_first,
                        _ => op("*", vec![from_first, Expr::Integer(step)]),
                    };
                    plus(&steps, first)
                };
                by.insert(s.clone(), value);
            }
        }
        let element = crate::simulate_array::cell_restrict_aggregate(node, outputs);
        at_cell(name, &element, &by).map(Some)
    }

    /// The right-hand side of `piece` as the value of a `makearray` region over
    /// `region`, cells of the piece.
    fn region_value(
        &mut self,
        name: &str,
        piece: &Piece<'_>,
        region: &[Axis],
        loops: &Loops,
    ) -> Result<Expr, CompileError> {
        // A region holds its value's elements in ascending order.
        let ascending = (0..piece.axes.len()).all(|d| piece.axes[d].step > 0 || piece.count(d) < 2);
        let whole = ascending && region == piece.region();
        if whole && let Some(node) = array_faq(&piece.rhs) {
            // One element per cell: the array is the region's, with an output
            // index on each axis of the unknown.
            let outputs = node.output_idx.as_deref().unwrap_or_default();
            if self.is_filled(piece) && outputs.len() == piece.frame.len() {
                let mut placed = vec!["1".to_string(); piece.axes.len()];
                for (s, &d) in outputs.iter().zip(&piece.frame) {
                    placed[d].clone_from(s);
                }
                return Ok(Expr::operator(ExpressionNode {
                    output_idx: Some(placed),
                    ..node.clone()
                }));
            }
        } else if array_faq(&piece.rhs).is_none()
            && !self.reads_symbol(piece)
            && self.array_of_unknown_extents(piece).is_none()
        {
            let bound = BTreeSet::new();
            let (named, unnamed) = self.ctx.arrays_combined(&piece.rhs, &bound, self.shapes);
            if named.is_empty() && !unnamed {
                return Ok(piece.rhs.as_ref().clone());
            }
        }
        let ranges = region.iter().map(|a| RangeSpec::Interval([a.lo, a.hi]));
        Ok(cell_faq(self.value(name, piece, loops)?, loops, ranges))
    }
}

impl Piece<'_> {
    /// What each symbol of the left-hand side is at the cell `loops` names.
    fn symbols_at(&self, loops: &Loops) -> HashMap<String, Expr> {
        let named = self.axes.iter().enumerate();
        let named = named.filter_map(|(d, a)| Some((d, a.symbol.as_ref()?)));
        named
            .map(|(d, (s, offset))| (s.clone(), plus(&loops.cell(d), -offset)))
            .collect()
    }

    /// Whether an array of `extents` has one element per cell, by position.
    fn has_extents(&self, extents: &[i64]) -> bool {
        extents.len() == self.frame.len() && self.takes_with(extents, |n, cells| n == cells)
    }

    /// Whether an array of `extents` broadcasts onto the cells by position
    /// (esm-spec §4.3.4 rule 2).
    fn takes(&self, extents: &[i64]) -> bool {
        extents.len() <= self.frame.len()
            && self.takes_with(extents, |n, cells| n == cells || n == 1)
    }

    fn takes_with(&self, extents: &[i64], fits: impl Fn(i64, i64) -> bool) -> bool {
        let mut axes = extents.iter().zip(&self.frame);
        axes.all(|(&n, &d)| fits(n, self.count(d)))
    }
}

/// `body`, part of an equation for `name`, with the names in `by` replaced.
fn at_cell(name: &str, body: &Expr, by: &HashMap<String, Expr>) -> Result<Expr, CompileError> {
    substitute_shared(body, by).ok_or_else(|| {
        unsupported(format!(
            "of '{name}' whose right-hand side has a range that depends on a cell it does not \
             name by a symbol"
        ))
    })
}

/// `e` with each array node that has an entry in `elements`, reached through
/// elementwise operators, replaced by it. What `e` shares stays shared.
fn with_elements(e: &Expr, elements: &mut HashMap<*const ExpressionNode, Expr>) -> Expr {
    let Expr::Operator(node) = e else {
        return e.clone();
    };
    if elements.is_empty() {
        return e.clone();
    }
    let key = Arc::as_ptr(node);
    if let Some(element) = elements.get(&key) {
        return element.clone();
    }
    if array_faq(e).is_some() || !crate::op_registry::is_elementwise_node(node) {
        return e.clone();
    }
    let args = (node.args.iter())
        .map(|arg| with_elements(arg, elements))
        .collect();
    let out = Expr::operator(ExpressionNode {
        args,
        ..ExpressionNode::clone(node)
    });
    elements.insert(key, out.clone());
    out
}

/// `body` over the cells `loops` name, each loop over its range.
fn cell_faq(body: Expr, loops: &Loops, ranges: impl Iterator<Item = RangeSpec>) -> Expr {
    Expr::operator(ExpressionNode {
        op: "faq".to_string(),
        output_idx: Some(loops.cell.clone()),
        ranges: Some(loops.cell.iter().cloned().zip(ranges).collect()),
        expr: Some(Box::new(body)),
        ..Default::default()
    })
}

// ---- arrays in the body of a `faq` -------------------------------------------

/// The unique operand axis indexed by an unshadowed output symbol.
fn operand_axis(node: &ExpressionNode, symbol: &str, shapes: &Shapes) -> Option<String> {
    fn visit(
        e: &Expr,
        symbol: &str,
        shapes: &Shapes,
        seen: &mut HashSet<*const ExpressionNode>,
        axes: &mut HashSet<String>,
    ) {
        let Expr::Operator(n) = e else { return };
        if !seen.insert(Arc::as_ptr(n)) {
            return;
        }
        let mut bound = false;
        n.for_each_binder(Binders::SCOPE, |s| bound |= s == symbol);
        if bound {
            return;
        }
        if n.op == "index"
            && let Some(Expr::Variable(v)) = n.args.first()
            && let Some(shape) = shapes.get(v)
        {
            for (idx, axis) in n.args[1..].iter().zip(shape) {
                if matches!(idx, Expr::Variable(s) if s == symbol) {
                    axes.insert(axis.clone());
                }
            }
        }
        n.for_each_child(&mut |child| visit(child, symbol, shapes, seen, axes));
    }
    let mut axes = HashSet::new();
    let mut seen = HashSet::new();
    for e in node.expr.iter().chain(&node.filter) {
        visit(e, symbol, shapes, &mut seen, &mut axes);
    }
    (axes.len() == 1).then(|| axes.into_iter().next().unwrap())
}

/// Results of [`Reader::read_nested`], by node and the loop symbols bound around it.
type NestedMemo = HashMap<(*const ExpressionNode, BTreeSet<String>), Expr>;

impl Reader<'_, '_, '_> {
    /// Whether `e`, the `expr` or `filter` of a `faq`, is or combines an array.
    fn combines_arrays(&mut self, e: &Expr) -> bool {
        // Reference bindings must be read in the definition's scope. The
        // reference-aware pass in normalize handles them after shape inference.
        !arrays(e).is_empty()
    }

    /// Whether a `faq` in `e`, or in a definition it applies, has an array in its
    /// body.
    fn holds_nested(&mut self, e: &Expr) -> bool {
        let (mut bodies, mut references) = (Vec::new(), Vec::new());
        crate::binders::for_each_distinct_expr(e, &mut |e| {
            let Expr::Operator(node) = e else { return };
            if is_faq_op(&node.op) {
                let parts = node.expr.iter().chain(&node.filter);
                bodies.extend(parts.map(|body| body.as_ref().clone()));
            } else if crate::operator_refs::reference(e).is_some() {
                references.push(e.clone());
            }
        });
        bodies.iter().any(|body| self.combines_arrays(body))
            || references.iter().any(|r| self.nested_body(r).is_some())
    }

    /// What the reference `e` denotes when its definition holds an array in the body
    /// of a `faq`. Which axes such an array lies along is decided where the index
    /// sets bound to the definition's parameters are known.
    fn nested_body(&mut self, e: &Expr) -> Option<Expr> {
        let reference = crate::operator_refs::reference(e)?;
        if self.applied.nested.get(reference.name) == Some(&false) {
            return None;
        }
        let instance = self.applied.instances.instance(&reference).ok()?;
        if !self.applied.nested.contains_key(reference.name) {
            let holds = self.holds_nested(&instance.body);
            self.applied
                .nested
                .insert(reference.name.to_string(), holds);
            if !holds {
                return None;
            }
        }
        Some(instance.bound_body(&reference))
    }

    /// `e`, part of an equation for `name`, with every array that the body of a
    /// `faq` combines read at the cell of that `faq` (esm-spec §4.3.4), innermost
    /// first. `scope` holds the loop symbols bound around `e`.
    fn read_nested(
        &mut self,
        name: &str,
        e: &Expr,
        scope: &BTreeSet<String>,
        memo: &mut NestedMemo,
    ) -> Result<Expr, CompileError> {
        let Expr::Operator(node) = e else {
            return Ok(e.clone());
        };
        let key = (Arc::as_ptr(node), scope.clone());
        if let Some(done) = memo.get(&key) {
            return Ok(done.clone());
        }
        if let Some(body) = self.nested_body(e) {
            // The temporary expansion owns its nodes only until this branch returns.
            let read = self.read_nested(name, &body, scope, &mut NestedMemo::new())?;
            memo.insert(key, read.clone());
            return Ok(read);
        }
        let mut inner = scope.clone();
        node.for_each_binder(Binders::SCOPE, |s| {
            inner.insert(s.to_string());
        });
        let mut failed = None;
        let mut out = node.map_children(&mut |child| {
            let read = match failed {
                None => self.read_nested(name, child, &inner, memo),
                Some(_) => return child.clone(),
            };
            read.unwrap_or_else(|e| {
                failed = Some(e);
                child.clone()
            })
        });
        if let Some(e) = failed {
            return Err(e);
        }
        if is_faq_op(&out.op) {
            let mut parts = out.expr.iter().chain(&out.filter);
            if parts.any(|body| self.combines_arrays(body)) {
                if out.output_idx.as_ref().is_none_or(Vec::is_empty) {
                    return Err(CompileError::build_err(format!(
                        "[faq_array_body] a faq without output indices in '{name}' has an array in its body or filter (esm-spec §4.3.1)"
                    )));
                }
                for s in out.output_idx.iter().flatten() {
                    if s != "1"
                        && !out.ranges.as_ref().is_some_and(|r| r.contains_key(s))
                        && let Some(axis) = operand_axis(&out, s, self.shapes)
                    {
                        out.ranges
                            .get_or_insert_default()
                            .insert(s.clone(), whole_set(&axis));
                    }
                }
                out = self.read_body(name, &out, &inner)?;
            }
        }
        let out = Expr::operator(out);
        memo.insert(key, out.clone());
        Ok(out)
    }

    /// The `faq` `node` with the arrays its body combines read at its cell: the axes
    /// they align with are its output axes.
    fn read_body(
        &mut self,
        name: &str,
        node: &ExpressionNode,
        scope: &BTreeSet<String>,
    ) -> Result<ExpressionNode, CompileError> {
        let refusal = |why: &str| {
            unsupported(format!(
                "of '{name}', where a `faq` reads an array at each of its cells {why}"
            ))
        };
        if node.key.is_some() || node.distinct == Some(true) {
            return Err(refusal("and invents them"));
        }
        let outputs = node.output_idx.as_deref().unwrap_or_default();
        let whole = Expr::operator(node.clone());
        let mut loops = Loops::not_in(self.ctx, outputs.len(), &whole);
        // A join names the loops of its `faq`, so there the cell keeps their names.
        let joined = node.join.is_some();
        if joined {
            loops.cell = outputs.to_vec();
        }
        let mut read = |body: &Option<Box<Expr>>| -> Result<Option<Box<Expr>>, CompileError> {
            let Some(body) = body else {
                return Ok(None);
            };
            let piece = Piece::of_body(node, body, scope, self.set_size)
                .ok_or_else(|| refusal("over a range that is not static"))?;
            if joined && self.varies_with_cell(&piece) {
                return Err(refusal("that depends on the cell, and has a join"));
            }
            Ok(Some(Box::new(self.combined(name, &piece, &loops)?)))
        };
        let (expr, filter) = (read(&node.expr)?, read(&node.filter)?);
        let named = |s: &String| match outputs.iter().position(|o| o == s) {
            Some(d) if s != "1" => loops.cell[d].clone(),
            _ => s.clone(),
        };
        let ranges = node.ranges.as_ref().map(|ranges| {
            let mut ranges: HashMap<String, RangeSpec> =
                ranges.iter().map(|(s, r)| (named(s), r.clone())).collect();
            for range in ranges.values_mut() {
                if let RangeSpec::IndexSetRef { of: Some(of), .. } = range {
                    of.iter_mut().for_each(|parent| *parent = named(parent));
                }
            }
            ranges
        });
        Ok(ExpressionNode {
            output_idx: node
                .output_idx
                .as_ref()
                .map(|o| o.iter().map(named).collect()),
            ranges,
            expr,
            filter,
            ..node.clone()
        })
    }
}

// ---- the piece of a cell -----------------------------------------------------

/// Which piece, and the cells it writes of the box at hand.
type Clipped = (usize, Vec<Axis>);

/// A box of cells and the pieces that write them.
enum Part {
    /// The cells of the box each of these pieces writes. A lone piece writes
    /// them all; several interleave.
    Leaf {
        cells: Vec<Axis>,
        pieces: Vec<Clipped>,
    },
    /// The cells up to `at` along `axis`, and those past it.
    Cut {
        axis: usize,
        at: i64,
        low: Box<Part>,
        high: Box<Part>,
    },
}

impl Part {
    /// The boxes `pieces`, which cover `cells` exactly once, divided by cuts until
    /// each part is one piece's or holds pieces no cut separates. A cut between
    /// pieces is preferred; one through a few of them replaces it where it divides
    /// them more evenly, so the depth grows as the logarithm of their number.
    fn new(cells: Vec<Axis>, pieces: Vec<Clipped>) -> Self {
        let n = pieces.len();
        let cut = match cut_between(&pieces) {
            _ if n == 1 => None,
            Some((cut, larger)) if 4 * larger <= 3 * n => Some(cut),
            clean => cut_through(&cells, &pieces).or(clean.map(|(cut, _)| cut)),
        };
        let Some((axis, at)) = cut else {
            return Self::Leaf { cells, pieces };
        };
        let side = |lo: i64, hi: i64| {
            let clip = |region: &[Axis]| {
                let mut region = region.to_vec();
                region[axis] = region[axis].within(lo, hi);
                region
            };
            let kept = (pieces.iter().map(|(i, region)| (*i, clip(region))))
                .filter(|(_, region)| !region[axis].is_empty());
            Box::new(Self::new(clip(&cells), kept.collect()))
        };
        Self::Cut {
            axis,
            at,
            low: side(cells[axis].lo, at),
            high: side(at + 1, cells[axis].hi),
        }
    }

    /// The value at the cell `loops` names, given each piece's there.
    fn value(&self, loops: &Loops, values: &HashMap<usize, Expr>) -> Expr {
        match self {
            Self::Cut {
                axis,
                at,
                low,
                high,
            } => {
                let below = op("<=", vec![loops.cell(*axis), Expr::Integer(*at)]);
                let arms = [low, high].map(|part| part.value(loops, values));
                op("ifelse", std::iter::once(below).chain(arms).collect())
            }
            Self::Leaf { cells, pieces } => {
                // One piece per residue of a common stride.
                let stride = pieces.len() as i64;
                for d in 0..cells.len() {
                    if stride <= 2 || !pieces.iter().all(|(_, own)| own[d].step == stride) {
                        continue;
                    }
                    let mut ordered = vec![None; pieces.len()];
                    for (i, own) in pieces {
                        ordered[own[d].lo.rem_euclid(stride) as usize] = Some(*i);
                    }
                    if let Some(ids) = ordered.into_iter().collect::<Option<Vec<_>>>() {
                        let z = loops.cell(d);
                        let quotient = op("/", vec![z.clone(), Expr::Integer(stride)]);
                        let base = op(
                            "*",
                            vec![Expr::Integer(stride), op("floor", vec![quotient])],
                        );
                        let residue = op("-", vec![z, base]);
                        // Only literal arms can be gathered without evaluating inactive arms.
                        if ids
                            .iter()
                            .all(|i| matches!(values[i], Expr::Integer(_) | Expr::Number(_)))
                        {
                            let entries =
                                ids.iter().map(|i| serde_json::json!(values[i])).collect();
                            let table = Expr::operator(ExpressionNode {
                                op: "const".into(),
                                value: Some(serde_json::Value::Array(entries).into()),
                                ..Default::default()
                            });
                            let position = op("+", vec![residue, Expr::Integer(1)]);
                            return op("index", vec![table, position]);
                        }
                        return by_residue(&residue, &ids, 0, values);
                    }
                }
                // A cell of the box that is no other piece's is the last one's.
                let (last, others) = pieces.split_last().expect("a box of cells has a piece");
                others
                    .iter()
                    .rev()
                    .fold(values[&last.0].clone(), |rest, (i, own)| {
                        let test = membership(own, cells, loops);
                        op("ifelse", vec![test, values[i].clone(), rest])
                    })
            }
        }
    }

    fn leaves<'t>(&'t self, out: &mut Vec<(&'t Vec<Axis>, &'t [Clipped])>) {
        match self {
            Self::Leaf { cells, pieces } => out.push((cells, pieces)),
            Self::Cut { low, high, .. } => {
                low.leaves(out);
                high.leaves(out);
            }
        }
    }
}

/// An axis and the last index before a cut across it.
type Cut = (usize, i64);

/// The cut that crosses no box and divides them most evenly, with the number of
/// boxes on its larger side.
fn cut_between(pieces: &[Clipped]) -> Option<(Cut, usize)> {
    let n = pieces.len();
    let mut best: Option<(Cut, usize)> = None;
    for axis in 0..pieces[0].1.len() {
        let mut spans: Vec<Axis> = pieces.iter().map(|(_, region)| region[axis]).collect();
        spans.sort_by_key(|a| a.lo);
        let mut reach = i64::MIN;
        for k in 1..n {
            reach = reach.max(spans[k - 1].hi);
            let larger = k.max(n - k);
            if reach < spans[k].lo && best.is_none_or(|(_, least)| larger < least) {
                best = Some(((axis, reach), larger));
            }
        }
    }
    best
}

/// The cut at the median end of the boxes along the axis where it divides them
/// most evenly, `None` when each leaves most of them on one side or crosses many.
fn cut_through(cells: &[Axis], pieces: &[Clipped]) -> Option<Cut> {
    let n = pieces.len();
    let mut best: Option<(Cut, usize)> = None;
    for (axis, span) in cells.iter().enumerate() {
        let along = || pieces.iter().map(|(_, region)| region[axis]);
        let mut ends: Vec<i64> = along().map(|a| a.hi).filter(|hi| *hi < span.hi).collect();
        if ends.is_empty() {
            continue;
        }
        let middle = (ends.len() - 1) / 2;
        let at = *ends.select_nth_unstable(middle).1;
        let low = along().filter(|a| a.lo <= at).count();
        let high = along().filter(|a| a.hi > at).count();
        let larger = low.max(high);
        if 4 * larger <= 3 * n
            && low + high <= n + (n / 8).max(1)
            && best.is_none_or(|(_, least)| larger < least)
        {
            best = Some(((axis, at), larger));
        }
    }
    best.map(|(cut, _)| cut)
}

/// Select by bisecting the residues starting at `start`.
fn by_residue(residue: &Expr, ids: &[usize], start: usize, values: &HashMap<usize, Expr>) -> Expr {
    if let [i] = ids {
        return values[i].clone();
    }
    let (low, high) = ids.split_at(ids.len() / 2);
    let mid = start + low.len();
    let test = op("<", vec![residue.clone(), Expr::Integer(mid as i64)]);
    op(
        "ifelse",
        vec![
            test,
            by_residue(residue, low, start, values),
            by_residue(residue, high, mid, values),
        ],
    )
}

/// Whether the cell `loops` names, one of `cells`, is one of `own`.
fn membership(own: &[Axis], cells: &[Axis], loops: &Loops) -> Expr {
    let mut tests: Vec<Expr> = Vec::new();
    for (d, (own, all)) in own.iter().zip(cells).enumerate() {
        let cell = loops.cell(d);
        let mut test = |o: &str, l: Expr, r: Expr| tests.push(op(o, vec![l, r]));
        if own.lo == own.hi {
            if all.lo != all.hi {
                test("==", cell, Expr::Integer(own.lo));
            }
            continue;
        }
        if own.lo - own.step >= all.lo {
            test(">=", cell.clone(), Expr::Integer(own.lo));
        }
        if own.hi + own.step <= all.hi {
            test("<=", cell.clone(), Expr::Integer(own.hi));
        }
        if own.step != 1 {
            let from_first = plus(&cell, -own.lo);
            let steps = op("/", vec![from_first.clone(), Expr::Integer(own.step)]);
            let whole = op("floor", vec![steps]);
            let back = op("*", vec![Expr::Integer(own.step), whole]);
            test("==", back, from_first);
        }
    }
    let both = |a, b| op("and", vec![a, b]);
    tests.into_iter().reduce(both).unwrap_or(Expr::Integer(1))
}

// ---- the rewrites ------------------------------------------------------------

/// The one definition of the whole of `name`, over `declared`, that `pieces` make up.
fn whole_definition(
    name: &str,
    pieces: &[Piece<'_>],
    declared: Option<&[String]>,
    reader: &mut Reader<'_, '_, '_>,
) -> Result<Expr, CompileError> {
    let rank = declared.map_or(pieces[0].axes.len(), <[String]>::len);
    if pieces.iter().any(|p| p.axes.len() != rank) {
        return Err(mismatch(
            name,
            &format!("does not subscript it with {rank} indices"),
        ));
    }
    let sizes: Option<Vec<i64>> =
        declared.and_then(|sets| sets.iter().map(|s| (reader.set_size)(s)).collect());
    let regions: Vec<Region> = pieces.iter().map(|p| Region::Box(p.region())).collect();
    if let Some(defect) = check_cover(&regions, sizes.as_deref()) {
        let code = codes::EQUATION_COUNT_MISMATCH;
        return Err(CompileError::coded_build_err(
            code,
            format!("{code}: {}", defect.message(name, &regions)),
        ));
    }
    let boxes: Vec<Clipped> = (pieces.iter().map(Piece::region).enumerate())
        .filter(|(_, region)| !region.iter().any(|a| a.is_empty()))
        .collect();
    let space: Vec<Axis> = match sizes {
        Some(sizes) => sizes.iter().map(|&n| Axis::dense(1, n)).collect(),
        None => (0..rank)
            .map(|d| {
                let along = || boxes.iter().map(|(_, region)| region[d]);
                let lo = along().map(|a| a.lo).min().unwrap_or(1);
                if lo != 1 {
                    return Err(unsupported(format!(
                        "of '{name}', which has no declared shape and whose first index is {lo}"
                    )));
                }
                Ok(Axis::dense(1, along().map(|a| a.hi).max().unwrap_or(0)))
            })
            .collect::<Result<_, _>>()?,
    };
    let all: Vec<&Piece<'_>> = pieces.iter().collect();
    let loops = Loops::new(reader.ctx, rank, &all);
    let over_all = |body| {
        let range = |(d, a): (usize, &Axis)| match declared {
            Some(sets) => whole_set(&sets[d]),
            None => RangeSpec::Interval([a.lo, a.hi]),
        };
        cell_faq(body, &loops, space.iter().enumerate().map(range))
    };
    if boxes.is_empty() {
        return Ok(over_all(Expr::Integer(0)));
    }
    if pieces.iter().any(|p| reads(&p.rhs, name)) {
        let values = (boxes.iter())
            .map(|(i, _)| Ok((*i, reader.value(name, &pieces[*i], &loops)?)))
            .collect::<Result<_, CompileError>>()?;
        return Ok(over_all(
            Part::new(space.clone(), boxes).value(&loops, &values),
        ));
    }
    if let [(only, region)] = boxes.as_slice()
        && pieces[*only].frame.len() == rank
    {
        return reader.region_value(name, &pieces[*only], region, &loops);
    }
    if boxes.iter().all(|(_, r)| r.iter().all(|a| a.step == 1)) {
        let values = (boxes.iter())
            .map(|(i, region)| reader.region_value(name, &pieces[*i], region, &loops))
            .collect::<Result<_, _>>()?;
        return Ok(makearray(boxes.iter().map(|(_, region)| region), values));
    }
    let parts = Part::new(space, boxes);
    let mut leaves = Vec::new();
    parts.leaves(&mut leaves);
    let mut values = Vec::with_capacity(leaves.len());
    for &(cells, own) in &leaves {
        values.push(match own {
            [(i, _)] => reader.region_value(name, &pieces[*i], cells, &loops)?,
            _ => {
                let each = (own.iter())
                    .map(|(i, _)| Ok((*i, reader.value(name, &pieces[*i], &loops)?)))
                    .collect::<Result<_, CompileError>>()?;
                let leaf = Part::Leaf {
                    cells: cells.clone(),
                    pieces: own.to_vec(),
                };
                let ranges = cells.iter().map(|a| RangeSpec::Interval([a.lo, a.hi]));
                cell_faq(leaf.value(&loops, &each), &loops, ranges)
            }
        });
    }
    if values.len() == 1 {
        return Ok(values.remove(0));
    }
    Ok(makearray(leaves.iter().map(|(cells, _)| *cells), values))
}

fn makearray<'t>(regions: impl Iterator<Item = &'t Vec<Axis>>, values: Vec<Expr>) -> Expr {
    let bounds = |a: &Axis| [RegionBound::Int(a.lo), RegionBound::Int(a.hi)];
    Expr::operator(ExpressionNode {
        op: "makearray".to_string(),
        regions: Some(regions.map(|r| r.iter().map(bounds).collect()).collect()),
        values: Some(values),
        ..Default::default()
    })
}

fn whole_set(from: &str) -> RangeSpec {
    RangeSpec::IndexSetRef {
        from: from.to_string(),
        of: None,
    }
}

/// Where an indexed left-hand side writes: the array, and whether its derivative.
fn indexed_lhs(lhs: &Expr) -> Option<(&str, bool)> {
    fn target(e: &Expr) -> Option<(&str, bool)> {
        let Expr::Operator(node) = e else {
            return None;
        };
        match node.op.as_str() {
            "index" => match node.args.first()? {
                Expr::Variable(name) => Some((name, false)),
                _ => None,
            },
            "D" => target(node.args.first()?).map(|(name, _)| (name, true)),
            _ => None,
        }
    }
    let Expr::Operator(node) = lhs else {
        return None;
    };
    if is_faq_op(&node.op) {
        target(node.expr.as_deref()?)
    } else {
        target(lhs)
    }
}

/// Write each array's definitions with indexed left-hand sides as one definition
/// of the whole array, and read the arrays under an indexed derivative at the
/// cells it writes (see the module docs). An equation that already runs as it
/// stands is kept.
///
/// # Errors
///
/// `equation_count_mismatch` when the definitions leave a cell of an array
/// unwritten or write one twice, and `array_shape_mismatch` when an array does not
/// align with the cells written.
pub(crate) fn place_indexed_equations(
    model: &mut Model,
    index_sets: &IndexSets,
    set_size: &dyn Fn(&str) -> Option<i64>,
    registry: &mut IndexMap<String, Value>,
) -> Result<(), CompileError> {
    let mut definitions: IndexMap<&str, Vec<usize>> = IndexMap::new();
    let mut derivatives: Vec<(&str, usize)> = Vec::new();
    let mut integrated: HashSet<&str> = HashSet::new();
    for (i, eq) in model.equations.iter().enumerate() {
        // The left-hand side alone rules out most equations.
        let Some((name, derivative)) = indexed_lhs(&eq.lhs) else {
            continue;
        };
        if crate::initialization::is_initialization_equation(eq) {
            continue;
        }
        if !derivative {
            if !crate::value_invention::is_value_invention_expr(&eq.rhs) {
                definitions.entry(name).or_default().push(i);
            }
            continue;
        }
        integrated.insert(name);
        if matches!(&eq.lhs, Expr::Operator(l) if is_faq_op(&l.op)) {
            derivatives.push((name, i));
        }
    }
    // A cell of an integrated array that an equation fixes is a constraint.
    definitions.retain(|name, _| !integrated.contains(name));
    if definitions.is_empty() && derivatives.is_empty() {
        return Ok(());
    }
    let mut shapes = crate::structural::promoted_var_shapes(model);
    shapes.retain(|_, axes| !axes.is_empty() && axes.iter().all(|a| index_sets.contains_key(a)));
    let shapes = operand_shapes(model, set_size, shapes);
    let operators = Instances::new(crate::operator_refs::OperatorRegistry::from_json(
        registry.iter(),
    ));
    let mut ctx = EwContext::with_sizes(registry, set_size);
    let mut reader = Reader {
        ctx: &mut ctx,
        shapes: &shapes,
        set_size,
        applied: Applied::default(),
    };
    let declared = |name: &str| {
        let axes = shapes.get(name).map(Vec::as_slice);
        axes.filter(|axes| !axes.is_empty())
    };
    let mut rewritten: HashMap<usize, Equation> = HashMap::new();
    let mut dropped: HashSet<usize> = HashSet::new();
    for (name, at) in definitions {
        let declared = declared(name);
        // Alone, a bare-index definition takes its range from the right-hand side
        // or is refused (esm-spec §6.3.1).
        if let [i] = at.as_slice()
            && let Expr::Operator(lhs) = &model.equations[*i].lhs
            && lhs.op == "index"
            && lhs.args[1..].iter().any(|k| !matches!(k, Expr::Integer(_)))
        {
            continue;
        }
        let of = |&i: &usize| Piece::of(&model.equations[i], declared, set_size, &operators);
        let Some(mut pieces) = at.iter().map(of).collect::<Option<Vec<_>>>() else {
            if at.len() == 1 {
                continue;
            }
            return Err(unsupported(format!(
                "of '{name}', one of whose equations has a left-hand side that is neither an \
                 element nor a box of cells"
            )));
        };
        if let [piece] = pieces.as_slice()
            && (piece.is_identity() && reader.is_filled(piece)
                || declared.is_none() && piece.axes.iter().any(|a| a.first != 1))
        {
            continue;
        }
        for piece in &mut pieces {
            if let Cow::Borrowed(rhs) = piece.rhs {
                piece.rhs = crate::causal_self_read::recurrence_rhs(rhs, &[name], &operators);
            }
        }
        let eq = Equation {
            lhs: Expr::Variable(name.to_string()),
            rhs: whole_definition(name, &pieces, declared, &mut reader)?,
            ..model.equations[at[0]].clone()
        };
        rewritten.insert(at[0], eq);
        dropped.extend(&at[1..]);
    }
    for (name, i) in derivatives {
        let eq = &model.equations[i];
        let declared = declared(name);
        let Some(piece) = Piece::of(eq, declared, set_size, &operators) else {
            continue;
        };
        if !reader.is_filled(&piece) {
            rewritten.insert(i, placed_derivative(name, eq, &piece, &mut reader)?);
        }
    }
    let mut i = 0;
    model.equations.retain_mut(|eq| {
        let at = i;
        i += 1;
        if let Some(new) = rewritten.remove(&at) {
            *eq = new;
        }
        !dropped.contains(&at)
    });
    Ok(())
}

/// Read every array that the body of a `faq` combines at the cell of that `faq`
/// (esm-spec §4.3.4), in the equations of `model` from the `first` on. The ones before
/// it only give the variables their shapes.
///
/// # Errors
///
/// `array_shape_mismatch` when an array does not align with those cells.
pub(crate) fn read_nested_arrays(
    first: usize,
    model: &mut Model,
    index_sets: &IndexSets,
    set_size: &dyn Fn(&str) -> Option<i64>,
    registry: &mut IndexMap<String, Value>,
) -> Result<(), CompileError> {
    let none = HashMap::new();
    let applied = Applied {
        instances: crate::operator_refs::Instances::new(
            crate::operator_refs::OperatorRegistry::from_json(registry.iter()),
        ),
        ..Default::default()
    };
    let mut ctx = EwContext::with_sizes(registry, set_size);
    let mut reader = Reader {
        ctx: &mut ctx,
        shapes: &none,
        set_size,
        applied,
    };
    let nested: Vec<usize> = (first..model.equations.len())
        .filter(|&i| reader.holds_nested(&model.equations[i].rhs))
        .collect();
    if nested.is_empty() {
        return Ok(());
    }
    let mut shapes = crate::structural::promoted_var_shapes(model);
    shapes.retain(|_, axes| !axes.is_empty() && axes.iter().all(|a| index_sets.contains_key(a)));
    // A variable read by bare name in the body is refused, not read at the cell.
    for &i in &nested {
        let (eq, mut errors) = (&model.equations[i], Vec::new());
        crate::structural::faq_bare_array_operand_errors(
            &eq.lhs,
            &eq.rhs,
            "",
            &shapes,
            &str::to_string,
            &mut errors,
        );
        if let Some(e) = errors.first() {
            return Err(CompileError::build_err(format!(
                "[{}] the equation defining `{}`: {}",
                e.code, eq.lhs, e.message
            )));
        }
    }
    let shapes = operand_shapes(model, set_size, shapes);
    reader.shapes = &shapes;
    for i in nested {
        let eq = &mut model.equations[i];
        // What a refusal calls the equation. An array that reads the unknown being
        // defined differs between its cells too.
        let (name, varies) = match &eq.lhs {
            Expr::Variable(name) => (name.clone(), Some(name.clone())),
            lhs => match indexed_lhs(lhs) {
                Some((name, false)) => (name.to_string(), Some(name.to_string())),
                _ => (lhs.to_string(), None),
            },
        };
        let scope = varies.into_iter().collect();
        let rhs = reader.read_nested(&name, &eq.rhs, &scope, &mut HashMap::new())?;
        // A bare-index left-hand side names the output indices of its `faq`.
        if let (Expr::Operator(lhs), Some(old), Some(new)) =
            (&eq.lhs, array_faq(&eq.rhs), array_faq(&rhs))
            && lhs.op == "index"
        {
            let (old, new) = (
                old.output_idx.iter().flatten(),
                new.output_idx.iter().flatten(),
            );
            let names: HashMap<&String, &String> = old.zip(new).collect();
            let rename = |s: &str| names.get(&s.to_string()).map(|s| (*s).clone());
            eq.lhs = crate::binders::rename_free_names(&eq.lhs, Binders::SCOPE, &rename);
        }
        eq.rhs = rhs;
    }
    Ok(())
}

/// `faq(D(w[k])) ~ rhs` as `faq(D(w[p])) ~ faq(rhs at p)`, both over the cells
/// written.
fn placed_derivative(
    name: &str,
    eq: &Equation,
    piece: &Piece<'_>,
    reader: &mut Reader<'_, '_, '_>,
) -> Result<Equation, CompileError> {
    let loops = Loops::new(reader.ctx, piece.axes.len(), &[piece]);
    let ranges: Vec<RangeSpec> = (piece.axes.iter().enumerate())
        .map(|(d, a)| {
            let size = |s: &String| (reader.set_size)(s);
            match &piece.sets[d] {
                Some(set) if a.axis == Axis::dense(1, size(set).unwrap_or(0)) => whole_set(set),
                _ if a.axis.step == 1 => RangeSpec::Interval([a.axis.lo, a.axis.hi]),
                _ => RangeSpec::Strided([a.axis.lo, a.axis.step, a.axis.hi]),
            }
        })
        .collect();
    let value = reader.value(name, piece, &loops)?;
    let mut derivative = match &eq.lhs {
        Expr::Operator(l) => l.expr.as_deref().cloned(),
        _ => None,
    }
    .expect("an indexed derivative has a body");
    let mut target = &mut derivative;
    while let Some(node) = target.node_mut() {
        if node.op == "index" {
            let cell = (0..piece.axes.len()).map(|d| loops.cell(d));
            node.args.splice(1.., cell);
            break;
        }
        target = &mut node.args[0];
    }
    Ok(Equation {
        lhs: cell_faq(derivative, &loops, ranges.iter().cloned()),
        rhs: cell_faq(value, &loops, ranges.iter().cloned()),
        ..eq.clone()
    })
}
