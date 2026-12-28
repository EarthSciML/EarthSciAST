//! The intermediate equations of an operator model (esm-spec §6.4,
//! "Intermediate equations").
//!
//! An observed unknown of an operator model B that depends on `_var` exists
//! once per ODE state of the system A that `operator_compose` puts B onto:
//! `Advection.flux` becomes `Advection.Chemistry.O3.flux` for the state
//! `Chemistry.O3`. The instances are made when the entry is applied
//! ([`expand_entry`]) and follow their state when a later entry merges it away
//! ([`follow_merges`]); once every entry has run, the authored names are
//! resolved ([`Names::resolve_blocks`]). What stands before the entries in the
//! flatten, and `validate`, take the names from a trial run ([`preview`]).

use super::{
    CouplingEntry, EsmFile, Expr, FlatEq, FlattenError, IndexMap, ModelVariable, SystemBlock,
    VAR_PLACEHOLDER, apply_coupling_entries, collect_component_systems, compose_dependent,
    composed_pair, extract_ic_target, rename_names, retarget_connector, retarget_merged_names,
    without_coupling_warnings,
};
use crate::classification::{LhsFormRef, lhs_form_ref};
use crate::diagnostic::{codes, err};
use crate::operator_refs::{Instances, OperatorRegistry};
use crate::types::{
    ContinuousEvent, DiscreteEvent, DiscreteEventTrigger, HasSubsystems, VariableMapTransform,
};
use std::collections::{HashMap, HashSet};

/// One operator model with unknowns that depend on `_var`, and the states it
/// is composed onto.
pub(super) struct Expansion {
    /// B's name.
    operator: String,
    /// The current names of the ODE states A had when the entry was applied,
    /// in document order.
    states: Vec<String>,
    /// B's unknowns that depend on `_var`, by namespaced name in declaration
    /// order, each with whether it is an observed.
    unknowns: IndexMap<String, bool>,
}

impl Expansion {
    /// The name of the instance of `unknown` for `state`.
    fn instance(&self, unknown: &str, state: &str) -> String {
        instance_name(&self.operator, unknown, state)
    }

    /// The unknowns that have instances.
    fn observed(&self) -> impl Iterator<Item = &String> {
        self.unknowns
            .iter()
            .filter_map(|(name, observed)| observed.then_some(name))
    }

    fn has_instances(&self, name: &str) -> bool {
        self.unknowns.get(name) == Some(&true)
    }

    fn instances(&self, unknown: &str) -> Vec<String> {
        self.states
            .iter()
            .map(|state| self.instance(unknown, state))
            .collect()
    }
}

/// The name of the instance for `state` of `unknown`, an unknown of `operator`.
fn instance_name(operator: &str, unknown: &str, state: &str) -> String {
    format!("{operator}.{state}.{}", &unknown[operator.len() + 1..])
}

/// How the names of the document's intermediates resolve.
#[derive(Default)]
pub(crate) struct Names {
    /// Every authored name whose intermediate has one instance, onto it.
    pub(super) renames: IndexMap<String, String>,
    /// Every authored name, with its instances in the order of the matched
    /// states ([`super::FlattenMetadata::placeholder_instances`]).
    pub(super) made: IndexMap<String, Vec<String>>,
    /// Every instance, onto its authored name.
    pub(super) authored: IndexMap<String, String>,
    /// Every instance name a merge of its state replaced, onto the instance.
    aliases: IndexMap<String, String>,
}

impl Names {
    /// The names `expansions` leave, `merged` holding what the merges renamed.
    pub(super) fn of(expansions: &[Expansion], merged: &IndexMap<String, String>) -> Self {
        let mut out = Names::default();
        for expansion in expansions {
            for name in expansion.observed() {
                let instances = expansion.instances(name);
                for instance in &instances {
                    out.authored.insert(instance.clone(), name.clone());
                }
                if let [one] = instances.as_slice() {
                    out.renames.insert(name.clone(), one.clone());
                }
                out.made.insert(name.clone(), instances);
            }
        }
        for (gone, name) in merged {
            if out.authored.contains_key(name) {
                out.aliases.insert(gone.clone(), name.clone());
            }
        }
        out
    }

    /// Every name an instance can be read by.
    pub(crate) fn instances(&self) -> impl Iterator<Item = &String> {
        self.authored.keys().chain(self.aliases.keys())
    }

    /// The authored names, none of which the flattened system has.
    pub(super) fn gone(&self) -> impl Iterator<Item = &String> {
        self.made.keys()
    }

    /// Every authored name that names no one instance: it has several, or none.
    fn ambiguous(&self) -> impl Iterator<Item = (&String, &Vec<String>)> {
        self.made
            .iter()
            .filter(|(_, instances)| instances.len() != 1)
    }

    /// Resolve the authored names the blocks read.
    pub(super) fn resolve_blocks(&self, blocks: &mut [SystemBlock]) -> Result<(), FlattenError> {
        retarget_merged_names(blocks, &self.renames);
        if self.ambiguous().next().is_some() {
            for block in blocks.iter() {
                check_block(self, block)?;
            }
        }
        Ok(())
    }

    fn check<'n>(
        &self,
        names: impl IntoIterator<Item = &'n String>,
        place: &str,
    ) -> Result<(), FlattenError> {
        // The names come from a set: report the first in document order.
        let read: HashSet<&String> = names.into_iter().collect();
        let Some((name, instances)) = self.ambiguous().find(|(n, _)| read.contains(n)) else {
            return Ok(());
        };
        if instances.is_empty() {
            return Err(FlattenError::Placeholder(err(
                codes::UNRESOLVED_SCOPED_REF,
                format!(
                    "{place} gives the name '{name}', an intermediate that depends on `_var` and \
                     has no instance: no state was matched (esm-spec §6.4)"
                ),
            )));
        }
        Err(FlattenError::Placeholder(err(
            codes::PLACEHOLDER_INSTANCE_AMBIGUOUS,
            format!(
                "{place} gives the authored name '{name}', an intermediate that depends on \
                 `_var` and has one instance per matched state (esm-spec §6.4). Name one of: {}",
                instances.join(", ")
            ),
        )))
    }
}

/// Insert every name `expr` reads, those of its `join` clauses included. A
/// node shared within the expression is walked once.
fn collect_names(
    expr: &Expr,
    seen: &mut HashSet<*const crate::ExpressionNode>,
    names: &mut HashSet<String>,
) {
    match expr {
        Expr::Variable(name) => {
            names.insert(name.clone());
        }
        Expr::Operator(node) if seen.insert(std::sync::Arc::as_ptr(node)) => {
            for clause in node.join.iter().flatten() {
                let joined = std::cell::RefCell::new(&mut *names);
                clause.map_reference_names(|n| {
                    joined.borrow_mut().insert(n.clone());
                    n.clone()
                });
            }
            node.for_each_child(&mut |child| collect_names(child, seen, names));
        }
        _ => {}
    }
}

fn names_of<'e>(exprs: impl IntoIterator<Item = &'e Expr>) -> HashSet<String> {
    let (mut seen, mut names) = (HashSet::new(), HashSet::new());
    for expr in exprs {
        collect_names(expr, &mut seen, &mut names);
    }
    names
}

/// The variable a time-derivative left-hand side differentiates.
fn derivative_target(lhs: &Expr) -> Option<&str> {
    match lhs_form_ref(lhs) {
        LhsFormRef::Derivative(name) => Some(name),
        _ => None,
    }
}

/// Every name an equation of `blocks` differentiates in time, and every species
/// of a reaction system that none of them determines: no left-hand side targets
/// it and no algebraic constraint reads it. The chemistry says nothing about
/// such a species, so what an operator model gives it is its whole tendency
/// (esm-libraries-spec §4.6.1).
fn differentiated(blocks: &[SystemBlock]) -> HashSet<String> {
    let mut states = HashSet::new();
    let mut determined = HashSet::new();
    for FlatEq { eq, .. } in blocks.iter().flat_map(|block| &block.equations) {
        if let Some(name) = derivative_target(&eq.lhs) {
            states.insert(name.to_string());
        } else if let Some(name) = compose_dependent(&eq.lhs) {
            determined.insert(name.to_string());
        } else if extract_ic_target(&eq.lhs).is_none() {
            determined.extend(names_of([&eq.lhs, &eq.rhs]));
        }
    }
    let species = blocks.iter().flat_map(|block| &block.species);
    states.extend(species.filter(|name| !determined.contains(*name)).cloned());
    states
}

/// The variables of `block` that `_var` stands for, in document order: its ODE
/// states (esm-spec §6.3.1) and its species without an equation.
fn ode_states(block: &SystemBlock, differentiated: &HashSet<String>) -> Vec<String> {
    block
        .state_vars
        .keys()
        .filter(|name| differentiated.contains(*name))
        .cloned()
        .collect()
}

/// The ODE states of block `a` as the blocks stand now.
pub(super) fn current_ode_states(blocks: &[SystemBlock], a: usize) -> Vec<String> {
    ode_states(&blocks[a], &differentiated(blocks))
}

/// The unknowns of `block` that depend on `_var`: those with a defining
/// equation that reads `_var` or another such unknown.
fn dependent_unknowns(
    block: &SystemBlock,
    differentiated: &HashSet<String>,
) -> IndexMap<String, bool> {
    let states: HashSet<String> = ode_states(block, differentiated).into_iter().collect();
    let observed = |name: &str| block.observed_vars.contains_key(name) && !states.contains(name);
    let mut equations: Vec<(Vec<String>, HashSet<String>)> = Vec::new();
    for FlatEq { eq, .. } in &block.equations {
        let reads = names_of([&eq.lhs, &eq.rhs]);
        let target = compose_dependent(&eq.lhs)
            .map(str::to_string)
            .or_else(|| extract_ic_target(&eq.lhs));
        let defined = match target {
            Some(name) if block.declared_unknowns.contains(&name) => vec![name],
            Some(_) => continue,
            // An algebraic constraint determines the unknowns it mentions that
            // nothing else defines.
            None => reads
                .iter()
                .filter(|name| {
                    block.declared_unknowns.contains(*name)
                        && !observed(name)
                        && !states.contains(*name)
                })
                .cloned()
                .collect(),
        };
        equations.push((defined, reads));
    }
    let mut dependent: HashSet<String> = HashSet::new();
    loop {
        let before = dependent.len();
        for (defined, reads) in &equations {
            if reads.contains(VAR_PLACEHOLDER) || reads.iter().any(|n| dependent.contains(n)) {
                dependent.extend(defined.iter().cloned());
            }
        }
        if dependent.len() == before {
            break;
        }
    }
    block
        .declared_unknowns
        .iter()
        .filter(|name| dependent.contains(*name))
        .map(|name| (name.clone(), observed(name)))
        .collect()
}

/// Whether an equation of `block` reads `_var`.
pub(super) fn reads_placeholder(block: &SystemBlock) -> bool {
    names_of(
        block
            .equations
            .iter()
            .flat_map(|fe| [&fe.eq.lhs, &fe.eq.rhs]),
    )
    .contains(VAR_PLACEHOLDER)
}

/// Note in every block that an `operator_compose` entry has as its second
/// system the unknowns that will have instances: no entry matches them,
/// wherever it stands. Returns every unknown of those blocks that depends on
/// `_var`.
pub(super) fn mark_intermediates(
    coupling: &[CouplingEntry],
    blocks: &mut [SystemBlock],
) -> Vec<String> {
    let operators: HashSet<&String> = coupling
        .iter()
        .filter_map(|entry| match entry {
            CouplingEntry::OperatorCompose { systems, .. } => systems.get(1),
            _ => None,
        })
        .collect();
    let marked: Vec<usize> = (0..blocks.len())
        .filter(|&i| operators.contains(&blocks[i].name) && reads_placeholder(&blocks[i]))
        .collect();
    if marked.is_empty() {
        return Vec::new();
    }
    let differentiated = differentiated(blocks);
    let mut dependent = Vec::new();
    for i in marked {
        for (name, observed) in dependent_unknowns(&blocks[i], &differentiated) {
            if observed {
                blocks[i].intermediates.insert(name.clone());
            }
            dependent.push(name);
        }
    }
    dependent
}

/// Whether some equation of `model` or its subsystems reads `_var` and is not
/// one for `_var` itself: without one no unknown depends on `_var`.
fn has_intermediate(model: &crate::Model) -> bool {
    model.equations.iter().any(|eq| {
        let target = compose_dependent(&eq.lhs)
            .map(str::to_string)
            .or_else(|| extract_ic_target(&eq.lhs));
        target.as_deref() != Some(VAR_PLACEHOLDER)
            && names_of([&eq.lhs, &eq.rhs]).contains(VAR_PLACEHOLDER)
    }) || model
        .inline_subsystems()
        .any(|(_, sub)| has_intermediate(sub))
}

/// The names the intermediates of `blocks` have once every `operator_compose`
/// entry has run, from a trial run of those entries on a copy. `blocks` stand as
/// collected; `None` when no unknown depends on `_var`.
pub(super) fn preview(
    file: &EsmFile,
    blocks: &[SystemBlock],
    operators: &Instances,
) -> Result<Option<Names>, FlattenError> {
    let Some(coupling) = &file.coupling else {
        return Ok(None);
    };
    let mut trial = blocks.to_vec();
    if mark_intermediates(coupling, &mut trial).is_empty() {
        return Ok(None);
    }
    let mut file = file.clone();
    file.coupling = Some(
        coupling
            .iter()
            .filter(|entry| matches!(entry, CouplingEntry::OperatorCompose { .. }))
            .cloned()
            .collect(),
    );
    let outcome = without_coupling_warnings(|| {
        apply_coupling_entries(&file, &mut trial, &IndexMap::new(), operators)
    })?;
    Ok(Some(outcome.intermediates))
}

/// What `validate`'s reference walk has to know of a document's intermediates.
#[derive(Default)]
pub(crate) struct DocumentIntermediates {
    /// Every unknown that depends on `_var`, by its authored flattened name.
    pub(crate) dependent: Vec<String>,
    /// How the instances are named. Empty when the coupling is refused:
    /// flatten reports why.
    pub(crate) names: Names,
}

/// The intermediates of a document that is not being flattened, from the blocks
/// and entries flatten would apply, so that the two agree on every name.
pub(crate) fn document_intermediates(file: &EsmFile) -> DocumentIntermediates {
    let mut out = DocumentIntermediates::default();
    let (Some(coupling), Some(models)) = (&file.coupling, &file.models) else {
        return out;
    };
    let any = coupling.iter().any(|entry| {
        matches!(entry, CouplingEntry::OperatorCompose { systems, .. }
            if systems.get(1).and_then(|b| models.get(b)).is_some_and(has_intermediate))
    });
    if !any {
        return out;
    }
    let registry = crate::flatten_refs::prepare(file);
    let Ok((_, mut blocks)) = collect_component_systems(file, &registry) else {
        return out;
    };
    let operators = Instances::new(OperatorRegistry::from_json(registry.registry.iter()));
    if let Ok(Some(names)) = preview(file, &blocks, &operators) {
        out.names = names;
    }
    out.dependent = mark_intermediates(coupling, &mut blocks);
    out
}

/// Apply the expansion of the entry that puts block `b` onto block `a`: give
/// every intermediate of `b` that depends on `_var` one instance per ODE state
/// of `a`, and write the clones of `b`'s other `_var` equations, which read
/// them. `None` when `b` has no unknown that depends on `_var`, or `a` no state.
pub(super) fn expand_entry(
    a: usize,
    b: usize,
    blocks: &mut [SystemBlock],
) -> Result<Option<Expansion>, FlattenError> {
    if !reads_placeholder(&blocks[b]) {
        return Ok(None);
    }
    let differentiated = differentiated(blocks);
    let states = ode_states(&blocks[a], &differentiated);
    let unknowns = dependent_unknowns(&blocks[b], &differentiated);
    if states.is_empty() || unknowns.is_empty() {
        return Ok(None);
    }
    let expansion = Expansion {
        operator: blocks[b].name.clone(),
        states,
        unknowns,
    };
    for state in &expansion.states {
        check_scope(&expansion.operator, state, &blocks[b])?;
    }
    if expansion.states.len() > 1 {
        check_repeatable(&expansion, &blocks[b])?;
    }
    expand_block(&expansion, &mut blocks[b]);
    Ok(Some(expansion))
}

/// Remove what no `operator_compose` entry found a state for: the equations on
/// `_var` of the operator models, and their intermediates, which exist zero
/// times. Until every entry has run they take part in the matching, whose report
/// names `_var`, and a later entry may still find them a state.
pub(super) fn drop_unmatched(
    entries: &[CouplingEntry],
    blocks: &mut [SystemBlock],
) -> Vec<Expansion> {
    let mut expansions = Vec::new();
    for entry in entries {
        let CouplingEntry::OperatorCompose { systems, .. } = entry else {
            continue;
        };
        let Some((_, b)) = composed_pair(systems, blocks) else {
            continue;
        };
        if !reads_placeholder(&blocks[b]) {
            continue;
        }
        let expansion = Expansion {
            operator: blocks[b].name.clone(),
            states: Vec::new(),
            unknowns: dependent_unknowns(&blocks[b], &differentiated(blocks)),
        };
        expand_block(&expansion, &mut blocks[b]);
        expansions.push(expansion);
    }
    expansions
}

/// Rename the instances of every state the last entry merged away (`made`)
/// with their state, and return those renames.
pub(super) fn follow_merges(
    expansions: &mut [Expansion],
    made: &IndexMap<String, String>,
    blocks: &mut [SystemBlock],
) -> Result<IndexMap<String, String>, FlattenError> {
    let mut renames = IndexMap::new();
    if made.is_empty() {
        return Ok(renames);
    }
    for expansion in expansions {
        if !expansion
            .states
            .iter()
            .any(|state| made.contains_key(state))
        {
            continue;
        }
        let b = blocks
            .iter()
            .position(|block| block.name == expansion.operator)
            .expect("an expansion names a block");
        let mut survivors: HashSet<String> = expansion
            .states
            .iter()
            .filter(|state| !made.contains_key(*state))
            .cloned()
            .collect();
        // Two states merged into one leave two instances with one definition,
        // and one of them stands for both.
        let mut dropped: HashSet<String> = HashSet::new();
        for state in &mut expansion.states {
            let Some(survivor) = made.get(state) else {
                continue;
            };
            check_scope(&expansion.operator, survivor, &blocks[b])?;
            let repeats = !survivors.insert(survivor.clone());
            let (operator, unknowns) = (&expansion.operator, &expansion.unknowns);
            for (name, _) in unknowns.iter().filter(|(_, observed)| **observed) {
                let gone = instance_name(operator, name, state);
                if repeats {
                    dropped.insert(gone.clone());
                }
                renames.insert(gone, instance_name(operator, name, survivor));
            }
            *state = survivor.clone();
        }
        // Keep the first occurrence of each survivor in document order.
        expansion.states.retain(|state| survivors.remove(state));
        if !dropped.is_empty() {
            blocks[b].equations.retain(|fe| {
                compose_dependent(&fe.eq.lhs).is_none_or(|name| !dropped.contains(name))
            });
        }
    }
    if renames.is_empty() {
        return Ok(renames);
    }
    let renamed = |name: String| renames.get(&name).cloned().unwrap_or(name);
    for block in blocks.iter_mut() {
        if !renames
            .keys()
            .any(|name| block.intermediates.contains(name))
        {
            continue;
        }
        for table in [&mut block.state_vars, &mut block.observed_vars] {
            *table = std::mem::take(table)
                .into_iter()
                .map(|(name, var)| (renamed(name), var))
                .collect();
        }
        block.declared_unknowns = std::mem::take(&mut block.declared_unknowns)
            .into_iter()
            .map(renamed)
            .collect();
        block.intermediates = std::mem::take(&mut block.intermediates)
            .into_iter()
            .map(renamed)
            .collect();
    }
    retarget_merged_names(blocks, &renames);
    Ok(renames)
}

/// The instance scope of `state` starts with the state's component, so the
/// operator model can have no subsystem of that key.
fn check_scope(operator: &str, state: &str, block: &SystemBlock) -> Result<(), FlattenError> {
    let key = state.split('.').next().unwrap_or(state);
    if !block.subsystem_keys.contains(key) {
        return Ok(());
    }
    Err(FlattenError::Placeholder(err(
        codes::PLACEHOLDER_SCOPE_NAME_TAKEN,
        format!(
            "'{operator}.{key}' is a subsystem, and would also begin the instance scope \
             '{operator}.{state}' of the unknowns of '{operator}' that depend on `_var` \
             (esm-spec §6.4). Rename the subsystem"
        ),
    )))
}

/// With several states, everything of B that depends on `_var` is an observed,
/// and no event or update handler of B names one.
fn check_repeatable(expansion: &Expansion, block: &SystemBlock) -> Result<(), FlattenError> {
    let refuse = |message: String| {
        Err(FlattenError::Placeholder(err(
            codes::PLACEHOLDER_UNKNOWN_NOT_REPEATED,
            format!(
                "{message}, and '{}' is composed onto several states: {} (esm-spec §6.4)",
                expansion.operator,
                expansion.states.join(", ")
            ),
        )))
    };
    if let Some((name, _)) = expansion.unknowns.iter().find(|(_, observed)| !**observed) {
        return refuse(format!(
            "'{name}' depends on `_var` and is not an observed unknown"
        ));
    }
    let events = event_names(&block.continuous_events, &block.discrete_events);
    if let Some(name) = expansion.observed().find(|n| events.contains(*n)) {
        return refuse(format!(
            "an event of '{}' reads or sets '{name}', which depends on `_var`",
            expansion.operator
        ));
    }
    for (parameter, var) in &block.parameters {
        let read = update_names(parameter, var);
        if let Some(name) = expansion.observed().find(|n| read.contains(*n)) {
            return refuse(format!(
                "the update of '{parameter}' reads '{name}', which depends on `_var`"
            ));
        }
    }
    Ok(())
}

/// Every name the events read or set.
fn event_names(continuous: &[ContinuousEvent], discrete: &[DiscreteEvent]) -> HashSet<String> {
    let mut exprs: Vec<&Expr> = Vec::new();
    let mut affects = Vec::new();
    for event in continuous {
        exprs.extend(&event.conditions);
        affects.extend(&event.affects);
        affects.extend(event.affect_neg.iter().flatten());
    }
    for event in discrete {
        if let DiscreteEventTrigger::Condition { expression } = &event.trigger {
            exprs.push(expression);
        }
        affects.extend(event.affects.iter().flatten());
    }
    exprs.extend(affects.iter().map(|affect| &affect.rhs));
    let mut names = names_of(exprs);
    names.extend(affects.iter().map(|affect| affect.lhs.clone()));
    names
}

/// Every name the update rules of `parameter` read. A handler's `read_vars`
/// are names of the component that declares the parameter.
fn update_names(parameter: &str, var: &ModelVariable) -> HashSet<String> {
    let (mut seen, mut names) = (HashSet::new(), HashSet::new());
    var.for_each_expression(&mut |expr| collect_names(expr, &mut seen, &mut names));
    let component = parameter.rsplit_once('.').map_or("", |(head, _)| head);
    let handlers = var
        .update
        .iter()
        .flat_map(|update| update.rules())
        .filter_map(|rule| rule.value()?.handler.as_ref());
    for name in handlers.flat_map(|handler| handler.read_vars.iter().flatten()) {
        names.insert(name.clone());
        names.insert(format!("{component}.{name}"));
    }
    names
}

fn expand_block(expansion: &Expansion, block: &mut SystemBlock) {
    // Per state: `_var` and every intermediate, onto the state and its
    // instances.
    let per_state: Vec<(IndexMap<String, String>, HashMap<String, Expr>)> = expansion
        .states
        .iter()
        .map(|state| {
            let renames: IndexMap<String, String> = expansion
                .observed()
                .map(|name| (name.clone(), expansion.instance(name, state)))
                .chain([(VAR_PLACEHOLDER.to_string(), state.clone())])
                .collect();
            let subs = renames
                .iter()
                .map(|(from, to)| (from.clone(), Expr::Variable(to.clone())))
                .collect();
            (renames, subs)
        })
        .collect();
    let rewrite = |expr: &Expr, k: usize| rename_names(expr, &per_state[k].1, &per_state[k].0);

    for table in [&mut block.state_vars, &mut block.observed_vars] {
        if !table.keys().any(|name| expansion.has_instances(name)) {
            continue;
        }
        for (name, var) in std::mem::take(table) {
            if !expansion.has_instances(&name) {
                table.insert(name, var);
                continue;
            }
            for (k, state) in expansion.states.iter().enumerate() {
                let mut var = var.clone();
                var.map_bound_references(&mut |expr| rewrite(expr, k));
                table.insert(expansion.instance(&name, state), var);
            }
        }
    }
    for name in std::mem::take(&mut block.declared_unknowns) {
        if expansion.has_instances(&name) {
            block.declared_unknowns.extend(expansion.instances(&name));
        } else {
            block.declared_unknowns.insert(name);
        }
    }
    for (name, guess) in std::mem::take(&mut block.guesses) {
        if expansion.has_instances(&name) {
            for (k, state) in expansion.states.iter().enumerate() {
                let instance = expansion.instance(&name, state);
                block.guesses.insert(instance, rewrite(&guess, k));
            }
        } else {
            block.guesses.insert(name, guess);
        }
    }
    let equations = std::mem::take(&mut block.equations);
    for fe in equations {
        let intermediate =
            compose_dependent(&fe.eq.lhs).is_some_and(|name| expansion.has_instances(name));
        if !intermediate && !names_of([&fe.eq.lhs, &fe.eq.rhs]).contains(VAR_PLACEHOLDER) {
            block.equations.push(fe);
            continue;
        }
        for k in 0..expansion.states.len() {
            let mut clone = fe.clone();
            clone.eq.lhs = rewrite(&fe.eq.lhs, k);
            clone.map_contributions(|expr| rewrite(expr, k));
            block.equations.push(clone);
        }
    }
    for name in expansion.observed() {
        block.intermediates.extend(expansion.instances(name));
    }
}

/// Refuse an authored name with several instances anywhere in `block`.
fn check_block(names: &Names, block: &SystemBlock) -> Result<(), FlattenError> {
    let name = &block.name;
    for fe in &block.equations {
        names.check(
            &names_of([&fe.eq.lhs, &fe.eq.rhs]),
            &format!("an equation of '{name}'"),
        )?;
    }
    names.check(
        &event_names(&block.continuous_events, &block.discrete_events),
        &format!("an event of '{name}'"),
    )?;
    names.check(block.guesses.keys(), &format!("a guess of '{name}'"))?;
    names.check(
        &names_of(block.guesses.values()),
        &format!("a guess of '{name}'"),
    )?;
    let tables = [&block.state_vars, &block.parameters, &block.observed_vars];
    for (variable, var) in tables.into_iter().flatten() {
        let mut read = update_names(variable, var);
        let mut seen = HashSet::new();
        for bound in [&var.lb, &var.ub].into_iter().flatten() {
            bound.map_references(&mut |expr: &Expr| {
                collect_names(expr, &mut seen, &mut read);
                expr.clone()
            });
        }
        names.check(&read, &format!("the declaration of '{variable}'"))?;
    }
    Ok(())
}

/// `file` with the authored names in its `variable_map` and `couple` entries
/// resolved to instances, or `None` when no entry gives one. The
/// `translate` endpoints are refused before
/// ([`crate::coupling::unresolved_translate_endpoints`]).
pub(super) fn resolve_coupling(
    file: &EsmFile,
    names: &Names,
) -> Result<Option<EsmFile>, FlattenError> {
    let Some(coupling) = file
        .coupling
        .as_ref()
        .filter(|_| names.gone().next().is_some())
    else {
        return Ok(None);
    };
    let renames: IndexMap<String, String> = names
        .renames
        .iter()
        .chain(&names.aliases)
        .map(|(from, to)| (from.clone(), to.clone()))
        .collect();
    let subs: HashMap<String, Expr> = renames
        .iter()
        .map(|(from, to)| (from.clone(), Expr::Variable(to.clone())))
        .collect();
    let mut out = coupling.clone();
    for (i, entry) in out.iter_mut().enumerate() {
        let place = format!("coupling entry {i}");
        match entry {
            CouplingEntry::VariableMap {
                from,
                to,
                transform,
                ..
            } => {
                names.check([&*from, &*to], &place)?;
                for name in [from, to] {
                    if let Some(instance) = renames.get(name) {
                        *name = instance.clone();
                    }
                }
                if let VariableMapTransform::Expression(node) = transform {
                    let expr = Expr::operator(node.clone());
                    names.check(&names_of([&expr]), &place)?;
                    if let Expr::Operator(node_out) = rename_names(&expr, &subs, &renames) {
                        *node = crate::ExpressionNode::clone(&node_out);
                    }
                }
            }
            CouplingEntry::Couple { connector, .. } => {
                let equations = connector.get("equations").and_then(|e| e.as_array());
                for equation in equations.into_iter().flatten() {
                    let mut read: HashSet<String> = ["from", "to"]
                        .iter()
                        .filter_map(|side| equation.get(side)?.as_str())
                        .map(str::to_string)
                        .collect();
                    if let Some(raw) = equation.get("expression")
                        && let Ok(expr) = serde_json::from_value::<Expr>(raw.clone())
                    {
                        read.extend(names_of([&expr]));
                    }
                    names.check(&read, &place)?;
                }
                *connector = retarget_connector(connector, &renames).into_owned();
            }
            _ => {}
        }
    }
    let mut file = file.clone();
    file.coupling = Some(out);
    Ok(Some(file))
}

#[test]
fn follow_merges_skips_unaffected_blocks() {
    let mut expansions = [Expansion {
        operator: "Transport".into(),
        states: vec!["A₊x".into()],
        unknowns: IndexMap::new(),
    }];
    for made in [
        IndexMap::new(),
        IndexMap::from([("B₊y".into(), "A₊x".into())]),
    ] {
        // No block lookup is needed unless a state in this expansion changes.
        let renames = follow_merges(&mut expansions, &made, &mut []).unwrap();
        assert!(renames.is_empty());
        assert_eq!(expansions[0].states, ["A₊x"]);
    }
}
