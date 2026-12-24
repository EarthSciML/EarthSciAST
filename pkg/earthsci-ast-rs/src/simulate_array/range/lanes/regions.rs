//! A `makearray` read whose region depends on the lane's cell (a region that
//! covers only part of a lane set, esm-spec §4.3.2): the value of the last
//! region that holds the cell, and 0 where none does. Each region is tested for
//! membership ([`Rewriter::region_chain`]).
//!
//! It also decides which reads by the lane's cell the gather program may make
//! ahead of the lane program ([`Rewriter::read_ahead`]): that program has no
//! condition, so it reads at cells that do not take the read, where a const
//! array read out of range must not raise.

use super::*;
use crate::types::RangeSpec;

/// The most region boxes a nested region scope is narrowed by.
const NESTED_BOXES_MAX: usize = 4096;

/// The most cells a subscript is evaluated at to prove a read in range.
const SUBSCRIPT_CELLS_MAX: usize = 1 << 16;

/// One region at whose cells a scope is evaluated.
#[derive(Clone, Default, Debug)]
pub(super) struct RegionBox {
    /// The cells it holds along a lane set (the whole set along any other).
    cells: Vec<(String, (i64, i64))>,
    /// What tests a lane's cell for the region.
    member: Vec<Expr>,
}

/// How a read by the lane's cell may be evaluated ahead of the lane program,
/// in the gather program, which has no condition: it reads every hoisted
/// input at every lane's cell.
pub(super) enum Ahead {
    /// As it is: in range at every cell, or evaluated at every cell the lane
    /// takes, where the whole domain raises too.
    AsIs,
    /// With each marked subscript held inside its axis (its extent): it stays
    /// in range at every cell that can take the value, and only there.
    Clamped(Vec<Option<i64>>),
    /// Not at all: not proven in range at every cell that can take it, or
    /// under a condition of the document. It runs where it stands, and raises
    /// only where it is taken.
    Never,
}

/// A region with its bounds known.
type Bounded<'a> = (Vec<[i64; 2]>, &'a Expr);

/// The regions of a `makearray` that hold a cell, with their bounds; an empty
/// one is dropped, its value never read.
fn known_regions<'a>(
    regions: &[Vec<[RegionBound; 2]>],
    values: &'a [Expr],
    rank: usize,
) -> Result<Vec<Bounded<'a>>, String> {
    let mut out = Vec::with_capacity(regions.len());
    for (region, value) in regions.iter().zip(values) {
        if region.len() != rank {
            return Err("reads a makearray at the wrong rank".into());
        }
        let mut bounds = Vec::with_capacity(region.len());
        for b in region {
            let Some(lh) = crate::types::region_bounds(b) else {
                return Err("holds a makearray with a symbolic region bound".into());
            };
            bounds.push(lh);
        }
        if !crate::types::region_is_empty(bounds.iter().copied()) {
            out.push((bounds, value));
        }
    }
    Ok(out)
}

/// The tests that `subs` is a cell of the region `bounds`.
fn member_tests(subs: &[Expr], bounds: &[[i64; 2]]) -> Vec<Expr> {
    let mut tests = Vec::new();
    for (s, &[lo, hi]) in subs.iter().zip(bounds) {
        if lo == hi {
            tests.push(op_node("==", vec![s.clone(), Expr::Integer(lo)]));
        } else {
            tests.push(op_node(">=", vec![s.clone(), Expr::Integer(lo)]));
            tests.push(op_node("<=", vec![s.clone(), Expr::Integer(hi)]));
        }
    }
    tests
}

fn all_of(mut tests: Vec<Expr>) -> Expr {
    if tests.len() == 1 {
        tests.pop().expect("one")
    } else {
        op_node("and", tests)
    }
}

/// The names the subscripts mention: a binder of one of them in a region value
/// would capture the subscript once it is substituted in.
fn subscript_names(subs: &[Expr]) -> HashSet<String> {
    subs.iter()
        .flat_map(|e| free_names(e, Binders::BODY))
        .collect()
}

/// What the value of a region is read against.
struct ValueRead<'a> {
    subs: &'a [Expr],
    sub_names: &'a HashSet<String>,
    lane_of: &'a [Option<String>],
    axes: &'a HashMap<String, Vec<Option<String>>>,
    sizes: &'a HashMap<String, i64>,
}

impl ValueRead<'_> {
    /// The value of the region `bounds` at the subscripts. A region value is a
    /// scalar expression (the same at every element) or an array `faq` whose
    /// output indices span either every dimension of its region or only its
    /// non-singleton ones, each over a unit stride range exactly as long as
    /// its region dimension; it is read at `sub − lo + start` on each
    /// dimension it spans. A `faq` value whose fields fail
    /// [`lane_faq_fields_ok`], one whose contraction runs over a set of an
    /// output index, and one whose contraction (or any nested binder) would
    /// capture a subscript are refused too. Anything else is an error, which
    /// the caller refuses.
    ///
    /// Inside a region one cell thick along a lane set (`lo == hi`), the
    /// lane's coordinate there is `lo`, so a read of a state or array observed
    /// at the literal `lo` on that axis is the read at the lane's own
    /// subscript, and is written so (the lane rewrite reads a state only at its
    /// lane's cell).
    fn value(&self, &(ref bounds, value): &Bounded) -> Result<Expr, String> {
        let int = |k: i64| Expr::Integer(k);
        let (subs, sub_names) = (self.subs, self.sub_names);
        let range_bounds = |r: &RangeSpec| match r {
            RangeSpec::Interval([lo, hi]) => Some((*lo, *hi)),
            RangeSpec::IndexSetRef { from, of: None } => self.sizes.get(from).map(|&n| (1, n)),
            _ => None,
        };
        let read = match value {
            Expr::Operator(f)
                if f.op == "faq" && f.output_idx.as_ref().is_some_and(|o| !o.is_empty()) =>
            {
                if !lane_faq_fields_ok(f) {
                    return Err(format!(
                        "holds a faq region value that {LANE_FAQ_FIELDS_REFUSAL}"
                    ));
                }
                if faq_reverse_window_axis(f).is_some() {
                    return Err("scalarizes a reverse-window filter".into());
                }
                let outs = f.output_idx.as_deref().unwrap_or_default();
                let dims: Vec<usize> = if outs.len() == bounds.len() {
                    (0..bounds.len()).collect()
                } else {
                    (0..bounds.len())
                        .filter(|&d| bounds[d][0] != bounds[d][1])
                        .collect()
                };
                if dims.len() != outs.len() {
                    return Err("holds a faq region value that does not fit its region".into());
                }
                // The value's element at the read: its body with each output
                // index renamed to the subscript, shifted onto the value's
                // own range (`sub - lo + start`). Each output range must be
                // exactly as long as its region dimension, so the shifted
                // subscript stays inside it.
                let ranges = f.ranges.clone().unwrap_or_default();
                let mut renames: HashMap<String, Expr> = HashMap::new();
                for (o, &d) in outs.iter().zip(&dims) {
                    let [lo, hi] = bounds[d];
                    let Some((start, end)) = ranges.get(o).and_then(range_bounds) else {
                        return Err(format!(
                            "holds a faq region value whose axis `{o}` does not run over a unit \
                             stride range"
                        ));
                    };
                    if end - start != hi - lo {
                        return Err(format!(
                            "holds a faq region value whose axis `{o}` does not run over its \
                             region {lo}..{hi}"
                        ));
                    }
                    let shift = start - lo;
                    renames.insert(
                        o.clone(),
                        if shift == 0 {
                            subs[d].clone()
                        } else {
                            op_node("+", vec![subs[d].clone(), int(shift)])
                        },
                    );
                }
                let contracted: HashMap<String, RangeSpec> = ranges
                    .iter()
                    .filter(|(k, _)| !outs.contains(k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if contracted.keys().any(|k| sub_names.contains(k)) {
                    return Err("holds a faq region value whose contraction rebinds a \
                                subscript"
                        .into());
                }
                for r in contracted.values() {
                    let parents = match r {
                        RangeSpec::IndexSetRef { of: Some(of), .. }
                        | RangeSpec::RaggedDyn { of, .. } => of.as_slice(),
                        _ => &[],
                    };
                    if parents.iter().any(|p| outs.contains(p)) {
                        return Err("holds a faq region value whose contraction runs over a \
                                    set of one of its output indices"
                            .into());
                    }
                }
                let Some(body) = f.expr.as_deref() else {
                    return Err("holds a faq region value with no body".into());
                };
                let body = rename_free(body, &renames, sub_names)?;
                if contracted.is_empty() && f.filter.is_none() {
                    body
                } else {
                    let mut g = (**f).clone();
                    g.output_idx = None;
                    g.ranges = Some(contracted);
                    g.expr = Some(Box::new(body));
                    if let Some(fl) = f.filter.as_deref() {
                        g.filter = Some(Box::new(rename_free(fl, &renames, sub_names)?));
                    }
                    Expr::operator(g)
                }
            }
            Expr::Operator(f) if f.op == "faq" || f.op == "makearray" => {
                return Err("holds an array region value a lane cannot read".into());
            }
            _ => value.clone(),
        };
        // The lane sets this region is one cell thick along: (set, lo, sub).
        // Retargeted after the rename, so a subscript it writes in is not
        // renamed again.
        let thin: Vec<(&str, i64, &Expr)> = (0..subs.len())
            .filter_map(|d| {
                let set = self.lane_of[d].as_deref()?;
                (bounds[d][0] == bounds[d][1]).then_some((set, bounds[d][0], &subs[d]))
            })
            .collect();
        retarget_thin(&read, &thin, self.axes, &HashSet::new())
    }
}

impl Rewriter<'_> {
    /// `index(makearray(regions, values), subs…)` where a region covers part of
    /// a lane set (see the module). Positions are absolute, so a subscript is
    /// the element's coordinate.
    pub(super) fn region_read(
        &mut self,
        regions: &[Vec<[RegionBound; 2]>],
        values: &[Expr],
        subs: &[Expr],
        lane_of: &[Option<String>],
        sc: &LScope,
    ) -> RResult<Expr> {
        let refused_here = |rule: &str, why: String| refused(format!("lane: rule `{rule}` {why}"));
        let sub_names = subscript_names(subs);
        let reader = ValueRead {
            subs,
            sub_names: &sub_names,
            lane_of,
            axes: self.axes,
            sizes: self.sizes,
        };
        let regions = known_regions(regions, values, subs.len())
            .map_err(|why| refused_here(&self.rule, why))?;
        let mut reads = Vec::with_capacity(regions.len());
        for r in &regions {
            reads.push(
                reader
                    .value(r)
                    .map_err(|why| refused_here(&self.rule, why))?,
            );
        }
        let mut boxes = Vec::with_capacity(regions.len());
        for (bounds, _) in &regions {
            let mut b = RegionBox::default();
            for ((set, s), &[lo, hi]) in lane_of.iter().zip(subs).zip(bounds) {
                if let Some(set) = set {
                    b.cells.push((set.clone(), (lo, hi)));
                    if self.sizes.get(set).is_some_and(|&n| lo <= 1 && hi >= n) {
                        continue;
                    }
                    b.member.extend(member_tests(
                        &[lane_index(&cell_var(set), self.lane)],
                        &[[lo, hi]],
                    ));
                } else if sc.literal_index(s).is_some_and(|c| c < lo || c > hi) {
                    // No lane is in it.
                    b.cells.clear();
                    b.member = vec![Expr::Integer(0)];
                    break;
                }
            }
            boxes.push(b);
        }
        self.region_chain(&regions, &reads, &boxes, subs, sc)
    }

    /// The scope `sc` at the cells of the regions `inside`.
    fn in_regions(&self, sc: &LScope, inside: Vec<RegionBox>) -> LScope {
        let mut out = sc.clone();
        out.within = if sc.within.is_empty() {
            Arc::new(inside)
        } else if sc.within.len() * inside.len() <= NESTED_BOXES_MAX {
            let mut both = Vec::with_capacity(sc.within.len() * inside.len());
            for a in sc.within.iter() {
                for b in &inside {
                    let mut x = b.clone();
                    x.cells.extend(a.cells.iter().cloned());
                    x.member.extend(a.member.iter().cloned());
                    both.push(x);
                }
            }
            Arc::new(both)
        } else {
            // One box, of every cell: nothing is read ahead but what is in
            // range at them all.
            out.guarded = true;
            Arc::new(vec![RegionBox::default()])
        };
        out
    }

    /// `ifelse(in_k, value_k, …ifelse(in_1, value_1, 0))`: each region tested.
    fn region_chain(
        &mut self,
        regions: &[Bounded],
        reads: &[Expr],
        boxes: &[RegionBox],
        subs: &[Expr],
        sc: &LScope,
    ) -> RResult<Expr> {
        let mut parts = Vec::with_capacity(regions.len());
        for (((bounds, _), read), b) in regions.iter().zip(reads).zip(boxes).rev() {
            let cond = self.expr(&all_of(member_tests(subs, bounds)), sc)?;
            let inside = self.in_regions(sc, vec![b.clone()]);
            parts.push((cond, self.expr(read, &inside)?));
        }
        Ok(parts
            .into_iter()
            .rev()
            .fold(Expr::Number(0.0), |out, (cond, read)| {
                op_node("ifelse", vec![cond, read, out])
            }))
    }

    /// The extents of the array `base` where a lane may read it at a computed
    /// position. `None` for a lane array, which is read at the lane's own
    /// cell, for anything that is no named or literal array, and in an
    /// operator's body.
    fn data_extents(&self, base: &Expr, sc: &LScope) -> Option<Vec<i64>> {
        match base {
            Expr::Variable(v) => {
                if self.frame.is_some()
                    || self.lane_vars.contains(v)
                    || self.lane_scalars.contains(v)
                    || sc.is_loop(v)
                {
                    return None;
                }
                let sized = |s: &str| self.sizes.get(s).copied();
                if let Some(a) = self.axes.get(v).filter(|a| !a.is_empty()) {
                    return a.iter().map(|s| s.as_deref().and_then(sized)).collect();
                }
                let a = self.shapes.axes(v).filter(|a| !a.is_empty())?;
                a.iter().map(|s| sized(s)).collect()
            }
            _ => None,
        }
    }

    /// Whether the read `node` of the array `v`, one value per lane's cell in
    /// the scope `sc`, may be evaluated ahead of the lane program. Only a const
    /// array has reads that raise; any other gives 0 out of range.
    pub(super) fn read_ahead(&mut self, v: &str, subs: &[Expr], sc: &LScope) -> RResult<Ahead> {
        if !self.const_scope.is_const(v) || (!sc.guarded && sc.within.is_empty()) {
            return Ok(Ahead::AsIs);
        }
        let Some(dims) = self
            .data_extents(&Expr::Variable(v.to_string()), sc)
            .filter(|d| d.len() == subs.len())
        else {
            return Ok(Ahead::Never);
        };
        let raises = |d: usize| {
            dims[d] < 1
                || self.const_scope.boundary(v, d) == crate::simulate_array::BoundaryKind::Error
        };
        let everywhere = [RegionBox::default()];
        let clamps: Vec<Option<i64>> = (subs.iter().enumerate())
            .map(|(d, s)| {
                (raises(d) && !self.stays_inside(s, dims[d], &everywhere, sc)).then_some(dims[d])
            })
            .collect();
        if clamps.iter().all(Option::is_none) {
            return Ok(Ahead::AsIs);
        }
        if sc.within.is_empty() {
            return Ok(Ahead::Never);
        }
        let within = Arc::clone(&sc.within);
        if let [b] = &within[..]
            && !sc.guarded
            && b.member.is_empty()
        {
            // The whole domain evaluates it at every cell.
            return Ok(Ahead::AsIs);
        }
        for b in within.iter() {
            let one = std::slice::from_ref(b);
            let inside = (subs.iter().enumerate())
                .all(|(d, s)| clamps[d].is_none() || self.stays_inside(s, dims[d], one, sc));
            if inside {
                continue;
            }
            if sc.guarded {
                return Ok(Ahead::Never);
            }
            // The whole domain evaluates the region's value at each of its
            // cells, so it raises there: a read ahead of its own does.
            let mut args = vec![Expr::Variable(v.to_string())];
            for s in subs {
                args.push(self.expr(s, sc)?);
            }
            let mut check = op_node("index", args);
            if !b.member.is_empty() {
                let member = all_of(b.member.clone());
                check = op_node("ifelse", vec![member, check, Expr::Number(0.0)]);
            }
            if !self.checks.contains(&check) {
                self.checks.push(check);
            }
        }
        Ok(Ahead::Clamped(clamps))
    }

    /// Whether the subscript `s` is proven inside `1..=n` at every cell of the
    /// regions `within`: by the bounds of its form, or by its value at each
    /// cell.
    fn stays_inside(&self, s: &Expr, n: i64, within: &[RegionBox], sc: &LScope) -> bool {
        within.iter().all(|b| {
            let env = Cells { rw: self, sc, b };
            if env
                .bounds(s)
                .is_some_and(|(lo, hi)| (lo > hi) || (lo >= 1 && hi <= n))
            {
                return true;
            }
            env.each_inside(s, n)
        })
    }
}

/// The arguments of the array read `read`, each marked subscript held inside its
/// axis.
pub(super) fn clamped(read: &Expr, dims: &[Option<i64>]) -> Vec<Expr> {
    let Expr::Operator(n) = read else {
        unreachable!("an array read is an operator");
    };
    let mut args = n.args.clone();
    for (s, dim) in args[1..].iter_mut().zip(dims) {
        if let Some(dim) = dim {
            let at = std::mem::replace(s, Expr::Integer(0));
            let low = op_node("max", vec![at, Expr::Integer(1)]);
            *s = op_node("min", vec![low, Expr::Integer(*dim)]);
        }
    }
    args
}

/// The cells of one region, for the values a subscript takes there.
struct Cells<'r, 'a> {
    rw: &'r Rewriter<'a>,
    sc: &'r LScope,
    b: &'r RegionBox,
}

impl Cells<'_, '_> {
    /// The lane set whose cell `e` is.
    fn set_of(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Variable(x) => match self.sc.alias(x) {
                Some(a) => self.set_of(a),
                None => self.sc.lane_set(x).map(str::to_string),
            },
            // An alias's value is rewritten already.
            Expr::Operator(n) if n.op == "index" => match &n.args[0] {
                Expr::Variable(x) => x.strip_prefix("__cell_").map(str::to_string),
                _ => None,
            },
            _ => None,
        }
    }

    fn cells(&self, set: &str) -> Option<(i64, i64)> {
        let mut out = (1, *self.rw.sizes.get(set)?);
        for (s, (lo, hi)) in &self.b.cells {
            if s == set {
                out = (out.0.max(*lo), out.1.min(*hi));
            }
        }
        Some(out)
    }

    /// Integers that bound the subscript `e`, when its form gives them.
    fn bounds(&self, e: &Expr) -> Option<(i64, i64)> {
        if let Some(set) = self.set_of(e) {
            return self.cells(&set);
        }
        let n = match e {
            Expr::Integer(i) if i.unsigned_abs() < 1 << 40 => return Some((*i, *i)),
            Expr::Variable(x) => {
                return match self.sc.alias(x) {
                    Some(a) => self.bounds(a),
                    None => None,
                };
            }
            Expr::Operator(n) if !n.args.is_empty() => n,
            _ => return None,
        };
        if !matches!(n.op.as_str(), "+" | "-" | "min" | "max") {
            return None;
        }
        let mut parts = n.args.iter().map(|a| self.bounds(a));
        let first = parts.next()??;
        if n.op == "-" && n.args.len() == 1 {
            return Some((-first.1, -first.0));
        }
        parts.try_fold(first, |(lo, hi), p| {
            let (a, b) = p?;
            Some(match n.op.as_str() {
                "+" => (lo.checked_add(a)?, hi.checked_add(b)?),
                "-" => (lo.checked_sub(b)?, hi.checked_sub(a)?),
                "min" => (lo.min(a), hi.min(b)),
                _ => (lo.max(a), hi.max(b)),
            })
        })
    }

    /// Whether `e` is computed inside `1..=n` at each of the cells.
    fn each_inside(&self, e: &Expr, n: i64) -> bool {
        let mut sets = Vec::new();
        if !self.reads_only_cells(e, &mut sets) {
            return false;
        }
        let mut count = 1usize;
        let mut ranges = Vec::with_capacity(sets.len());
        for s in &sets {
            let Some((lo, hi)) = self.cells(s) else {
                return false;
            };
            if lo > hi {
                return true;
            }
            count = count.saturating_mul((hi - lo + 1) as usize);
            ranges.push((lo, hi));
        }
        if count > SUBSCRIPT_CELLS_MAX {
            return false;
        }
        let mut at: Vec<i64> = ranges.iter().map(|r| r.0).collect();
        loop {
            let inside = self
                .value(e, &sets, &at)
                .is_some_and(|x| (1.0..=n as f64).contains(&x) && x.fract() == 0.0);
            if !inside {
                return false;
            }
            let Some(d) = (0..at.len()).find(|&d| at[d] < ranges[d].1) else {
                return true;
            };
            at[d] += 1;
            for (x, r) in at.iter_mut().zip(&ranges).take(d) {
                *x = r.0;
            }
        }
    }

    /// Whether `e` is arithmetic over the lane's cell and numbers alone; the
    /// lane sets it reads go to `sets`.
    fn reads_only_cells(&self, e: &Expr, sets: &mut Vec<String>) -> bool {
        if let Some(set) = self.set_of(e) {
            if !sets.contains(&set) {
                sets.push(set);
            }
            return true;
        }
        match e {
            Expr::Integer(_) | Expr::Number(_) => true,
            Expr::Variable(x) => match self.sc.alias(x) {
                Some(a) => self.reads_only_cells(a, sets),
                None => false,
            },
            Expr::Operator(n) => {
                n.op != "index" && !n.args.is_empty() && {
                    n.args.iter().all(|a| self.reads_only_cells(a, sets))
                }
            }
        }
    }

    /// The value of `e` with the cell along `sets[d]` at `at[d]`.
    fn value(&self, e: &Expr, sets: &[String], at: &[i64]) -> Option<f64> {
        if let Some(set) = self.set_of(e) {
            let d = sets.iter().position(|s| *s == set)?;
            return Some(at[d] as f64);
        }
        let n = match e {
            Expr::Integer(i) => return Some(*i as f64),
            Expr::Number(x) => return Some(*x),
            Expr::Variable(x) => {
                return match self.sc.alias(x) {
                    Some(a) => self.value(a, sets, at),
                    None => None,
                };
            }
            Expr::Operator(n) => n,
        };
        let arg = |k: usize| self.value(&n.args[k], sets, at);
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        match (n.op.as_str(), n.args.len()) {
            ("ifelse", 3) => return arg(if arg(0)? != 0.0 { 1 } else { 2 }),
            ("-", 1) => return Some(-arg(0)?),
            ("floor", 1) => return Some(arg(0)?.floor()),
            ("ceil", 1) => return Some(arg(0)?.ceil()),
            ("abs", 1) => return Some(arg(0)?.abs()),
            ("not", 1) => return Some(flag(arg(0)? == 0.0)),
            ("+" | "*" | "min" | "max" | "and" | "or", _) => {}
            (_, 2) => {}
            _ => return None,
        }
        let mut acc = arg(0)?;
        if matches!(n.op.as_str(), "and" | "or") {
            acc = flag(acc != 0.0);
        }
        for k in 1..n.args.len() {
            let x = arg(k)?;
            acc = match n.op.as_str() {
                "+" => acc + x,
                "-" => acc - x,
                "*" => acc * x,
                "/" => acc / x,
                "min" => acc.min(x),
                "max" => acc.max(x),
                "and" => flag(acc != 0.0 && x != 0.0),
                "or" => flag(acc != 0.0 || x != 0.0),
                "==" => flag(acc == x),
                "!=" => flag(acc != x),
                "<" => flag(acc < x),
                "<=" => flag(acc <= x),
                ">" => flag(acc > x),
                ">=" => flag(acc >= x),
                _ => return None,
            };
        }
        Some(acc)
    }
}

/// `e` with every `index(v, …)` whose subscript on an axis of lane set `set`
/// is the literal `lo` of a `thin` entry read at that entry's subscript
/// instead ([`ValueRead::value`]). `bound` holds the names the binders
/// enclosing `e` bind; writing a subscript in under a binder of one of its
/// names would capture it, which is an error.
fn retarget_thin(
    e: &Expr,
    thin: &[(&str, i64, &Expr)],
    axes: &HashMap<String, Vec<Option<String>>>,
    bound: &HashSet<String>,
) -> Result<Expr, String> {
    if thin.is_empty() {
        return Ok(e.clone());
    }
    let Expr::Operator(n) = e else {
        return Ok(e.clone());
    };
    let mut inner = bound.clone();
    if let Some(r) = n.ranges.as_ref() {
        inner.extend(r.keys().cloned());
    }
    let mut err = None;
    let mut out = ExpressionNode::clone(n).map_children(&mut |c: &Expr| match retarget_thin(
        c, thin, axes, &inner,
    ) {
        Ok(x) => x,
        Err(m) => {
            err.get_or_insert(m);
            c.clone()
        }
    });
    if let Some(m) = err {
        return Err(m);
    }
    if out.op == "index"
        && let Some(Expr::Variable(v)) = out.args.first()
        && let Some(ax) = axes.get(v)
    {
        for (p, a) in ax.iter().enumerate() {
            let Some(set) = a.as_deref() else { continue };
            let Some(arg) = out.args.get_mut(p + 1) else {
                continue;
            };
            let Some((_, _, sub)) = thin
                .iter()
                .find(|(s, lo, _)| *s == set && matches!(arg, Expr::Integer(k) if k == lo))
            else {
                continue;
            };
            if crate::binders::free_names(sub, crate::binders::Binders::BODY)
                .iter()
                .any(|x| bound.contains(x))
            {
                return Err(
                    "holds a region value whose binder would capture a lane subscript".into(),
                );
            }
            *arg = (*sub).clone();
        }
    }
    Ok(Expr::operator(out))
}

/// `e` with each free variable of `renames` replaced, capture-avoiding: a
/// nested binder of a renamed name shadows it below, and one that binds a
/// name `free` (the replacements' own names) where a renamed name is free
/// would capture it, which is an error.
fn rename_free(
    e: &Expr,
    renames: &HashMap<String, Expr>,
    free: &HashSet<String>,
) -> Result<Expr, String> {
    match e {
        Expr::Variable(v) => Ok(renames.get(v).cloned().unwrap_or_else(|| e.clone())),
        Expr::Operator(n) => {
            let bound: Vec<String> = n
                .ranges
                .as_ref()
                .map(|r| r.keys().cloned().collect())
                .unwrap_or_default();
            let active: HashMap<String, Expr> = renames
                .iter()
                .filter(|(k, _)| !bound.contains(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if active.is_empty() {
                return Ok(e.clone());
            }
            if !bound.is_empty() && bound.iter().any(|b| free.contains(b)) {
                let names = crate::binders::free_names(e, crate::binders::Binders::BODY);
                if active.keys().any(|k| names.contains(k)) {
                    return Err(
                        "holds a region value whose nested binder would capture a subscript".into(),
                    );
                }
            }
            let mut err = None;
            let out = n.map_children(&mut |c: &Expr| match rename_free(c, &active, free) {
                Ok(x) => x,
                Err(m) => {
                    err.get_or_insert(m);
                    c.clone()
                }
            });
            match err {
                Some(m) => Err(m),
                None => Ok(Expr::operator(out)),
            }
        }
        _ => Ok(e.clone()),
    }
}

/// The chain of region tests and values [`Rewriter::region_chain`] rewrites.
#[cfg(test)]
pub(super) fn membership(
    regions: &[Vec<[RegionBound; 2]>],
    values: &[Expr],
    subs: &[Expr],
    lane_of: &[Option<String>],
    axes: &HashMap<String, Vec<Option<String>>>,
    sizes: &HashMap<String, i64>,
) -> Result<Expr, String> {
    let sub_names = subscript_names(subs);
    let reader = ValueRead {
        subs,
        sub_names: &sub_names,
        lane_of,
        axes,
        sizes,
    };
    let mut out = Expr::Number(0.0);
    for r in &known_regions(regions, values, subs.len())? {
        let read = reader.value(r)?;
        out = op_node("ifelse", vec![all_of(member_tests(subs, &r.0)), read, out]);
    }
    Ok(out)
}
