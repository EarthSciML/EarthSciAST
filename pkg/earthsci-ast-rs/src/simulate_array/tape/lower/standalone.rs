//! One rule on its own tape, over inputs whose values the build already
//! holds.
//!
//! Two callers need a rule's value at build time and must not walk it per
//! cell:
//!
//! * the build pipeline (`crate::prepare`), which evaluates a document's
//!   state-free observeds before the model is compiled. Under a strict
//!   compiler, an observed the reference evaluator would walk per cell is
//!   lowered here instead (and so is a field initial condition, an
//!   initialization equation and a standalone expression, by
//!   `StandaloneScope::eval_routed`): its inputs (ingested
//!   columns, the build-time fields evaluated before it) are seeded as known
//!   [`Instr::ConstArray`] slots, the rule is lowered exactly as the model's
//!   own tape would lower it, and the program runs once;
//! * the tape builder itself, when a join key column (or another value the
//!   build has to know) is a CONST-cadence observed computed from index
//!   symbols, literals and other such observeds rather than a literal
//!   ([`TapeBuilder::fold_const_observed`]). Its values are what the same
//!   rule computes on this same executor, so folding it cannot disagree with
//!   the program that later recomputes it.
//!
//! Either way the value comes from the tape's own kernels, which match the
//! interpreter bit for bit, and a rule the tape cannot lower is a decline
//! with the tape's reason, never a per-cell walk.

use super::*;
use rustc_hash::FxHashSet;
use std::cell::RefCell;
use std::collections::HashMap;

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    static SWEEP_BODY_INSTRS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(all(test, feature = "solve", not(target_arch = "wasm32")))]
thread_local! {
    static STANDALONE_PASSES: std::cell::Cell<Option<(usize, bool)>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// How many observeds the builds of this thread evaluated.
    pub(in crate::simulate_array) static FOLDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Why [`eval_standalone_rule`] produced no value.
#[derive(Debug)]
pub(crate) enum StandaloneError {
    /// The tape cannot lower the rule; the deepest decline reason.
    Declined(String),
    /// The program ran and latched a fail-closed fault (an out-of-range const
    /// gather, an unavailable recurrence read, …): the message the
    /// interpreter latches for the same document.
    Fault(String),
}

/// Lower `rule` alone, with each of `inputs` bound to its known value, and
/// run it once. `params` are the values of `param_names`; a name read that is
/// neither an input, a parameter nor a loop symbol declines. `t` is the
/// independent variable's value.
///
/// `pipeline` is the build pipeline's route, which lowers an array-valued
/// `bool_and_or` reduction as its reference evaluator walks it
/// ([`TapeBuilder::array_bool_reductions`]).
///
/// The result is the rule's value at origin 1 on every axis, as the observed
/// passes publish it (a scalar is a 0-d array).
#[allow(clippy::too_many_arguments)]
pub(in crate::simulate_array) fn eval_standalone_rule(
    rule: &AlgebraicRule,
    inputs: &[(&str, &ndarray::ArrayD<f64>)],
    param_names: &[String],
    params: &[f64],
    t: f64,
    const_arrays: &ConstArrayScope,
    pipeline: bool,
    ops: Option<&crate::operator_refs::Instances>,
    passes: PassSwitches,
) -> Result<ndarray::ArrayD<f64>, StandaloneError> {
    let prog = build_standalone_program(
        rule,
        inputs,
        param_names,
        const_arrays,
        pipeline,
        ops,
        passes,
    )
    .map_err(|b| {
        if b.code == Some(crate::join::JOIN_OVERLAP) {
            StandaloneError::Fault(format!("{}: {}", crate::join::JOIN_OVERLAP, b.reason))
        } else {
            StandaloneError::Declined(b.reason)
        }
    })?;
    #[cfg(all(test, not(target_arch = "wasm32")))]
    SWEEP_BODY_INSTRS
        .set(SWEEP_BODY_INSTRS.get() + prog.tables.sweeps.iter().map(|s| s.body_len).sum::<u32>());
    run_standalone_program(prog, rule, param_names, params, t)
}

fn build_standalone_program(
    rule: &AlgebraicRule,
    inputs: &[(&str, &ndarray::ArrayD<f64>)],
    param_names: &[String],
    const_arrays: &ConstArrayScope,
    pipeline: bool,
    ops: Option<&crate::operator_refs::Instances>,
    passes: PassSwitches,
) -> LResult<TapeProgram> {
    let name = observed_rule_var(rule);
    // A rule that reads the time is homed where a time read lands; the
    // program runs once either way.
    let mut reads = HashSet::new();
    collect_variable_names(observed_rule_body(rule), &mut reads);
    let home = if reads.contains("t") {
        Cadence::Continuous
    } else {
        Cadence::Const
    };
    with_standalone_builder(
        name,
        param_names,
        const_arrays,
        pipeline,
        home,
        ops,
        |mut b| {
            b.passes = passes;
            let _rule_precision = crate::precision::enter_variable(name);
            for (input, value) in inputs {
                let lv = if value.ndim() == 0 {
                    // `lookup_variable`'s 0-d arm: a scalar, rounded to the
                    // precision in force.
                    LV::Lit(crate::precision::active().round(value[ndarray::IxDyn(&[])]))
                } else {
                    b.standalone_array_input(value)?
                };
                b.obs_defined
                    .insert((*input).to_string(), ObsVal::Taped(lv));
            }
            let v = b.lower_observed_rule(rule)?;
            b.flush_rule_fault()?;
            b.obs_defined.insert(name.clone(), v);
            Ok(b.finish_standalone(rule))
        },
    )
}

/// Run `f` on a fresh builder for the observed `name` alone, inside its rule
/// homed at `home`: no states, no forcing inputs, and only the parameters
/// `param_names`. `f` binds the inputs, lowers, and finishes the program
/// ([`TapeBuilder::finish_standalone`]).
pub(super) fn with_standalone_builder<R>(
    name: &str,
    param_names: &[String],
    const_arrays: &ConstArrayScope,
    pipeline: bool,
    home: Cadence,
    ops: Option<&crate::operator_refs::Instances>,
    f: impl for<'b> FnOnce(TapeBuilder<'b>) -> R,
) -> R {
    let var_shapes: IndexMap<String, VarShape> = IndexMap::new();
    let discrete: HashSet<String> = HashSet::new();
    let forcing = ForcingInputs {
        shapes: FxHashMap::default(),
        unsized_: HashSet::new(),
        discrete: &discrete,
    };
    let mut obs_tier: FxHashMap<String, Cadence> = FxHashMap::default();
    obs_tier.insert(name.to_string(), home);
    let mut b = TapeBuilder::new(&var_shapes, param_names, obs_tier, const_arrays, &forcing);
    b.array_bool_reductions = pipeline;
    b.ops = ops;
    b.begin_rule(RuleInfo {
        name: name.to_string(),
        kind: RuleKind::Observed(0),
        cadence: home,
    });
    f(b)
}

impl TapeBuilder<'_> {
    /// An array-valued input of a standalone program, whose values the build
    /// knows: a `ConstArray` ([`Self::emit_const_data`]), or for an empty
    /// table (a zero extent) a box with no element, whose values the build
    /// knows to be none.
    pub(super) fn standalone_array_input(&mut self, value: &ndarray::ArrayD<f64>) -> LResult<LV> {
        let shape: DimU = value.shape().iter().copied().collect();
        // `iter()` is the LOGICAL row-major walk, which is the slab layout.
        self.standalone_known_input(&shape, Arc::new(value.iter().copied().collect()))
    }

    /// [`Self::standalone_array_input`] for row-major `vals` the build
    /// already holds behind an `Arc`: the slot shares them, so binding the
    /// same input on many tapes copies nothing. `shape` is not empty.
    pub(super) fn standalone_known_input(
        &mut self,
        shape: &[usize],
        vals: Arc<Vec<f64>>,
    ) -> LResult<LV> {
        let ones = DimI::from_elem(1, shape.len());
        if shape.contains(&0) {
            let lv = self.emit_zero_array(shape, &ones);
            if let LV::Arr(s) = lv {
                self.known.insert(s, Known::Vals(Arc::new(Vec::new())));
            }
            return Ok(lv);
        }
        Ok(LV::Arr(self.emit_const_data(shape, &ones, vals, false)?))
    }

    /// Define every [`Known::Deferred`] slot some instruction reads with an
    /// [`Instr::ConstArray`] of its values, at the head of the CONST section,
    /// in slot order, each tagged with the rule and precision it was bound
    /// under. The head is ahead of every reader, and a jump's targets are
    /// relative, so prepending moves none of them. A slot nothing reads
    /// costs nothing: no instruction, no payload, and no slab storage.
    pub(super) fn materialize_deferred(&mut self) {
        let mut deferred: Vec<SlotId> = self
            .known
            .iter()
            .filter(|(_, k)| matches!(k, Known::Deferred { .. }))
            .map(|(&s, _)| s)
            .collect();
        if deferred.is_empty() {
            return;
        }
        let mut read: FxHashSet<SlotId> = FxHashSet::default();
        {
            let tables = self.slot_tables();
            for chunk in self.streams.iter().flatten() {
                for (instr, _) in &chunk.instrs {
                    instr.for_each_read(&tables, |s| {
                        read.insert(s);
                    });
                }
            }
        }
        deferred.retain(|s| read.contains(s));
        deferred.sort_unstable();
        let mut head: Vec<Chunk> = Vec::new();
        for out in deferred {
            let Some(Known::Deferred { vals, rule, prec }) = self.known.remove(&out) else {
                unreachable!("a deferred slot");
            };
            let data = self.tables.const_data.len() as u32;
            self.tables.const_data.push(ConstArrayData {
                shape: self.tables.slots[out as usize].shape.clone(),
                values: vals,
            });
            self.known.insert(out, Known::Data(data));
            let instr = (Instr::ConstArray { data, out }, prec);
            match head.last_mut() {
                Some(c) if c.rule == rule => c.instrs.push(instr),
                _ => head.push(Chunk {
                    rule,
                    instrs: vec![instr],
                }),
            }
        }
        self.streams[Cadence::Const as usize].splice(0..0, head);
    }

    /// Close the standalone rule `rule` (whose value is bound in
    /// `obs_defined`) and finish the program, exporting it.
    pub(super) fn finish_standalone(mut self, rule: &AlgebraicRule) -> TapeProgram {
        self.end_rule();
        let exports = self.compute_exports(std::slice::from_ref(rule), true);
        self.materialize_deferred();
        // A standalone tape is evaluated once, at construction, by the
        // executor's plain path. It uses the XLA subset of passes plus
        // scan reads, since the plain executor reduces in scan order.
        let mut passes = self.passes;
        for p in Pass::ALL {
            if p.info().level == crate::passes::PassLevel::Backend
                && !p.serves("xla")
                && p != Pass::ScanReads
            {
                passes.set_pass(p, false);
            }
        }
        #[cfg(all(test, feature = "solve", not(target_arch = "wasm32")))]
        let count_folds = self.count_folds;
        let program = self
            .finish(
                exports,
                passes,
                super::super::fuse::SuperopCfg::from_env(),
                false,
            )
            .expect("a standalone tape calls no function");
        #[cfg(all(test, feature = "solve", not(target_arch = "wasm32")))]
        STANDALONE_PASSES.set(Some((
            count_folds,
            program
                .pass_counts
                .backend_records("tape")
                .iter()
                .any(|r| r.name == "scan_reads" && r.ran),
        )));
        program
    }

    /// The build-time value of each observed of `names` as an array (a
    /// scalar is 0-d), keyed by name; `None` when one of them has none.
    pub(super) fn known_inputs<'n>(
        &self,
        names: impl IntoIterator<Item = &'n String>,
    ) -> Option<Vec<(String, ndarray::ArrayD<f64>)>> {
        names
            .into_iter()
            .map(|name| {
                let (shape, vals) = self.known_named(name)?;
                let vals = Arc::try_unwrap(vals).unwrap_or_else(|v| (*v).clone());
                let a = ndarray::ArrayD::from_shape_vec(ndarray::IxDyn(&shape), vals).ok()?;
                Some((name.clone(), a))
            })
            .collect()
    }
}

fn run_standalone_program(
    prog: TapeProgram,
    rule: &AlgebraicRule,
    param_names: &[String],
    params: &[f64],
    t: f64,
) -> Result<ndarray::ArrayD<f64>, StandaloneError> {
    run_standalone_export(prog, observed_rule_var(rule), param_names, params, t)
}

/// Run a standalone `prog` once, at time `t`, and return the array it exports
/// as `name`.
pub(super) fn run_standalone_export(
    prog: TapeProgram,
    name: &str,
    param_names: &[String],
    params: &[f64],
    t: f64,
) -> Result<ndarray::ArrayD<f64>, StandaloneError> {
    let var_shapes: IndexMap<String, VarShape> = IndexMap::new();
    let forcing: RefCell<HashMap<String, ndarray::ArrayD<f64>>> = RefCell::new(HashMap::new());
    let mut ctx = super::super::TapeCtx::new(std::sync::Arc::new(prog));
    ctx.set_exports_active(true);
    crate::simulate_array::take_const_array_oob();
    super::super::run_tape_call(
        &mut ctx,
        &RhsCall {
            rhs_rules: &[],
            observed_rules: &[],
            var_shapes: &var_shapes,
            param_names,
            state: &[],
            params,
            forcing: &forcing,
            t,
            declared: empty_declared_names(),
            ops: crate::operator_refs::Instances::empty(),
        },
        &mut [],
        &mut RhsStats::default(),
    );
    if let Some(msg) = crate::simulate_array::take_const_array_oob() {
        return Err(StandaloneError::Fault(msg));
    }
    ctx.exported_observeds()
        .get(name)
        .cloned()
        .ok_or_else(|| StandaloneError::Declined(format!("observed `{name}` was not exported")))
}

impl TapeBuilder<'_> {
    /// The build-time value of the CONST-cadence observed `name`, computed by
    /// lowering its rule on a standalone tape over the build-time values of
    /// the observeds it reads (module docs). `None` when the observed is not
    /// one the build can know: not an observed of this program, not
    /// CONST-cadence, or reading anything that is not itself build-time data
    /// — a parameter (tunable between solves), a state, the time, a forcing
    /// input.
    ///
    /// Memoized per name, so a key column several joins read is folded once.
    pub(super) fn fold_const_observed(&self, name: &str) -> Option<(DimU, Arc<Vec<f64>>)> {
        if let Some(hit) = self.folded.borrow().get(name) {
            return hit.clone();
        }
        let out = self.fold_const_observed_uncached(name);
        self.folded
            .borrow_mut()
            .insert(name.to_string(), out.clone());
        out
    }

    /// Define each observed the build folded ([`Self::fold_const_observed`])
    /// with its values in place of the instruction that computes them, which
    /// every workspace would otherwise run again when it primes its CONST
    /// section. They are what that instruction computes, on this executor.
    ///
    /// An observed keeps its computation when more than one instruction
    /// writes it, or one that writes something else too.
    pub(super) fn define_folded_values(&mut self) {
        let mut values: FxHashMap<SlotId, (DimU, Arc<Vec<f64>>)> = FxHashMap::default();
        for (name, value) in self.folded.take() {
            if let (Some(value), Some(ObsVal::Taped(LV::Arr(s)))) =
                (value, self.obs_defined.get(&name))
            {
                let slot = &self.tables.slots[*s as usize];
                if !slot.scalar && slot.shape == value.0 && slot.origin.iter().all(|&o| o == 1) {
                    values.insert(*s, value);
                }
            }
        }
        if values.is_empty() {
            return;
        }

        // Count every reader (including exports and later sections). Only
        // single-output pure instructions outside control flow can go.
        let mut writers = vec![0usize; self.tables.slots.len()];
        let mut reads = vec![0usize; writers.len()];
        let mut sites = Vec::new();
        let tables = self.slot_tables();
        for (section, stream) in self.streams.iter().enumerate() {
            let mut body = 0;
            for (c, chunk) in stream.iter().enumerate() {
                for (i, (instr, _)) in chunk.instrs.iter().enumerate() {
                    instr.for_each_read(&tables, |s| reads[s as usize] += 1);
                    let mut defs = 0;
                    let mut out = 0;
                    instr.for_each_def(&tables, |s| {
                        writers[s as usize] += 1;
                        defs += 1;
                        out = s;
                    });
                    if body > 0 {
                        body -= 1;
                    } else {
                        body = instr.region_len(&tables);
                        if section == Cadence::Const as usize
                            && defs == 1
                            && matches!(instr.effect(), Effect::Pure)
                        {
                            sites.push((c, i, out));
                        }
                    }
                }
            }
        }

        // Walk backwards so losing the last reader propagates to the
        // producer's own inputs. Leave unrelated unused slots alone.
        let stream = &self.streams[Cadence::Const as usize];
        let mut unused = FxHashSet::default();
        let mut replacements = Vec::new();
        let mut remove = FxHashSet::default();
        for (c, i, out) in sites.into_iter().rev() {
            if writers[out as usize] != 1 {
                continue;
            }
            let instr = &stream[c].instrs[i].0;
            if unused.contains(&out) {
                remove.insert((c, i));
            } else {
                if !values.contains_key(&out) || matches!(instr, Instr::ConstArray { .. }) {
                    continue;
                }
                replacements.push((c, i, out));
            }
            instr.for_each_read(&tables, |s| {
                reads[s as usize] -= 1;
                if reads[s as usize] == 0 {
                    unused.insert(s);
                }
            });
        }
        for (c, i, out) in replacements.into_iter().rev() {
            let (shape, values) = values.remove(&out).expect("one site per slot");
            let data = self.tables.const_data.len() as u32;
            self.tables
                .const_data
                .push(ConstArrayData { shape, values });
            self.streams[Cadence::Const as usize][c].instrs[i].0 = Instr::ConstArray { data, out };
        }
        if !remove.is_empty() {
            for (c, chunk) in self.streams[Cadence::Const as usize].iter_mut().enumerate() {
                let mut index = 0..;
                chunk
                    .instrs
                    .retain(|_| !remove.contains(&(c, index.next().unwrap())));
            }
        }
    }

    fn fold_const_observed_uncached(&self, name: &str) -> Option<(DimU, Arc<Vec<f64>>)> {
        if self.obs_tier.get(name) != Some(&Cadence::Const) {
            return None;
        }
        if !matches!(self.obs_defined.get(name), Some(ObsVal::Taped(_))) {
            return None;
        }
        let rule = self
            .observed_rules
            .iter()
            .find(|r| observed_rule_var(r) == name)?;
        // The observeds the rule reads, each by its own build-time value.
        let mut reads: HashSet<String> = HashSet::new();
        collect_variable_names(observed_rule_body(rule), &mut reads);
        let mut names: Vec<&String> = reads
            .iter()
            .filter(|r| r.as_str() != name && self.obs_defined.contains_key(r.as_str()))
            .collect();
        names.sort();
        let mut values = self.known_inputs(names)?;
        // A baked parameter is build-time data (`baked_params`); any other is
        // constant only until the caller changes it, so is not.
        let mut baked: Vec<&String> = reads
            .iter()
            .filter(|r| self.baked_params.contains_key(r.as_str()))
            .collect();
        baked.sort();
        for p in baked {
            let x = ndarray::ArrayD::from_elem(ndarray::IxDyn(&[]), self.baked_params[p]);
            values.push((p.clone(), x));
        }
        let inputs: Vec<(&str, &ndarray::ArrayD<f64>)> =
            values.iter().map(|(n, a)| (n.as_str(), a)).collect();
        #[cfg(test)]
        FOLDS.set(FOLDS.get() + 1);
        // No parameters beyond the baked ones.
        let a = eval_standalone_rule(
            rule,
            &inputs,
            &[],
            &[],
            0.0,
            self.const_arrays,
            false,
            self.ops,
            self.passes,
        )
        .ok()?;
        let shape: DimU = a.shape().iter().copied().collect();
        Some((shape, Arc::new(a.iter().copied().collect())))
    }
}

/// Every variable name `expr` mentions (a superset of what it reads: loop
/// symbols are included, and are filtered out by the caller's lookup). A
/// subtree shared by several parents (an expanded template's body) is walked
/// once.
pub(in crate::simulate_array) fn collect_variable_names(expr: &Expr, out: &mut HashSet<String>) {
    fn walk(
        expr: &Expr,
        out: &mut HashSet<String>,
        seen: &mut HashSet<*const crate::types::ExpressionNode>,
    ) {
        match expr {
            Expr::Variable(v) if !out.contains(v) => {
                out.insert(v.clone());
            }
            Expr::Operator(node) => {
                if !seen.insert(std::sync::Arc::as_ptr(node)) {
                    return;
                }
                for a in &node.args {
                    walk(a, out, seen);
                }
                node.for_each_child(&mut |c| walk(c, out, seen));
                // A ragged range reads its offsets factor by name, not through
                // an expression.
                for spec in node.ranges.iter().flat_map(|r| r.values()) {
                    if let Some((offsets, _)) = spec.ragged() {
                        out.insert(offsets.to_string());
                    }
                }
                // A join names its key columns and envelope factors as strings,
                // not as expressions.
                for clause in node.join.iter().flatten() {
                    out.extend(clause.on.iter().flatten().cloned());
                    if let Some(ov) = &clause.overlap {
                        out.extend(ov.src_env.iter().chain(ov.tgt_env.iter()).cloned());
                    }
                }
            }
            _ => {}
        }
    }
    walk(expr, out, &mut HashSet::new());
}

#[cfg(all(test, feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn reseeding_inherits_the_problems_standalone_pass_switches() {
    use crate::problem::{Compiler, ProblemOptions, Remake, esm_problem, remake, solve};
    use serde_json::json;

    let cells = |expr| {
        json!({"op": "faq", "args": [], "output_idx": ["i"],
        "ranges": {"i": {"from": "x"}}, "expr": expr})
    };
    let cumulative = json!({"op": "faq", "args": [], "output_idx": ["i"],
        "ranges": {"i": {"from": "x"}, "j": {"from": "x"}},
        "filter": {"op": "<=", "args": ["j", "i"]}, "expr": 1});
    let count = json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"k": [1, 3]},
    "reduce": "+", "expr": {"op": "ifelse", "args": [
        {"op": "<=", "args": [{"op": "index", "args": [
            {"op": "const", "args": [], "value": [1, 2, 3]}, "k"
        ]}, "t"]}, 1, 0
    ]}});
    let doc = json!({
        "esm": "2.0.0", "metadata": {"name": "ReseedPasses"},
        "index_sets": {"x": {"kind": "interval", "size": 3}},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["x"]}},
            "equations": [
                {"lhs": {"op": "ic", "args": ["u"]}, "rhs": {"op": "+", "args": [cumulative, count]}},
                {"lhs": cells(json!({"op": "D", "args": [{"op": "index", "args": ["u", "i"]}]})),
                 "rhs": cells(json!(0))}
            ]
        }}
    });
    for enabled in [true, false] {
        let passes = PassSwitches::DEFAULT
            .with("count_fold", enabled)
            .unwrap()
            .with("scan_reads", enabled)
            .unwrap();
        let prob = esm_problem(
            &doc,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                passes,
                ..Default::default()
            },
        )
        .expect("builds");
        let remade = remake(
            &prob,
            &Remake {
                tspan: Some((2.0, 3.0)),
                ..Default::default()
            },
        )
        .expect("remakes");
        STANDALONE_PASSES.set(None);
        let solution = solve(&remade, &crate::SolveOptions::default()).expect("solves");
        let (folds, scan_reads) = STANDALONE_PASSES
            .get()
            .expect("reseeding runs a standalone tape");
        assert_eq!((folds > 0, scan_reads), (enabled, enabled));
        assert_eq!(
            solution.state.iter().map(|row| row[0]).collect::<Vec<_>>(),
            [3.0, 4.0, 5.0]
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn recurrence_group_prepare_shares_member_independent_terms() {
    use crate::problem::{Compiler, ProblemOptions};
    use serde_json::json;

    let body_len = |depth| {
        let mut b = json!({"op": "index", "args": ["a", "j"]});
        for _ in 0..depth {
            // Expand f(x) = x*x + sin(j)/8. The sine term reads no group member.
            b = json!({"op": "+", "args": [
                {"op": "*", "args": [b, b]},
                {"op": "/", "args": [{"op": "sin", "args": ["j"]}, 8]}
            ]});
        }
        let cell = |expr| {
            json!({"op": "faq", "args": [], "output_idx": ["j"],
                                 "ranges": {"j": [1, 4]}, "expr": expr})
        };
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "prepare_nested_group"},
            "models": {"M": {
                "variables": {
                    "a": {"type": "unknown", "shape": ["j"]},
                    "b": {"type": "unknown", "shape": ["j"]}
                },
                "equations": [
                    {"lhs": "a", "rhs": cell(json!({"op": "ifelse", "args": [
                        {"op": "==", "args": ["j", 1]}, 0.5,
                        {"op": "index", "args": ["b", {"op": "-", "args": ["j", 1]}]}
                    ]}))},
                    {"lhs": "b", "rhs": cell(b)}
                ]
            }}
        });
        let mut opts = ProblemOptions {
            compiler: Some(Compiler::Native),
            build_pipeline: true,
            ..Default::default()
        };
        let before = SWEEP_BODY_INSTRS.get();
        let built = crate::prepare::run_build_pipeline(&doc, 0.0, &mut opts, false)
            .expect("prepares")
            .expect("runs preparation");
        assert!(built.refused.is_none());
        assert!(built.products.fields.contains_key("b"));
        SWEEP_BODY_INSTRS.get() - before
    };
    let (five, six) = (body_len(5), body_len(6));
    assert!(
        five > 0 && six <= five + 4,
        "one level of f: {five} -> {six}"
    );
}
