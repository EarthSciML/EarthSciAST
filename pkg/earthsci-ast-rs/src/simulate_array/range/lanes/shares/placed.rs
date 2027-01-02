//! A lane's contributions to an array total (API_SPEC §5.8, "Shares of a
//! total"): the array states that do not fit the lanes.
//!
//! Such a state's rule says what element `o` of it is, with `o` the loops of
//! the rule. The walk here goes down through sums, factors, `makearray`
//! regions and array `faq`s to the terms that are totals over the lane sets
//! none of the loops in `o` runs over. In each term every loop in `o` is then
//! fixed, the lane's own index along a lane set, or free, and the term is one
//! rule over the lane sets and its free loops: an ordinary state of the lanes.

use super::{Totals, share_sym};
use crate::region_cover::{Axis, BoxIndex};
use crate::simulate_array::range::SharePosition;
use crate::simulate_array::range::lanes::{array_rank, is_zero, lane_faq_fields_ok, op_node, sums};
use crate::simulate_array::{AlgebraicRule, RhsRule, VarShape};
use crate::types::{Expr, ExpressionNode, RangeSpec, region_bounds, region_value_cover};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The loop of a contribution's rule along its free position `k`.
pub(super) fn free_sym(k: usize) -> String {
    format!("__share_axis_{k}")
}

/// One list of positions of a state, with what a lane contributes there.
pub(in crate::simulate_array::range) struct Placed {
    pub positions: Vec<SharePosition>,
    /// The index set and extent of each free position.
    pub free: Vec<(Option<String>, i64)>,
    pub body: Expr,
}

/// A loop or literal plus a constant: what a subscript is.
#[derive(Clone, Copy)]
enum At {
    Fixed(i64),
    Root(usize, i64),
}

impl At {
    fn plus(self, c: i64) -> At {
        match self {
            At::Fixed(k) => At::Fixed(k + c),
            At::Root(r, k) => At::Root(r, k + c),
        }
    }
}

/// A loop of the state's rule: the elements it still takes, and the index sets
/// of the axes it subscripts.
#[derive(Clone)]
struct Root {
    lo: i64,
    hi: i64,
    reads: BTreeSet<String>,
}

/// Where the walk is: the loops, and what each name in scope stands for.
#[derive(Clone)]
struct Scope<'a> {
    roots: Vec<Root>,
    names: BTreeMap<String, At>,
    /// The state's axes.
    axes: &'a [(At, Option<String>)],
    depth: usize,
}

impl Scope<'_> {
    /// Keep only the elements with `lo <= at <= hi`; false when there is none.
    fn keep(&mut self, at: At, lo: i64, hi: i64) -> bool {
        match at {
            At::Fixed(k) => (lo..=hi).contains(&k),
            At::Root(r, c) => {
                let root = &mut self.roots[r];
                root.lo = root.lo.max(lo - c);
                root.hi = root.hi.min(hi - c);
                root.lo <= root.hi
            }
        }
    }

    fn range(&self, at: At) -> (i64, i64) {
        match at {
            At::Fixed(k) => (k, k),
            At::Root(r, c) => (self.roots[r].lo + c, self.roots[r].hi + c),
        }
    }

    /// What the subscript `e` is, when it is a loop or a literal plus a
    /// constant.
    fn at(&self, e: &Expr) -> Option<At> {
        match e {
            Expr::Integer(k) => Some(At::Fixed(*k)),
            Expr::Number(x) if x.fract() == 0.0 => Some(At::Fixed(*x as i64)),
            Expr::Variable(x) => self.names.get(x).copied(),
            Expr::Operator(n) if n.args.len() == 2 && (n.op == "+" || n.op == "-") => {
                match (self.at(&n.args[0])?, self.at(&n.args[1])?) {
                    (a, At::Fixed(k)) => Some(a.plus(if n.op == "+" { k } else { -k })),
                    (At::Fixed(k), b) if n.op == "+" => Some(b.plus(k)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Record that the names in `e` subscript the axes they do.
    fn note(&mut self, totals: &Totals, e: &Expr) {
        let mut out = HashMap::new();
        totals.subscript_sets(e, &mut out, false);
        for (name, sets) in out {
            if let Some(At::Root(r, _)) = self.names.get(name) {
                let reads = &mut self.roots[*r].reads;
                reads.extend(sets.into_iter().map(str::to_string));
            }
        }
    }
}

/// A term of the rule, with what each loop is in it.
struct Piece {
    placed: Placed,
    roots: Vec<Expr>,
}

/// `e + c`, one sum where `e` is one already.
fn plus(e: Expr, c: i64) -> Expr {
    if let Expr::Operator(n) = &e
        && n.op == "+"
        && let [x, Expr::Integer(k)] = n.args.as_slice()
    {
        return plus(x.clone(), k + c);
    }
    match (e, c) {
        (e, 0) => e,
        (Expr::Integer(k), c) => Expr::Integer(k + c),
        (e, c) => op_node("+", vec![e, Expr::Integer(c)]),
    }
}

/// `e` with every name in scope replaced by what it is in a piece.
fn put(e: &Expr, scope: &Scope, roots: &[Expr]) -> Result<Expr, String> {
    let by: HashMap<String, Expr> = (scope.names.iter())
        .map(|(name, at)| {
            let to = match *at {
                At::Fixed(k) => Expr::Integer(k),
                At::Root(r, c) => plus(roots[r].clone(), c),
            };
            (name.clone(), to)
        })
        .collect();
    crate::substitute::substitute_shared(e, &by)
        .ok_or_else(|| "a range depends on a position that is no loop of its own".to_string())
}

/// The operator `n` with the operands `args`.
fn with_args(n: &ExpressionNode, args: Vec<Expr>) -> Expr {
    let mut out = n.clone();
    out.args = args;
    Expr::operator(out)
}

type Pieces = Result<Vec<Piece>, String>;

// A point or adjacent pair is completely described by its two corners.
// Record the first later writer at each, including zero writes. A narrowed
// read may only see one corner.
fn cell_hits(
    boxes: &[Vec<[i64; 2]>],
    order: impl DoubleEndedIterator<Item = usize> + Clone,
) -> (Vec<[usize; 2]>, Vec<usize>) {
    let mut wide = Vec::new();
    for k in order.clone() {
        let mut spans = boxes[k].iter().filter(|[lo, hi]| lo != hi);
        if let Some(&[lo, hi]) = spans.next()
            && (lo.abs_diff(hi) > 1 || spans.next().is_some())
        {
            wide.push(k);
        }
    }
    let mut seen = HashMap::new();
    let mut hits = vec![[boxes.len(); 2]; boxes.len()];
    let mut remaining = wide.len();
    for k in order.rev() {
        if remaining > 0 && wide[remaining - 1] == k {
            remaining -= 1;
            continue;
        }
        for d in 0..2 {
            let corner: Vec<_> = boxes[k].iter().map(|b| b[d]).collect();
            hits[k][d] = seen.insert(corner, k).unwrap_or(boxes.len());
            if d == 0 && boxes[k].iter().all(|[lo, hi]| lo == hi) {
                hits[k][1] = hits[k][0];
                break;
            }
        }
    }
    (hits, wide)
}

impl Totals<'_> {
    /// The contributions of a lane to the array state `state`, of shape `shape`
    /// over the index sets `axes`, whose rules are `rules`.
    pub(super) fn placed(
        &mut self,
        rules: &[&RhsRule],
        shape: &VarShape,
        axes: &[Option<String>],
    ) -> Result<Vec<Placed>, String> {
        let mut out: Vec<Placed> = Vec::new();
        for rule in rules {
            let (positions, loops, body) = element_rule(rule, shape)?;
            let ends: Vec<(At, Option<String>)> = positions
                .into_iter()
                .enumerate()
                .map(|(d, at)| (at, axes.get(d).cloned().flatten()))
                .collect();
            let mut scope = Scope {
                roots: Vec::new(),
                names: BTreeMap::new(),
                axes: &ends,
                depth: 0,
            };
            for (k, (name, (lo, hi))) in loops.into_iter().enumerate() {
                let reads = (ends.iter())
                    .filter(|(at, _)| matches!(at, At::Root(r, _) if *r == k))
                    .filter_map(|(_, set)| set.clone())
                    .collect();
                scope.roots.push(Root { lo, hi, reads });
                scope.names.insert(name, At::Root(k, 0));
            }
            for piece in self.pieces(&body, &scope)? {
                let new = piece.placed;
                match (out.iter_mut()).find(|p| {
                    p.positions == new.positions && p.free.len() == new.free.len() && {
                        (p.free.iter()).zip(&new.free).all(|(a, b)| a.1 == b.1)
                    }
                }) {
                    Some(p) => p.body = op_node("+", vec![p.body.clone(), new.body]),
                    None => out.push(new),
                }
            }
        }
        let own: Vec<String> = self.sets.iter().map(|s| share_sym(s)).collect();
        let own: HashSet<&str> = own.iter().map(String::as_str).collect();
        for p in &out {
            // Again here: a factor or a condition outside a term is no part of its
            // piece.
            if !p.free.is_empty() && chosen_by_cell(&p.body, &own) {
                return Err(CHOSEN_BY_CELL.into());
            }
            for (d, at) in p.positions.iter().enumerate() {
                let (lo, hi) = self.reach(at, p, d);
                let first = shape.origin[d];
                let last = first + shape.shape[d] as i64 - 1;
                if lo < first || hi > last {
                    return Err(format!(
                        "a term reaches the elements {lo}..{hi} of axis {} of {last}",
                        d + 1
                    ));
                }
            }
        }
        Ok(out)
    }

    /// The elements of axis `d` the position `at` takes over the cells.
    fn reach(&self, at: &SharePosition, p: &Placed, d: usize) -> (i64, i64) {
        match *at {
            SharePosition::Fixed(k) => (k, k),
            SharePosition::Cell { set, offset } => {
                (1 + offset, self.sizes[&self.sets[set]] + offset)
            }
            SharePosition::Free { offset } => {
                let before = p.positions[..d].iter();
                let k = before
                    .filter(|q| matches!(q, SharePosition::Free { .. }))
                    .count();
                (1 + offset, p.free[k].1 + offset)
            }
        }
    }

    fn pieces(&mut self, e: &Expr, scope: &Scope) -> Pieces {
        if is_zero(e) {
            return Ok(Vec::new());
        }
        if scope.depth > 64 {
            return Err("it is nested too deeply".to_string());
        }
        let Expr::Operator(n) = e else {
            return self.leaf(e, scope);
        };
        if !self.divides(e) {
            return self.leaf(e, scope);
        }
        match self.parts(n, scope) {
            Ok(pieces) => Ok(pieces),
            // A term at the lane's own cell needs no total in it.
            Err(why) => match self.own(e, scope) {
                Some(piece) => piece.map(|p| vec![p]),
                None => Err(why),
            },
        }
    }

    /// Whether `e` has a part that can be a term of its own: an array read at
    /// the element, or a total.
    fn divides(&self, e: &Expr) -> bool {
        match e {
            Expr::Variable(x) => self.scalars.contains_key(x.as_str()) && self.by_cell.contains(x),
            Expr::Operator(n) => match n.op.as_str() {
                "+" | "-" | "*" | "/" | "ifelse" => n.args.iter().any(|a| self.divides(a)),
                "index" => match &n.args[0] {
                    Expr::Variable(x) => self.array_definition(x).is_some(),
                    _ => true,
                },
                _ => crate::faq::is_faq_op(&n.op),
            },
            _ => false,
        }
    }

    /// The definition of the array observed `x`, when `x` does not run over
    /// every lane set: no lane can hold it.
    fn array_definition(&self, x: &str) -> Option<&AlgebraicRule> {
        let over = self.axes.get(x);
        let whole =
            (self.sets.iter()).all(|s| over.is_some_and(|a| a.iter().flatten().any(|o| o == s)));
        if whole {
            return None;
        }
        self.arrays.get(x).copied()
    }

    fn parts(&mut self, n: &ExpressionNode, scope: &Scope) -> Pieces {
        let zero = || Expr::Number(0.0);
        match n.op.as_str() {
            "+" | "-" => {
                let parts = (n.args.iter())
                    .map(|a| self.pieces(a, scope))
                    .collect::<Result<Vec<_>, _>>()?;
                let unary = n.args.len() == 1;
                Ok(join(n, parts, &|k, x| {
                    if n.op == "-" && (unary || k > 0) {
                        op_node("-", vec![x])
                    } else {
                        x
                    }
                }))
            }
            "*" => {
                let own: Vec<usize> = (0..n.args.len())
                    .filter(|&k| !self.uniform(&n.args[k]))
                    .collect();
                if own.len() > 1 {
                    return Err("more than one factor of a product depends on the cells".into());
                }
                let mut why = "no factor of a product is a total".to_string();
                let tried = if own.is_empty() {
                    (0..n.args.len()).collect()
                } else {
                    own
                };
                for k in tried {
                    match self.within(n, &[k], scope) {
                        Ok(pieces) => return Ok(pieces),
                        Err(e) => why = e,
                    }
                }
                Err(why)
            }
            "/" if n.args.len() == 2 => {
                if !self.uniform(&n.args[1]) {
                    return Err("a divisor depends on the cells".to_string());
                }
                self.within(n, &[0], scope)
            }
            "ifelse" if n.args.len() == 3 => {
                if !self.uniform(&n.args[0]) {
                    return Err("a condition depends on the cells".to_string());
                }
                let mut scope = scope.clone();
                scope.note(self, &n.args[0]);
                let parts = vec![
                    Vec::new(),
                    self.pieces(&n.args[1], &scope)?,
                    self.pieces(&n.args[2], &scope)?,
                ];
                let mut wrapped = Vec::new();
                for (k, part) in parts.into_iter().enumerate() {
                    for mut p in part {
                        let when = put(&n.args[0], &scope, &p.roots)?;
                        let body = std::mem::replace(&mut p.placed.body, zero());
                        let args = if k == 1 {
                            vec![when, body, zero()]
                        } else {
                            vec![when, zero(), body]
                        };
                        p.placed.body = op_node("ifelse", args);
                        wrapped.push(p);
                    }
                }
                Ok(wrapped)
            }
            "index" => {
                let at = (n.args[1..].iter())
                    .map(|s| scope.at(s))
                    .collect::<Option<Vec<_>>>()
                    .ok_or("an array is read at a computed position")?;
                match &n.args[0] {
                    Expr::Variable(x) if self.array_definition(x).is_some() => {
                        self.defined(x, &at, scope)
                    }
                    Expr::Variable(_) => self.leaf(&Expr::operator(n.clone()), scope),
                    a => self.element(a, &at, scope, false),
                }
            }
            op if crate::faq::is_faq_op(op) => self.leaf(&Expr::operator(n.clone()), scope),
            op => Err(format!("`{op}` of totals is not a total")),
        }
    }

    /// The pieces of the operand `of[0]` of `n`, each inside `n`.
    fn within(&mut self, n: &ExpressionNode, of: &[usize; 1], scope: &Scope) -> Pieces {
        let k = of[0];
        let mut scope = scope.clone();
        for (j, a) in n.args.iter().enumerate() {
            if j != k {
                scope.note(self, a);
            }
        }
        let mut pieces = self.pieces(&n.args[k], &scope)?;
        for p in &mut pieces {
            let mut args = Vec::with_capacity(n.args.len());
            for (j, a) in n.args.iter().enumerate() {
                args.push(if j == k {
                    p.placed.body.clone()
                } else {
                    put(a, &scope, &p.roots)?
                });
            }
            p.placed.body = with_args(n, args);
        }
        Ok(pieces)
    }

    /// The pieces of the array observed `x` at `at`.
    fn defined(&mut self, x: &str, at: &[At], scope: &Scope) -> Pieces {
        let rule = self.array_definition(x).expect("a definition");
        let inside = |why| format!("in `{x}`, {why}");
        let mut scope = scope.clone();
        scope.depth += 1;
        scope.names.clear();
        match rule {
            AlgebraicRule::ArrayLoop {
                output_idx_names,
                output_ranges,
                body,
                ..
            } => {
                if output_idx_names.len() != at.len() {
                    return Err(inside("it is read at the wrong rank".to_string()));
                }
                for ((name, &(lo, hi)), &at) in output_idx_names.iter().zip(output_ranges).zip(at) {
                    if !scope.keep(at, lo, hi) {
                        return Ok(Vec::new());
                    }
                    scope.names.insert(name.clone(), at);
                }
                let body = std::sync::Arc::clone(body);
                self.pieces(&body, &scope).map_err(inside)
            }
            AlgebraicRule::Scalar { body, .. } => {
                let body = std::sync::Arc::clone(body);
                self.element(&body, at, &scope, false).map_err(inside)
            }
            AlgebraicRule::Recurrence { .. } => Err(inside("a recurrence is not a total".into())),
        }
    }

    /// The pieces of the array `a` at the position `at`. `placed`: `a` fills a
    /// region in order, whatever its own ranges start from.
    fn element(&mut self, a: &Expr, at: &[At], scope: &Scope, placed: bool) -> Pieces {
        if is_zero(a) {
            return Ok(Vec::new());
        }
        let wrong = || "an array is read at the wrong rank".to_string();
        let n = match a {
            Expr::Operator(n) => n,
            Expr::Variable(x) if self.array_definition(x).is_some() => {
                return self.defined(x, at, scope);
            }
            _ => return self.read(a, at, scope),
        };
        if crate::faq::is_faq_op(&n.op) {
            let outs = n.output_idx.as_deref().unwrap_or_default();
            if outs.len() != at.len() {
                return Err(wrong());
            }
            if !lane_faq_fields_ok(n) {
                return Err(format!("an array {}", super::LANE_FAQ_FIELDS_REFUSAL));
            }
            let body = n.expr.as_deref().ok_or("an array has no body")?;
            let mut rest = n.ranges.clone().unwrap_or_default();
            let mut scope = scope.clone();
            scope.depth += 1;
            // The loops of `a` hide the names around it.
            scope.names.retain(|name, _| !rest.contains_key(name));
            for (o, &at) in outs.iter().zip(at) {
                let Some(range) = rest.remove(o) else {
                    if !scope.keep(at, 1, 1) {
                        return Ok(Vec::new());
                    }
                    continue;
                };
                let (lo, hi) = match &range {
                    RangeSpec::Interval([lo, hi]) => (*lo, *hi),
                    RangeSpec::IndexSetRef { from, of: None } => {
                        if let At::Root(r, _) = at {
                            scope.roots[r].reads.insert(from.clone());
                        }
                        (1, self.sizes.get(from).copied().unwrap_or(0))
                    }
                    _ => return Err(format!("the loop `{o}` has no constant range")),
                };
                if lo != 1 && !placed {
                    return Err(format!("an array whose loop `{o}` starts at {lo} is read"));
                }
                if !scope.keep(at, 1, hi - lo + 1) {
                    return Ok(Vec::new());
                }
                scope.names.insert(o.clone(), at.plus(lo - 1));
            }
            let body = folded(body, rest, n);
            return self.pieces(&body, &scope);
        }
        if n.op == "makearray" {
            return self.regions(n, at, scope);
        }
        if !crate::op_registry::is_elementwise_node(n) {
            return Err(format!("`{}` of arrays is not a total", n.op));
        }
        // An elementwise operation: its element is that of its operands.
        let mut named: Option<&Vec<Option<String>>> = None;
        for x in n.args.iter() {
            if let Expr::Variable(x) = x
                && let Some(axes) = self.axes.get(x).filter(|a| !a.is_empty())
                && *named.get_or_insert(axes) != axes
            {
                return Err("an operation combines arrays over different axes".to_string());
            }
        }
        let mut scope = scope.clone();
        scope.depth += 1;
        let subs: Vec<Expr> = (at.iter().enumerate())
            .map(|(d, &at)| {
                let name = format!("__share_at_{}_{d}", scope.depth);
                scope.names.insert(name.clone(), at);
                Expr::Variable(name)
            })
            .collect();
        let args = (n.args.iter())
            .map(|x| match self.rank(x) {
                0 => Ok(x.clone()),
                r if r == at.len() => {
                    let args = std::iter::once(x.clone()).chain(subs.iter().cloned());
                    Ok(op_node("index", args.collect()))
                }
                _ => Err(wrong()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.pieces(&with_args(n, args), &scope)
    }

    /// The array `a`, a name that stays a read, at `at`.
    fn read(&mut self, a: &Expr, at: &[At], scope: &Scope) -> Pieces {
        if self.rank(a) != at.len() {
            return Err("an array is read at the wrong rank".to_string());
        }
        let mut scope = scope.clone();
        let mut args = vec![a.clone()];
        for (d, &at) in at.iter().enumerate() {
            let name = format!("__share_at_{}_{d}", scope.depth);
            scope.names.insert(name.clone(), at);
            args.push(Expr::Variable(name));
        }
        scope.depth += 1;
        self.leaf(&op_node("index", args), &scope)
    }

    fn rank(&self, e: &Expr) -> usize {
        match e {
            Expr::Variable(x) => self.axes.get(x).map_or(0, Vec::len),
            Expr::Operator(n) if crate::op_registry::is_elementwise_node(n) => {
                n.args.iter().map(|a| self.rank(a)).max().unwrap_or(0)
            }
            _ => array_rank(e, self.ops).unwrap_or(0),
        }
    }

    /// The pieces of the `makearray` `m` at `at`: those of every region whose
    /// value is not zero, where no later region replaces it.
    fn regions(&mut self, m: &ExpressionNode, at: &[At], scope: &Scope) -> Pieces {
        let values = m.values.as_deref().unwrap_or_default();
        let mut boxes = Vec::new();
        for region in m.regions.iter().flatten() {
            let bounds = (region.iter())
                .map(region_bounds)
                .collect::<Option<Vec<_>>>()
                .ok_or("a region bound is not a number")?;
            if bounds.len() != at.len() {
                return Err("an array is read at the wrong rank".to_string());
            }
            boxes.push(bounds);
        }
        let empty = |b: &[[i64; 2]]| b.iter().any(|[lo, hi]| hi < lo);
        let order: Vec<_> = (0..boxes.len())
            .filter(|&k| !empty(&boxes[k]))
            .skip_while(|&k| values.get(k).is_none_or(is_zero))
            .collect();
        let mut out = Vec::new();
        if order.is_empty() {
            return Ok(out);
        }
        let (hits, mut wide) = cell_hits(&boxes, order.iter().copied());
        // A single wide read can check later writes in one linear scan.
        // Repeated wide reads need the spatial index for those writes too.
        let mut reads = wide
            .iter()
            .copied()
            .filter(|&k| values.get(k).is_some_and(|v| !is_zero(v)));
        let scan = reads.next();
        let repeated = reads.next().is_some();
        if repeated {
            wide = order;
        }
        let index = (!wide.is_empty()).then(|| {
            #[cfg(test)]
            INDEXED.with(|n| n.set(n.get() + wide.len()));
            // Index the region number as one more axis so the first hit is
            // the first later writer, even when the read narrows a region.
            let indexed: Vec<Vec<Axis>> = boxes
                .iter()
                .enumerate()
                .map(|(k, b)| {
                    b.iter()
                        .map(|&[lo, hi]| Axis::dense(lo, hi))
                        .chain([Axis::dense(k as i64, k as i64)])
                        .collect()
                })
                .collect();
            let entries: Vec<_> = indexed.iter().map(Vec::as_slice).enumerate().collect();
            BoxIndex::build(&entries, &mut wide, 0)
        });
        'region: for (k, (bounds, value)) in boxes.iter().zip(values).enumerate() {
            if empty(bounds) || is_zero(value) {
                continue;
            }
            let mut inner = scope.clone();
            inner.depth += 1;
            if !(at.iter().zip(bounds)).all(|(&at, &[lo, hi])| inner.keep(at, lo, hi)) {
                continue;
            }
            if k + 1 < boxes.len() && (index.is_some() || hits[k] != [boxes.len(); 2]) {
                let query: Vec<_> = at
                    .iter()
                    .map(|&x| {
                        let (lo, hi) = inner.range(x);
                        Axis::dense(lo, hi)
                    })
                    .chain([Axis::dense(k as i64 + 1, boxes.len() as i64)])
                    .collect();
                let mut hit = boxes.len();
                if !repeated && scan == Some(k) {
                    hit = (k + 1..boxes.len())
                        .find(|&j| {
                            !empty(&boxes[j])
                                && query
                                    .iter()
                                    .zip(&boxes[j])
                                    .all(|(x, &[lo, hi])| lo <= x.hi && x.lo <= hi)
                        })
                        .unwrap_or(hit);
                } else {
                    for d in 0..2 {
                        if hits[k][d] < hit
                            && query
                                .iter()
                                .zip(bounds)
                                .all(|(x, b)| x.lo <= b[d] && b[d] <= x.hi)
                        {
                            hit = hits[k][d];
                        }
                    }
                    if let Some(index) = &index {
                        hit = index.first_before(&query, hit);
                    }
                }
                if let Some(later) = boxes.get(hit) {
                    if query
                        .iter()
                        .zip(later)
                        .all(|(x, &[lo, hi])| lo <= x.lo && x.hi <= hi)
                    {
                        continue 'region;
                    }
                    return Err("a later region of a makearray covers part of a total".to_string());
                }
            }
            let rank = self.rank(value);
            if rank == 0 {
                out.extend(self.pieces(value, &inner)?);
                continue;
            }
            let singleton: Vec<bool> = bounds.iter().map(|[lo, hi]| lo == hi).collect();
            let cover = region_value_cover(rank, &singleton)?;
            let inside: Vec<At> = (at.iter().zip(bounds).zip(&cover))
                .filter(|(_, covered)| **covered)
                .map(|((&at, [lo, _]), _)| at.plus(1 - lo))
                .collect();
            out.extend(self.element(value, &inside, &inner, true)?);
        }
        Ok(out)
    }

    /// `e` as one term whose lane sets are all loops of the state, or `None`
    /// where some lane set is not.
    fn own(&mut self, e: &Expr, scope: &Scope) -> Option<Result<Piece, String>> {
        let mut scope = scope.clone();
        scope.note(self, e);
        let (along, left) = self.along(&scope, true);
        left.is_empty().then(|| self.piece(e, &scope, &along, &[]))
    }

    /// The loop of the state that runs over each lane set, whole, and the lane
    /// sets left: a loop that subscripts an axis of the set, or, with
    /// `unnamed`, one of its length that subscripts none.
    fn along(&self, scope: &Scope, unnamed: bool) -> (HashMap<usize, usize>, Vec<String>) {
        let mut along: HashMap<usize, usize> = HashMap::new();
        for named in [true, false].into_iter().take(1 + usize::from(unnamed)) {
            for (s, set) in self.sets.iter().enumerate() {
                if along.values().any(|&x| x == s) {
                    continue;
                }
                let found = (scope.roots.iter().enumerate()).find(|(r, root)| {
                    !along.contains_key(r)
                        && root.hi - root.lo + 1 == self.sizes[set]
                        && if named {
                            root.reads.contains(set)
                        } else {
                            !root.reads.iter().any(|x| self.sizes.contains_key(x))
                        }
                });
                if let Some((r, _)) = found {
                    along.insert(r, s);
                }
            }
        }
        let left = (self.sets.iter().enumerate())
            .filter(|(s, _)| !along.values().any(|x| x == s))
            .map(|(_, set)| set.clone())
            .collect();
        (along, left)
    }

    fn leaf(&mut self, e: &Expr, scope: &Scope) -> Pieces {
        let mut scope = scope.clone();
        scope.note(self, e);
        let (along, left) = self.along(&scope, false);
        if left.is_empty() {
            return Ok(vec![self.piece(e, &scope, &along, &[])?]);
        }
        let why = match e {
            Expr::Operator(f)
                if crate::faq::is_faq_op(&f.op)
                    && f.output_idx.as_ref().is_none_or(|o| o.is_empty()) =>
            {
                match self.lane_loops(f, &left) {
                    Ok(loops) => {
                        let total = self.total_over(f, &left, loops.clone())?;
                        return Ok(vec![self.piece(&total, &scope, &along, &loops)?]);
                    }
                    Err(why) => why,
                }
            }
            Expr::Variable(x)
                if left.len() == self.sets.len() && self.scalars.contains_key(x.as_str()) =>
            {
                let share = self.share(e)?;
                return Ok(vec![self.piece(&share, &scope, &along, &[])?]);
            }
            _ => "a term is the same for every cell along a lane set, which no cell owns".into(),
        };
        // Loops that subscript nothing are told apart by their length alone.
        let (along, left) = self.along(&scope, true);
        if left.is_empty() {
            return Ok(vec![self.piece(e, &scope, &along, &[])?]);
        }
        if let Expr::Operator(f) = e
            && crate::faq::is_faq_op(&f.op)
            && let Ok(loops) = self.lane_loops(f, &left)
        {
            let total = self.total_over(f, &left, loops.clone())?;
            return Ok(vec![self.piece(&total, &scope, &along, &loops)?]);
        }
        Err(why)
    }

    /// The term `e`, whose loops along the lane sets are `along`.
    fn piece(
        &self,
        e: &Expr,
        scope: &Scope,
        along: &HashMap<usize, usize>,
        lane_loops: &[String],
    ) -> Result<Piece, String> {
        let mut roots = Vec::with_capacity(scope.roots.len());
        let mut free = Vec::new();
        let mut at = vec![SharePosition::Fixed(0); scope.roots.len()];
        // Free positions are numbered in the order of the state's axes.
        let mut order: Vec<usize> = (scope.axes.iter())
            .filter_map(|(a, _)| match a {
                At::Root(r, _) => Some(*r),
                At::Fixed(_) => None,
            })
            .collect();
        for r in 0..scope.roots.len() {
            if order.iter().filter(|&&x| x == r).count() != 1 {
                return Err("one loop is the position along two axes".to_string());
            }
        }
        roots.resize(scope.roots.len(), Expr::Integer(0));
        for r in order.drain(..) {
            let root = &scope.roots[r];
            let before = root.lo - 1;
            if let Some(&set) = along.get(&r) {
                roots[r] = plus(Expr::Variable(share_sym(&self.sets[set])), before);
                at[r] = SharePosition::Cell {
                    set,
                    offset: before,
                };
            } else if root.lo == root.hi {
                roots[r] = Expr::Integer(root.lo);
                at[r] = SharePosition::Fixed(root.lo);
            } else {
                if let Some(s) = root.reads.iter().find(|s| self.sets.contains(s)) {
                    return Err(format!(
                        "a position runs over the elements {}..{} along the lane set `{s}`, which \
                         is not the lane's own cell",
                        root.lo, root.hi
                    ));
                }
                roots[r] = plus(Expr::Variable(free_sym(free.len())), before);
                at[r] = SharePosition::Free { offset: before };
                let axis = scope
                    .axes
                    .iter()
                    .find(|(a, _)| matches!(a, At::Root(x, _) if *x == r));
                let set = axis.and_then(|(_, set)| set.clone());
                free.push((set, root.hi - root.lo + 1));
            }
        }
        let positions = (scope.axes.iter())
            .map(|(a, _)| match *a {
                At::Fixed(k) => SharePosition::Fixed(k),
                At::Root(r, c) => match at[r] {
                    SharePosition::Fixed(k) => SharePosition::Fixed(k + c),
                    SharePosition::Cell { set, offset } => SharePosition::Cell {
                        set,
                        offset: offset + c,
                    },
                    SharePosition::Free { offset } => SharePosition::Free { offset: offset + c },
                },
            })
            .collect();
        let body = put(e, scope, &roots)?;
        let mut cell: HashSet<&str> = HashSet::new();
        let syms: Vec<String> = self.sets.iter().map(|s| share_sym(s)).collect();
        cell.extend(syms.iter().map(String::as_str));
        cell.extend(lane_loops.iter().map(String::as_str));
        if !free.is_empty() && chosen_by_cell(&body, &cell) {
            return Err(CHOSEN_BY_CELL.into());
        }
        Ok(Piece {
            placed: Placed {
                positions,
                free,
                body,
            },
            roots,
        })
    }
}

const CHOSEN_BY_CELL: &str = "a position is chosen by comparing it with a value of the cell";

/// Whether `e` compares a free position for equality with something that
/// depends on a name in `cell`: a position read from data or from a table.
fn chosen_by_cell(e: &Expr, cell: &HashSet<&str>) -> bool {
    let Expr::Operator(n) = e else { return false };
    if n.op == "==" && n.args.len() == 2 {
        let names: Vec<HashSet<String>> = (n.args.iter())
            .map(crate::expression::free_variables)
            .map(|v| v.into_iter().collect())
            .collect();
        let free = |k: usize| names[k].iter().any(|x| x.starts_with("__share_axis_"));
        let own = |k: usize| names[k].iter().any(|x| cell.contains(x.as_str()));
        if (free(0) && own(1)) || (free(1) && own(0)) {
            return true;
        }
    }
    let mut found = false;
    n.for_each_child(&mut |c| found |= chosen_by_cell(c, cell));
    found
}

/// The pieces of the operands of the sum `n`. Where each operand has at most one
/// and all have the same positions, they stay one sum; otherwise `alone` gives
/// what operand `k` is by itself.
fn join(
    n: &ExpressionNode,
    parts: Vec<Vec<Piece>>,
    alone: &dyn Fn(usize, Expr) -> Expr,
) -> Vec<Piece> {
    let mut all = parts.iter().flatten();
    let same = all.next().is_some_and(|first| {
        all.all(|p| {
            p.placed.positions == first.placed.positions
                && p.roots == first.roots
                && p.placed.free == first.placed.free
        })
    });
    if same && parts.iter().all(|p| p.len() <= 1) {
        let mut one = None;
        let args = (parts.into_iter().flat_map(|mut p| [p.pop()]))
            .map(|p| match p {
                Some(p) => {
                    let body = p.placed.body.clone();
                    one.get_or_insert(p);
                    body
                }
                None => Expr::Number(0.0),
            })
            .collect();
        let mut one = one.expect("a piece");
        one.placed.body = with_args(n, args);
        return vec![one];
    }
    (parts.into_iter().enumerate())
        .flat_map(|(k, part)| part.into_iter().map(move |p| (k, p)))
        .map(|(k, mut p)| {
            p.placed.body = alone(k, p.placed.body);
            p
        })
        .collect()
}

/// `body` folded over the loops `rest` of the `faq` `n`, with its filter.
fn folded(body: &Expr, rest: HashMap<String, RangeSpec>, n: &ExpressionNode) -> Expr {
    if !rest.is_empty() {
        let mut f = n.clone();
        f.output_idx = Some(Vec::new());
        f.ranges = Some(rest);
        return Expr::operator(f);
    }
    match n.filter.as_deref() {
        Some(when) if sums(n.semiring.as_deref(), n.reduce.as_deref()) => op_node(
            "ifelse",
            vec![when.clone(), body.clone(), Expr::Number(0.0)],
        ),
        Some(_) => {
            let mut f = n.clone();
            f.output_idx = Some(Vec::new());
            f.ranges = Some(rest);
            Expr::operator(f)
        }
        None => body.clone(),
    }
}

type ElementRule = (Vec<At>, Vec<(String, (i64, i64))>, Expr);

/// The rule as "the element at these positions is this expression", with the
/// loops the positions are made of.
fn element_rule(rule: &RhsRule, shape: &VarShape) -> Result<ElementRule, String> {
    match rule {
        RhsRule::Scalar { slot, body } | RhsRule::IndexedScalar { slot, body } => {
            let mut left = slot - shape.flat_offset;
            let positions = (shape.shape.iter().zip(&shape.origin))
                .map(|(&n, &first)| {
                    let at = first + (left % n) as i64;
                    left /= n;
                    At::Fixed(at)
                })
                .collect();
            Ok((positions, Vec::new(), (**body).clone()))
        }
        RhsRule::ArrayLoop {
            output_idx_names,
            output_ranges,
            lhs_idx_exprs,
            body,
            contract_names,
            contract_dims,
            reduce,
            filter,
            overlap,
            ..
        } => {
            if !overlap.is_empty() {
                return Err("it uses an overlap join".to_string());
            }
            let loops: Vec<_> = (output_idx_names.iter().cloned())
                .zip(output_ranges.iter().copied())
                .collect();
            let scope = Scope {
                roots: Vec::new(),
                names: (loops.iter().enumerate())
                    .map(|(k, (name, _))| (name.clone(), At::Root(k, 0)))
                    .collect(),
                axes: &[],
                depth: 0,
            };
            let positions = (lhs_idx_exprs.iter())
                .map(|e| scope.at(e))
                .collect::<Option<Vec<_>>>()
                .ok_or("it writes elements at a computed position")?;
            let rest = (contract_names.iter().zip(contract_dims))
                .map(|(name, dim)| {
                    let (lo, hi) = dim
                        .static_bound()
                        .ok_or_else(|| format!("the loop `{name}` has no constant range"))?;
                    Ok((name.clone(), RangeSpec::Interval([lo, hi])))
                })
                .collect::<Result<_, String>>()?;
            use crate::faq::ReduceKind;
            let f = ExpressionNode {
                op: "faq".to_string(),
                expr: Some(body.clone()),
                filter: filter.clone(),
                reduce: match reduce {
                    ReduceKind::Sum => None,
                    ReduceKind::Product => Some("*".to_string()),
                    ReduceKind::Max => Some("max".to_string()),
                    ReduceKind::Min => Some("min".to_string()),
                    ReduceKind::Or | ReduceKind::And => {
                        return Err("a reduction is not a sum".to_string());
                    }
                },
                ..Default::default()
            };
            Ok((positions, loops, folded(body, rest, &f)))
        }
    }
}

#[test]
fn grid_writers_use_one_reverse_pass() {
    for side in [8, 64, 256] {
        let mut boxes: Vec<_> = (0..side * side)
            .map(|k| vec![[k % side; 2], [k / side; 2]])
            .collect();
        let visits = std::cell::Cell::new(0);
        let order = (0..boxes.len()).inspect(|_| visits.set(visits.get() + 1));
        assert_eq!(
            cell_hits(&boxes, order),
            (vec![[boxes.len(); 2]; boxes.len()], vec![])
        );
        assert_eq!(visits.get(), 2 * boxes.len());
        boxes.push(boxes[0].clone());
        let (hits, _) = cell_hits(&boxes, 0..boxes.len());
        assert_eq!(hits[0], [boxes.len() - 1; 2]);
        assert!(hits[1..].iter().all(|h| *h == [boxes.len(); 2]));
    }
}

#[cfg(test)]
thread_local! {
    static INDEXED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn grid_regions_skip_zero_background() {
    use crate::types::RegionBound::Int;
    let mut totals = Totals {
        by_cell: Default::default(),
        scalars: Default::default(),
        arrays: Default::default(),
        ops: &Default::default(),
        varying: Default::default(),
        shared: Default::default(),
        axes: &Default::default(),
        sets: &[],
        sizes: &Default::default(),
    };
    let scope = Scope {
        roots: vec![],
        names: Default::default(),
        axes: &[],
        depth: 0,
    };
    for n in [64, 4096, 65536] {
        for width in [1, 2] {
            let mut regions = vec![vec![[Int(1), Int(n)]]];
            let mut values = vec![Expr::Integer(0)];
            for i in (1..=n).step_by(width) {
                regions.push(vec![[Int(i), Int(i + width as i64 - 1)]]);
                values.push(Expr::Integer(1));
            }
            let m = ExpressionNode {
                op: "makearray".into(),
                regions: Some(regions),
                values: Some(values),
                ..Default::default()
            };
            INDEXED.set(0);
            let pieces = totals.regions(&m, &[At::Fixed(1)], &scope).unwrap();
            assert_eq!(pieces.len(), 1);
            assert_eq!(INDEXED.get(), 0);
        }
    }
}
