//! Shares of a total (API_SPEC §5.8, "Shares of a total"): the 0-d states of
//! an operator whose lanes are over index sets.
//!
//! A 0-d state whose rule is a total over the lane sets has one term per cell.
//! Its rule becomes the same expression with each total read, as an array over
//! the lane sets, at the lane's cell: `faq{[], i, j; e}` becomes
//! `index(faq{[i, j], i, j; e}, lon, lat)`. The rewrite of every other rule
//! then applies to it unchanged, and refuses what reads another cell. This
//! module decides which rules are such totals. [`placed`] does the same for the
//! array states that do not fit the lanes.

use super::{
    LANE_FAQ_FIELDS_REFUSAL, is_zero, lane_faq_fields_ok, observed_var, op_node, reached,
    reads_carried, rhs_exprs, sums, writes_zero,
};
use crate::binders::Binders;
use crate::simulate::SimulateError;
use crate::simulate_array::range::{ProgramModel, RhsProgram, range_error, select};
use crate::simulate_array::{AlgebraicRule, RhsRule, VarShape};
use crate::types::{Expr, ExpressionNode, RangeSpec};
use indexmap::IndexMap;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

mod placed;
pub(in crate::simulate_array::range) use placed::Placed;

/// The symbol a share's rule reads a total at, along the lane set `set`.
pub(super) fn share_sym(set: &str) -> String {
    format!("__share_{set}")
}

/// The 0-d states a lane holds as one value each.
pub(super) struct ScalarStates {
    /// The model whose totals are written at the lane's cell.
    pub model: ProgramModel,
    pub observed_shares: Vec<String>,
    /// The states whose `du` is the lane's share of a total.
    pub shares: HashSet<String>,
    /// The states some rule reads whose own rows are zero and that lack a lane
    /// set.
    pub read: HashSet<String>,
    /// The array states that do not fit the lanes, each with the states that
    /// hold a lane's contributions to it in `model`, in order.
    pub placed: BTreeMap<String, Vec<(String, Placed)>>,
}

/// The name of the state that holds the contributions of block `k` of `state`.
fn placed_name(state: &str, k: usize) -> String {
    format!("__share_{k}_of_{state}")
}

/// The state whose contributions `name` holds, or `name` itself.
pub(super) fn state_of(name: &str) -> &str {
    (name.strip_prefix("__share_"))
        .and_then(|rest| rest.split_once("_of_"))
        .map_or(name, |(_, state)| state)
}

/// The 0-d states of `prog` for lanes over the non-empty `sets`, or
/// `range_box_invalid` naming the first state whose rule is neither zero nor
/// a total over the lane sets. An array state that is not in `fits` and whose
/// rows are not zero is held as contributions, or is such an error too.
pub(super) fn scalar_states(
    prog: &RhsProgram,
    compiled: &ProgramModel,
    axes: &HashMap<String, Vec<Option<String>>>,
    sets: &[String],
    sizes: &HashMap<String, i64>,
    fits: &dyn Fn(&str) -> bool,
    cells: bool,
) -> Result<ScalarStates, SimulateError> {
    let arrays: HashSet<String> = (compiled.var_shapes.iter())
        .filter(|(_, v)| !v.shape.is_empty())
        .map(|(name, _)| name.clone())
        .collect();
    let mut by_cell: HashSet<String> = reads_carried(compiled, &arrays).into_keys().collect();
    by_cell.extend(arrays);
    let mut varying = super::lane_dependent(compiled);
    varying.extend(compiled.var_shapes.keys().cloned());
    varying.insert("t".to_string());
    let mut totals = Totals {
        varying,
        by_cell,
        scalars: (compiled.observed_rules.iter())
            .filter_map(|r| match r {
                AlgebraicRule::Scalar { var, body, .. }
                    if axes.get(var).is_none_or(Vec::is_empty) =>
                {
                    Some((var.as_str(), &**body))
                }
                _ => None,
            })
            .collect(),
        arrays: (compiled.observed_rules.iter())
            .map(|r| (observed_var(r), r))
            .filter(|(var, _)| axes.get(*var).is_some_and(|a| !a.is_empty()))
            .collect(),
        ops: &compiled.operators,
        shared: HashMap::new(),
        axes,
        sets,
        sizes,
    };
    for rule in &compiled.observed_rules {
        if !totals.uniform(super::rule_body(rule)) {
            totals.by_cell.insert(observed_var(rule).to_string());
        }
    }
    let scalar = |name: &str| compiled.var_shapes[name].shape.is_empty();
    let mut shares = HashSet::new();
    let mut placed: BTreeMap<String, Vec<(String, Placed)>> = BTreeMap::new();
    let mut by_state: IndexMap<&str, Vec<&RhsRule>> = IndexMap::new();
    for rule in &compiled.rhs_rules {
        if let Some(state) = rule.state(&compiled.var_shapes)
            && !scalar(state)
            && !fits(state)
            && !writes_zero(rule)
        {
            by_state.entry(state).or_default().push(rule);
        }
    }
    for (state, of) in by_state {
        let found = totals
            .placed(&of, &compiled.var_shapes[state], &axes[state])
            .map_err(|why| {
                range_error(
                    crate::diagnostic::codes::RANGE_BOX_INVALID,
                    format!(
                        "`lanes`: the rule `D({state})` of the state `{state}`, which is not over \
                         the lane sets {sets:?} alone, is not a total over them with each of its \
                         positions fixed, free or the lane's own cell, so a lane has no share of \
                         it: {why}"
                    ),
                )
            })?;
        let blocks = found.into_iter().enumerate();
        let blocks = blocks.map(|(k, p)| (placed_name(state, k), p)).collect();
        placed.insert(state.to_string(), blocks);
    }
    let mut rules = Vec::with_capacity(compiled.rhs_rules.len());
    for rule in &compiled.rhs_rules {
        let state = rule.state(&compiled.var_shapes).unwrap_or("?");
        if placed.contains_key(state) {
            continue;
        }
        let RhsRule::Scalar { slot, body } = rule else {
            rules.push(rule.clone());
            continue;
        };
        if !scalar(state) || is_zero(body) {
            rules.push(rule.clone());
            continue;
        }
        let body = totals.share(body).map_err(|why| {
            range_error(
                crate::diagnostic::codes::RANGE_BOX_INVALID,
                format!(
                    "`lanes`: the rule `D({state})` of the 0-d state `{state}` is not a total \
                     over the lane sets {sets:?}, so a lane has no share of it: {why}"
                ),
            )
        })?;
        shares.insert(state.to_string());
        rules.push(RhsRule::Scalar {
            slot: *slot,
            body: Box::new(body),
        });
    }
    let shared = totals.shared;
    let mut model = compiled.keeping_rules(|_| true, |_| true);
    for p in placed.values().flatten() {
        rules.push(add_block(&mut model, p, sets, sizes));
    }
    model.rhs_rules = rules;
    if !shared.is_empty() || !placed.is_empty() {
        // Keep each observed total as one array definition in dependency order.
        let mut expanded = Vec::new();
        for rule in model.observed_rules {
            let name = observed_var(&rule);
            if let Some(body) = shared.get(name) {
                expanded.push(AlgebraicRule::ArrayLoop {
                    var: share_sym(name),
                    output_idx_names: sets.iter().map(|s| share_sym(s)).collect(),
                    output_ranges: sets.iter().map(|s| (1, sizes[s])).collect(),
                    body: std::sync::Arc::new(body.clone()),
                });
            }
            expanded.push(rule);
        }
        let roots = model.rhs_rules.iter().flat_map(rhs_exprs).collect();
        model.observed_rules = reached(roots, expanded);
    }
    let readers = (model.rhs_rules.iter().flat_map(rhs_exprs))
        .chain(model.observed_rules.iter().map(super::rule_body));
    for e in readers {
        let names = crate::expression::free_variables(e);
        if let Some(state) = placed.keys().find(|s| names.contains(*s)) {
            return Err(range_error(
                crate::diagnostic::codes::RANGE_BOX_INVALID,
                format!(
                    "`lanes`: a lane holds its share of the array state `{state}`, and a rule \
                     reads `{state}`, which would need all of it"
                ),
            ));
        }
    }
    // A state of zero rows that lacks a lane set is carried when no rule reads
    // it, and has one value (for columns, one run of them) per lane otherwise.
    let written: HashSet<&str> = (model.rhs_rules.iter())
        .filter(|r| !writes_zero(r))
        .filter_map(|r| r.state(&model.var_shapes))
        .collect();
    let holds = |n: &str| {
        scalar(n)
            || !fits(n)
                && !placed.contains_key(n)
                && axes[n].iter().flatten().any(|s| sets.contains(s))
                && (!cells
                    || axes[n]
                        .iter()
                        .all(|a| a.as_ref().is_some_and(|s| sets.contains(s))))
    };
    let zero: HashSet<String> = (prog.inner.writes.iter())
        .chain(&prog.inner.aux)
        .filter(|n| holds(n) && !shares.contains(*n) && !written.contains(n.as_str()))
        .cloned()
        .collect();
    let mut read = HashSet::new();
    let mut note = |e: &Expr| read.extend(crate::expression::free_variables(e));
    for rule in &model.rhs_rules {
        if !(writes_zero(rule)
            && rule
                .state(&model.var_shapes)
                .is_some_and(|s| scalar(s) || zero.contains(s)))
        {
            rhs_exprs(rule).into_iter().for_each(&mut note);
        }
    }
    for eq in &prog.inner.flat().equations {
        if select::derivative_target(&eq.lhs)
            .is_some_and(|t| !scalar(t) && !zero.contains(t) && !placed.contains_key(t))
        {
            note(&eq.lhs);
        }
    }
    // Walk the union of all roots once, from readers back to their inputs.
    for rule in model.observed_rules.iter().rev() {
        if read.contains(observed_var(rule)) {
            read.extend(crate::expression::free_variables(super::rule_body(rule)));
        }
    }
    read.retain(|x| zero.contains(x));
    Ok(ScalarStates {
        observed_shares: shared.keys().map(|x| share_sym(x)).collect(),
        model,
        shares,
        read,
        placed,
    })
}

/// Give `model` the state of the block `p`, over the lane sets and then the
/// free positions, and return its rule.
fn add_block(
    model: &mut ProgramModel,
    (name, p): &(String, Placed),
    sets: &[String],
    sizes: &HashMap<String, i64>,
) -> RhsRule {
    let (names, extents): (Vec<String>, Vec<i64>) = (sets.iter())
        .map(|s| (share_sym(s), sizes[s]))
        .chain((p.free.iter().enumerate()).map(|(k, f)| (placed::free_sym(k), f.1)))
        .unzip();
    // Past every state of the operator, whose slots name their states.
    let end = |v: &VarShape| v.flat_offset + v.shape.iter().product::<usize>();
    let flat_offset = model.var_shapes.values().map(end).max().unwrap_or(0);
    let shape = VarShape {
        shape: extents.iter().map(|&n| n as usize).collect(),
        origin: vec![1; extents.len()],
        flat_offset,
    };
    model.var_shapes.insert(name.clone(), shape);
    RhsRule::ArrayLoop {
        var_name: name.clone(),
        lhs_idx_exprs: names.iter().cloned().map(Expr::Variable).collect(),
        output_idx_names: names,
        output_ranges: extents.iter().map(|&n| (1, n)).collect(),
        body: Box::new(p.body.clone()),
        contract_names: Vec::new(),
        contract_dims: Vec::new(),
        reduce: crate::faq::ReduceKind::Sum,
        filter: None,
        overlap: Vec::new(),
    }
}

struct Totals<'a> {
    /// What differs between the cells: the array states and every observed
    /// that reads one.
    by_cell: HashSet<String>,
    /// The definitions of the 0-d observeds.
    scalars: HashMap<&'a str, &'a Expr>,
    /// The definitions of the array observeds.
    arrays: HashMap<&'a str, &'a AlgebraicRule>,
    ops: &'a crate::operator_refs::Instances,
    varying: HashSet<String>,
    shared: HashMap<String, Expr>,
    axes: &'a HashMap<String, Vec<Option<String>>>,
    sets: &'a [String],
    sizes: &'a HashMap<String, i64>,
}

impl Totals<'_> {
    /// Whether `e` has the same value whatever the lane's cell holds.
    fn uniform(&self, e: &Expr) -> bool {
        !crate::expression::free_variables(e)
            .iter()
            .any(|x| self.by_cell.contains(x))
            && !self.varying_reduction(e)
    }

    // A grid reduction retained in a factor would run once per lane.
    fn varying_reduction(&self, e: &Expr) -> bool {
        let Expr::Operator(n) = e else { return false };
        let mut read = None;
        if crate::faq::is_faq_op(&n.op)
            && n.ranges.iter().flatten().any(|(i, r)| {
                !n.output_idx.iter().flatten().any(|o| o == i)
                    && match r {
                        RangeSpec::IndexSetRef { from, .. } => self.sets.contains(from),
                        RangeSpec::Interval([lo, hi]) => {
                            self.sets.iter().any(|s| self.sizes[s] == hi - lo + 1)
                                || read
                                    .get_or_insert_with(|| self.loop_axes(n, true))
                                    .get(i.as_str())
                                    .is_some_and(|axes| {
                                        self.sets.iter().any(|s| axes.contains(s.as_str()))
                                    })
                        }
                        _ => false,
                    }
            })
            && crate::expression::free_variables(e)
                .iter()
                .any(|x| self.varying.contains(x))
        {
            return true;
        }
        let mut found = false;
        n.for_each_child(&mut |c| found |= self.varying_reduction(c));
        found
    }

    /// The lane's share of `e`, or why `e` is not a total.
    fn share(&mut self, e: &Expr) -> Result<Expr, String> {
        if is_zero(e) {
            return Ok(e.clone());
        }
        match e {
            Expr::Variable(x) => {
                let Some(&body) = self.scalars.get(x.as_str()) else {
                    return Err(format!("`{x}` is not a total"));
                };
                if !self.shared.contains_key(x) {
                    let share = self.share(body).map_err(|why| format!("in `{x}`, {why}"))?;
                    self.shared.insert(x.clone(), share);
                }
                let args = std::iter::once(Expr::Variable(share_sym(x)))
                    .chain(self.sets.iter().map(|s| Expr::Variable(share_sym(s))))
                    .collect();
                Ok(op_node("index", args))
            }
            Expr::Operator(n) if crate::faq::is_faq_op(&n.op) => self.total(n),
            Expr::Operator(n) => self.combined(n),
            _ => Err("a term is a constant, which no cell owns".to_string()),
        }
    }

    /// The share of an operator applied to totals.
    fn combined(&mut self, n: &ExpressionNode) -> Result<Expr, String> {
        // The operands that are totals, each replaced by its share.
        let over: Vec<usize> = match n.op.as_str() {
            "+" | "-" => (0..n.args.len()).collect(),
            "*" => {
                let own: Vec<usize> = (0..n.args.len())
                    .filter(|&k| !self.uniform(&n.args[k]))
                    .collect();
                match own[..] {
                    [_] => own,
                    // Every factor is the same in every lane: the first that
                    // is a total is the one the cells share.
                    [] => (0..n.args.len())
                        .find(|&k| self.share(&n.args[k]).is_ok())
                        .map(|k| vec![k])
                        .ok_or("no factor of a product is a total")?,
                    _ => {
                        return Err(
                            "more than one factor of a product depends on the cells".to_string()
                        );
                    }
                }
            }
            "/" if n.args.len() == 2 => {
                if !self.uniform(&n.args[1]) {
                    return Err("a divisor depends on the cells".to_string());
                }
                vec![0]
            }
            "ifelse" if n.args.len() == 3 => {
                if !self.uniform(&n.args[0]) {
                    return Err("a condition depends on the cells".to_string());
                }
                vec![1, 2]
            }
            op => return Err(format!("`{op}` of totals is not a total")),
        };
        let mut out = n.clone();
        for k in over {
            out.args[k] = self.share(&n.args[k])?;
        }
        Ok(Expr::operator(out))
    }

    /// The term of the scalar `faq` `f` at the lane's cell.
    fn total(&self, f: &ExpressionNode) -> Result<Expr, String> {
        if f.output_idx.as_ref().is_some_and(|o| !o.is_empty()) {
            return Err("an array is not a total".to_string());
        }
        let loops = self.lane_loops(f, self.sets)?;
        self.total_over(f, self.sets, loops)
    }

    /// The term of the sum `f` at the lane's cell along `sets`, over which its
    /// loops `loops` run.
    fn total_over(
        &self,
        f: &ExpressionNode,
        sets: &[String],
        loops: Vec<String>,
    ) -> Result<Expr, String> {
        if !sums(f.semiring.as_deref(), f.reduce.as_deref()) {
            return Err("a reduction is not a sum".to_string());
        }
        if !lane_faq_fields_ok(f) {
            return Err(format!("a sum {LANE_FAQ_FIELDS_REFUSAL}"));
        }
        let mut array = f.clone();
        array.output_idx = Some(loops);
        let args = std::iter::once(Expr::operator(array))
            .chain(sets.iter().map(|s| Expr::Variable(share_sym(s))))
            .collect();
        Ok(op_node("index", args))
    }

    /// The loop of the sum `f` that runs over each lane set in `sets`, whole. A loop
    /// `from` a set runs over that set. A loop `[1, n]` runs over the set of
    /// the axis it subscripts, or, where it subscripts no axis of a set, over
    /// the first lane set left that has `n` cells.
    fn lane_loops(&self, f: &ExpressionNode, sets: &[String]) -> Result<Vec<String>, String> {
        let ranges: BTreeMap<&String, &RangeSpec> = f.ranges.iter().flatten().collect();
        let mut of: BTreeMap<&str, &str> = BTreeMap::new();
        let mut free: Vec<(&str, i64)> = Vec::new();
        for (&name, &range) in &ranges {
            match range {
                RangeSpec::IndexSetRef { from, of: None } => {
                    of.entry(from).or_insert(name);
                }
                RangeSpec::Interval([1, n]) => free.push((name, *n)),
                _ => {}
            }
        }
        let read = self.loop_axes(f, false);
        let size = |set: &str| self.sizes.get(set).copied().unwrap_or(-1);
        for named in [true, false] {
            for set in sets {
                if of.contains_key(set.as_str()) {
                    continue;
                }
                let at = free.iter().position(|(name, n)| {
                    *n == size(set)
                        && match read.get(name) {
                            Some(sets) => named && sets.contains(set.as_str()),
                            None => !named,
                        }
                });
                if let Some(at) = at {
                    of.insert(set, free.remove(at).0);
                }
            }
        }
        (sets.iter())
            .map(|set| {
                (of.get(set.as_str()).map(|s| (*s).to_string()))
                    .ok_or_else(|| format!("a sum does not run over the whole lane set `{set}`"))
            })
            .collect()
    }

    fn loop_axes<'e>(
        &'e self,
        f: &'e ExpressionNode,
        indirect: bool,
    ) -> HashMap<&'e str, BTreeSet<&'e str>> {
        let mut read: HashMap<&str, BTreeSet<&str>> = HashMap::new();
        for e in f.expr.as_deref().into_iter().chain(f.filter.as_deref()) {
            self.subscript_sets(e, &mut read, indirect);
        }
        read
    }

    /// Record, for each name that subscripts an array in `e` and is not bound
    /// there, the index sets of the axes it subscripts.
    fn subscript_sets<'e>(
        &'e self,
        e: &'e Expr,
        out: &mut HashMap<&'e str, BTreeSet<&'e str>>,
        indirect: bool,
    ) {
        let Expr::Operator(n) = e else {
            return;
        };
        if n.op == "index"
            && let Some((Expr::Variable(array), subs)) = n.args.split_first()
            && let Some(axes) = self.axes.get(array).filter(|a| a.len() == subs.len())
        {
            for (sub, set) in subs.iter().zip(axes) {
                let Some(set) = set else { continue };
                if let Expr::Variable(x) = sub {
                    out.entry(x).or_default().insert(set);
                } else if indirect {
                    crate::binders::for_each_free_name(sub, Binders::SCOPE, &mut |x| {
                        out.entry(x).or_default().insert(set);
                    });
                }
            }
        }
        let mut inner = HashMap::new();
        n.for_each_child(&mut |c| self.subscript_sets(c, &mut inner, indirect));
        n.for_each_binder(Binders::SCOPE, |b| {
            inner.remove(b);
        });
        for (name, sets) in inner {
            out.entry(name).or_default().extend(sets);
        }
    }
}
