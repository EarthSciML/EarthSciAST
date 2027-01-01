//! Shares of a total (API_SPEC §5.8, "Shares of a total"): the 0-d states of
//! an operator whose lanes are over index sets.
//!
//! A 0-d state whose rule is a total over the lane sets has one term per cell.
//! Its rule becomes the same expression with each total read, as an array over
//! the lane sets, at the lane's cell: `faq{[], i, j; e}` becomes
//! `index(faq{[i, j], i, j; e}, lon, lat)`. The rewrite of every other rule
//! then applies to it unchanged, and refuses what reads another cell. This
//! module decides which rules are such totals.

use super::{
    LANE_FAQ_FIELDS_REFUSAL, is_zero, lane_faq_fields_ok, observed_var, op_node, reached,
    reads_carried, rhs_exprs, sums, writes_zero,
};
use crate::binders::Binders;
use crate::simulate::SimulateError;
use crate::simulate_array::range::{ProgramModel, RhsProgram, range_error, select};
use crate::simulate_array::{AlgebraicRule, RhsRule};
use crate::types::{Expr, ExpressionNode, RangeSpec};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The symbol a share's rule reads a total at, along the lane set `set`.
pub(super) fn share_sym(set: &str) -> String {
    format!("__share_{set}")
}

/// The 0-d states a lane holds as one value each.
pub(super) struct ScalarStates {
    /// The model whose totals are written at the lane's cell.
    pub model: ProgramModel,
    /// The states whose `du` is the lane's share of a total.
    pub shares: HashSet<String>,
    /// The states some rule reads whose own rows are zero.
    pub read: HashSet<String>,
}

/// The 0-d states of `prog` for lanes over the non-empty `sets`, or
/// `range_box_invalid` naming the first state whose rule is neither zero nor
/// a total over the lane sets.
pub(super) fn scalar_states(
    prog: &RhsProgram,
    compiled: &ProgramModel,
    axes: &HashMap<String, Vec<Option<String>>>,
    sets: &[String],
    sizes: &HashMap<String, i64>,
) -> Result<ScalarStates, SimulateError> {
    let arrays: HashSet<String> = (compiled.var_shapes.iter())
        .filter(|(_, v)| !v.shape.is_empty())
        .map(|(name, _)| name.clone())
        .collect();
    let mut by_cell: HashSet<String> = reads_carried(compiled, &arrays).into_keys().collect();
    by_cell.extend(arrays);
    let mut totals = Totals {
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
        used: HashSet::new(),
        axes,
        sets,
        sizes,
    };
    let scalar = |name: &str| compiled.var_shapes[name].shape.is_empty();
    let mut shares = HashSet::new();
    let mut rules = Vec::with_capacity(compiled.rhs_rules.len());
    for rule in &compiled.rhs_rules {
        let RhsRule::Scalar { slot, body } = rule else {
            rules.push(rule.clone());
            continue;
        };
        let state = rule.state(&compiled.var_shapes).unwrap_or("?");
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
    let used = totals.used;
    let mut model = compiled.keeping_rules(|_| true, |_| true);
    model.rhs_rules = rules;
    if !used.is_empty() {
        // An observed that only shares read is now written into them.
        let roots = model.rhs_rules.iter().flat_map(rhs_exprs).collect();
        let kept: HashSet<String> = reached(roots, model.observed_rules.clone())
            .iter()
            .map(|r| observed_var(r).to_string())
            .collect();
        (model.observed_rules).retain(|r| {
            let var = observed_var(r);
            kept.contains(var) || !used.contains(var)
        });
    }
    // A 0-d state of zero rows that no rule reads is carried.
    let zero: HashSet<String> = (prog.inner.writes.iter())
        .chain(&prog.inner.aux)
        .filter(|n| scalar(n) && !shares.contains(*n))
        .cloned()
        .collect();
    let through = reads_carried(&model, &zero);
    let mut read = HashSet::new();
    let mut note = |e: &Expr| {
        for x in crate::expression::free_variables(e) {
            // An observed reads each state its definitions do: follow them
            // one state at a time.
            if zero.contains(&x) {
                read.insert(x);
            } else if through.contains_key(&x) {
                read.extend(states_behind(&model, &x, &zero));
            }
        }
    };
    for rule in &model.rhs_rules {
        if !(writes_zero(rule) && rule.state(&model.var_shapes).is_some_and(scalar)) {
            rhs_exprs(rule).into_iter().for_each(&mut note);
        }
    }
    for eq in &prog.inner.flat().equations {
        if select::derivative_target(&eq.lhs).is_some_and(|t| !scalar(t)) {
            note(&eq.lhs);
        }
    }
    Ok(ScalarStates {
        model,
        shares,
        read,
    })
}

/// The states of `of` the observed `name` reads, directly or through others.
fn states_behind(model: &ProgramModel, name: &str, of: &HashSet<String>) -> HashSet<String> {
    let root = Expr::Variable(name.to_string());
    (reached(vec![&root], model.observed_rules.clone()).iter())
        .flat_map(|r| crate::expression::free_variables(super::rule_body(r)))
        .filter(|x| of.contains(x))
        .collect()
}

struct Totals<'a> {
    /// What differs between the cells: the array states and every observed
    /// that reads one.
    by_cell: HashSet<String>,
    /// The definitions of the 0-d observeds.
    scalars: HashMap<&'a str, &'a Expr>,
    /// The 0-d observeds written into a share.
    used: HashSet<String>,
    axes: &'a HashMap<String, Vec<Option<String>>>,
    sets: &'a [String],
    sizes: &'a HashMap<String, i64>,
}

impl Totals<'_> {
    /// Whether `e` has the same value whatever the lane's cell holds.
    fn uniform(&self, e: &Expr) -> bool {
        (crate::expression::free_variables(e).iter()).all(|x| !self.by_cell.contains(x))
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
                let share = (self.share(body)).map_err(|why| format!("in `{x}`, {why}"))?;
                self.used.insert(x.clone());
                Ok(share)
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
        if !sums(f.semiring.as_deref(), f.reduce.as_deref()) {
            return Err("a reduction is not a sum".to_string());
        }
        if !lane_faq_fields_ok(f) {
            return Err(format!("a sum {LANE_FAQ_FIELDS_REFUSAL}"));
        }
        let loops = self.lane_loops(f)?;
        let mut array = f.clone();
        array.output_idx = Some(loops);
        let args = std::iter::once(Expr::operator(array))
            .chain(self.sets.iter().map(|s| Expr::Variable(share_sym(s))))
            .collect();
        Ok(op_node("index", args))
    }

    /// The loop of the sum `f` that runs over each lane set, whole. A loop
    /// `from` a set runs over that set. A loop `[1, n]` runs over the set of
    /// the axis it subscripts, or, where it subscripts no axis of a set, over
    /// the first lane set left that has `n` cells.
    fn lane_loops(&self, f: &ExpressionNode) -> Result<Vec<String>, String> {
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
        let mut read: HashMap<&str, BTreeSet<&str>> = HashMap::new();
        for e in f.expr.as_deref().into_iter().chain(f.filter.as_deref()) {
            self.subscript_sets(e, &mut read);
        }
        let size = |set: &str| self.sizes.get(set).copied().unwrap_or(-1);
        for named in [true, false] {
            for set in self.sets {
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
        (self.sets.iter())
            .map(|set| {
                (of.get(set.as_str()).map(|s| (*s).to_string()))
                    .ok_or_else(|| format!("a sum does not run over the whole lane set `{set}`"))
            })
            .collect()
    }

    /// Record, for each name that subscripts an array in `e` and is not bound
    /// there, the index sets of the axes it subscripts.
    fn subscript_sets<'e>(&'e self, e: &'e Expr, out: &mut HashMap<&'e str, BTreeSet<&'e str>>) {
        let Expr::Operator(n) = e else {
            return;
        };
        if n.op == "index"
            && let Some((Expr::Variable(array), subs)) = n.args.split_first()
            && let Some(axes) = self.axes.get(array).filter(|a| a.len() == subs.len())
        {
            for (sub, set) in subs.iter().zip(axes) {
                if let (Expr::Variable(x), Some(set)) = (sub, set) {
                    out.entry(x).or_default().insert(set);
                }
            }
        }
        let mut inner = HashMap::new();
        n.for_each_child(&mut |c| self.subscript_sets(c, &mut inner));
        n.for_each_binder(Binders::SCOPE, |b| {
            inner.remove(b);
        });
        for (name, sets) in inner {
            out.entry(name).or_default().extend(sets);
        }
    }
}
