//! The axes of `_var` (esm-spec §6.4, "Axes of `_var`" and "Another operator
//! model's intermediate"): what an operator model gives a state with more axes
//! than it uses, and what it reads of another operator model of the same system.
//!
//! An equation is read for one state with the state's other axes added to every
//! intermediate, by the rewrite `lift_over` applies to a mounted component
//! ([`crate::lift_over`]). It keeps its references: a definition is lifted once
//! for the added axes, and every copy references the lifted one. The expansion of
//! a reference is read here only to see which axes the reference spans.

use super::placeholder::{dependent_unknowns, differentiated, instance_name, names_of};
use super::{
    CouplingEntry, EsmFile, Expr, FlatEq, FlattenError, IndexMap, ModelVariable, SystemBlock,
    TermOrigin, VAR_PLACEHOLDER, composed_pair, resolve_renamed,
};
use crate::Model;
use crate::diagnostic::{codes, err};
use crate::lift_over::{
    LiftedDefinitions, Placement, lift_for_state, replicate_default, spanned_shapes, state_table,
};
use crate::operator_refs::{Instances, OperatorRegistry};
use crate::types::HasSubsystems;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

type Shapes = HashMap<String, Vec<String>>;

/// The operator models of a document's `operator_compose` entries.
#[derive(Clone, Default)]
pub(super) struct OperatorModels {
    /// The systems each is composed onto, in entry order. Two that share one are
    /// *peers*.
    targets: IndexMap<String, HashSet<String>>,
    /// The unknowns of each that depend on `_var`, in document order.
    dependent: HashMap<String, Vec<String>>,
    /// Those that have one instance per state, and the operator model of each.
    repeated: IndexMap<String, String>,
    /// The shape and the definition of each dependent unknown, as authored.
    shapes: HashMap<String, Option<Vec<String>>>,
    definitions: HashMap<String, Expr>,
    /// The declared shape of `_var`, by the path of a model or subsystem.
    declared: IndexMap<String, Vec<String>>,
    /// The index sets of each operator model's declarations, `_var`'s included.
    declared_axes: HashMap<String, HashSet<String>>,
    /// What the equations of each use, filled on first use.
    uses: HashMap<String, Use>,
    index_sets: Map<String, Value>,
    /// Each scalar state met, with its operator model and the axes that one
    /// declares: its grid is known only after the pointwise lift.
    scalars: Vec<(String, String, Vec<String>)>,
    /// Every instance an operator model reads of a peer, by its name: the
    /// unknown, its state, and the operator model that reads it.
    reads: IndexMap<String, (String, String, String)>,
    /// The definitions lifted for the states with added axes.
    lifted: LiftedDefinitions,
}

/// The index sets an operator model uses, and the most axes its equations give
/// `_var` when it declares none.
#[derive(Clone)]
struct Use {
    axes: HashSet<String>,
    rank: usize,
}

/// Both sides of an equation as JSON, the right side as its contributions.
type Sides = (Value, Vec<Value>);

/// How the equations of an operator model are read for a state of one shape.
pub(super) struct StateFrame {
    added: Vec<String>,
    /// The axes of the state and of every intermediate, the added ones included.
    stored: Shapes,
    /// Each equation read for the state, with the names as authored; `None` for
    /// one that stands as authored.
    equations: Vec<Option<(Expr, Vec<Expr>)>>,
}

fn refusal(code: &'static str, message: String) -> FlattenError {
    FlattenError::Placeholder(err(code, message))
}

impl OperatorModels {
    pub(super) fn of(file: &EsmFile, blocks: &[SystemBlock]) -> Self {
        let mut out = OperatorModels::default();
        for entry in file.coupling.iter().flatten() {
            if let CouplingEntry::OperatorCompose { systems, .. } = entry
                && let Some((a, b)) = composed_pair(systems, blocks)
            {
                let targets = out.targets.entry(blocks[b].name.clone()).or_default();
                targets.insert(blocks[a].name.clone());
            }
        }
        if out.targets.is_empty() {
            return out;
        }
        for name in out.targets.keys() {
            if let Some(model) = file.models.as_ref().and_then(|models| models.get(name)) {
                declared_shapes(model, name, None, &mut out.declared);
            }
        }
        if let Some(sets) = &file.index_sets
            && let Ok(Value::Object(sets)) = serde_json::to_value(sets)
        {
            out.index_sets = sets;
        }
        for block in blocks {
            if !out.targets.contains_key(&block.name) {
                continue;
            }
            let tables = [&block.state_vars, &block.parameters, &block.observed_vars];
            let shapes = tables.into_iter().flat_map(|t| t.values());
            let mut axes: HashSet<String> =
                (shapes.flat_map(|v| v.shape.iter().flatten()).cloned()).collect();
            axes.extend(out.declared_in(&block.name).flatten().cloned());
            out.declared_axes.insert(block.name.clone(), axes);
        }
        out.find_dependent(blocks);
        out
    }

    /// The other operator models composed onto a system `name` is composed onto.
    fn peers<'m>(&'m self, name: &'m str) -> impl Iterator<Item = &'m String> {
        let mine = self.targets.get(name);
        self.targets
            .iter()
            .filter(move |(other, targets)| {
                *other != name && mine.is_some_and(|mine| !mine.is_disjoint(targets))
            })
            .map(|(other, _)| other)
    }

    fn declared_in<'m>(&'m self, name: &'m str) -> impl Iterator<Item = &'m Vec<String>> {
        self.declared
            .iter()
            .filter(move |(path, _)| {
                path.strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
            .map(|(_, shape)| shape)
    }

    /// Find the unknowns that depend on `_var`. One of an operator model does too
    /// when it reads one of a peer.
    fn find_dependent(&mut self, blocks: &[SystemBlock]) {
        let differentiated = differentiated(blocks);
        let operators: Vec<&SystemBlock> = blocks
            .iter()
            .filter(|block| self.targets.contains_key(&block.name))
            .collect();
        let mut found: HashMap<String, IndexMap<String, bool>> = HashMap::new();
        loop {
            let mut now = HashMap::new();
            for block in &operators {
                let others = self
                    .peers(&block.name)
                    .filter_map(|other| found.get(other))
                    .flat_map(|names| names.keys().cloned())
                    .collect();
                let mine = dependent_unknowns(block, &differentiated, &others);
                if !mine.is_empty() {
                    now.insert(block.name.clone(), mine);
                }
            }
            if now == found {
                break;
            }
            found = now;
        }
        self.dependent.clear();
        self.repeated.clear();
        self.shapes.clear();
        self.definitions.clear();
        for block in operators {
            let Some(names) = found.get(&block.name) else {
                continue;
            };
            for (name, observed) in names {
                if *observed {
                    self.repeated.insert(name.clone(), block.name.clone());
                }
                let var = (block.observed_vars.get(name)).or_else(|| block.state_vars.get(name));
                self.shapes
                    .insert(name.clone(), var.and_then(|v| v.shape.clone()));
            }
            self.dependent
                .insert(block.name.clone(), names.keys().cloned().collect());
            for FlatEq { eq, .. } in &block.equations {
                if let Expr::Variable(name) = &eq.lhs
                    && names.contains_key(name)
                {
                    self.definitions.insert(name.clone(), eq.rhs.clone());
                }
            }
        }
    }

    /// The definitions that the equations read per state reference and that no
    /// registry held.
    pub(super) fn lifted_definitions(&self) -> IndexMap<String, Value> {
        self.lifted.made()
    }

    /// Every unknown that depends on `_var`, by operator model.
    pub(super) fn dependent(&self) -> impl Iterator<Item = (&String, &Vec<String>)> {
        self.targets
            .keys()
            .filter_map(|name| self.dependent.get_key_value(name))
    }

    pub(super) fn dependent_of(&self, operator: &str) -> &[String] {
        self.dependent.get(operator).map_or(&[], Vec::as_slice)
    }

    /// Whether `name` is an unknown that has one instance per state.
    pub(super) fn is_repeated(&self, name: &str) -> bool {
        self.repeated.contains_key(name)
    }

    /// The intermediates that the operator model `b` reads per state of its
    /// peers, onto the peer.
    pub(super) fn read_of_peers(&self, b: &str) -> HashMap<&String, &String> {
        let peers: HashSet<&String> = self.peers(b).collect();
        self.repeated
            .iter()
            .filter(|(_, operator)| peers.contains(operator))
            .collect()
    }

    /// Whether a coupling edge that reads `names` into `to` feeds a parameter of
    /// an operator model from an intermediate of a peer. It is then read for each
    /// state, like a read by name.
    pub(super) fn joins(&self, names: &HashSet<String>, to: &str) -> bool {
        let operator = to.split('.').next().unwrap_or(to);
        self.peers(operator)
            .any(|peer| self.dependent_of(peer).iter().any(|n| names.contains(n)))
    }

    /// Note that the operator model `reader` reads the instance of `unknown` for
    /// `state`, and return its name.
    pub(super) fn read(
        &mut self,
        unknown: &str,
        operator: &str,
        state: &str,
        reader: &str,
    ) -> String {
        let name = instance_name(operator, unknown, state);
        self.reads
            .entry(name.clone())
            .or_insert_with(|| (unknown.to_string(), state.to_string(), reader.to_string()));
        name
    }

    /// The new name of every instance read of a peer whose state was merged away
    /// (`made`).
    pub(super) fn follow(&mut self, made: &IndexMap<String, String>) -> IndexMap<String, String> {
        let mut renames = IndexMap::new();
        for (name, (unknown, state, reader)) in std::mem::take(&mut self.reads) {
            let state = resolve_renamed(&state, made).to_string();
            let operator = unknown.split('.').next().unwrap_or(&unknown);
            let now = instance_name(operator, &unknown, &state);
            if now != name {
                renames.insert(name, now.clone());
            }
            self.reads.insert(now, (unknown, state, reader));
        }
        renames
    }

    /// Refuse an instance read of a peer that has none for the state.
    pub(super) fn check_reads(&self, blocks: &[SystemBlock]) -> Result<(), FlattenError> {
        for (name, (_, state, reader)) in &self.reads {
            if !(blocks.iter()).any(|block| block.declared_unknowns.contains(name)) {
                return Err(refusal(
                    codes::UNRESOLVED_SCOPED_REF,
                    format!(
                        "an equation of '{reader}' reads '{name}' for the state '{state}', and \
                         there is no such instance: the operator model that has the \
                         intermediate is not composed onto that state (esm-spec §6.4)"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Refuse a scalar state that the pointwise lift gave a grid without an index
    /// set its operator model declares.
    pub(super) fn check_lifted_axes(
        &self,
        states: &IndexMap<String, ModelVariable>,
        merged: &IndexMap<String, String>,
    ) -> Result<(), FlattenError> {
        for (operator, state, axes) in &self.scalars {
            let state = resolve_renamed(state, merged);
            if let Some(shape) = states.get(state).and_then(|v| v.shape.as_ref())
                && !shape.is_empty()
            {
                check_axes(operator, state, axes, shape)?;
            }
        }
        Ok(())
    }

    /// How the equations of block `b` are read for each of `states`, states of
    /// block `a`: `None` for a state for which they are read as authored. Refuses
    /// a state without an index set that `b` declares for `_var`.
    pub(super) fn frames(
        &mut self,
        a: usize,
        b: usize,
        states: &[String],
        blocks: &[SystemBlock],
        operators: &Instances,
    ) -> Result<Vec<Option<Rc<StateFrame>>>, FlattenError> {
        let operator = &blocks[b].name;
        let mut axes: Vec<String> = Vec::new();
        for axis in self.declared_in(operator).flatten() {
            if !axes.contains(axis) {
                axes.push(axis.clone());
            }
        }
        let mut made: HashMap<Vec<String>, Option<Rc<StateFrame>>> = HashMap::new();
        let mut sides: Option<Vec<Sides>> = None;
        let mut out = Vec::with_capacity(states.len());
        for state in states {
            let shape = (blocks[a].state_vars.get(state))
                .and_then(|v| v.shape.clone())
                .unwrap_or_default();
            if shape.is_empty() {
                if !axes.is_empty() {
                    let state = state.clone();
                    self.scalars.push((operator.clone(), state, axes.clone()));
                }
                out.push(None);
                continue;
            }
            check_axes(operator, state, &axes, &shape)?;
            if let Some(frame) = made.get(&shape) {
                out.push(frame.clone());
                continue;
            }
            let whence = format!(
                "operator_compose({} + {operator}), a state of shape [{}]",
                blocks[a].name,
                shape.join(", ")
            );
            let frame = self
                .frame(b, &shape, blocks, operators, &mut sides, &whence)?
                .map(Rc::new);
            made.insert(shape, frame.clone());
            out.push(frame);
        }
        Ok(out)
    }

    /// The axes of `shape` that `operator` does not use: none when its equations
    /// give `_var` more axes than the others.
    fn added(
        &mut self,
        operator: &str,
        shape: &[String],
        blocks: &[SystemBlock],
        operators: &Instances,
        sides: Option<&[Sides]>,
    ) -> Result<Vec<String>, FlattenError> {
        let known = &self.declared_axes[operator];
        if shape.iter().all(|axis| known.contains(axis)) {
            return Ok(Vec::new());
        }
        if !self.uses.contains_key(operator) {
            let block = (blocks.iter().find(|block| block.name == operator)).expect("a block");
            let read;
            let sides = match sides {
                Some(sides) => sides,
                None => {
                    read = expanded_sides(&block.equations, operators)?;
                    &read
                }
            };
            let mut found = Use {
                axes: known.clone(),
                rank: 0,
            };
            for (lhs, contributions) in sides {
                for side in contributions.iter().chain([lhs]) {
                    note_use(side, &self.index_sets, &mut found);
                }
                if lhs["op"] == "D" && lhs["args"][0] == VAR_PLACEHOLDER {
                    let rank = contributions.iter().map(authored_rank).max();
                    found.rank = found.rank.max(rank.unwrap_or(0));
                }
            }
            if self.declared_in(operator).next().is_some() {
                found.rank = 0;
            }
            self.uses.insert(operator.to_string(), found);
        }
        let found = &self.uses[operator];
        let added: Vec<String> = (shape.iter().filter(|a| !found.axes.contains(*a)))
            .cloned()
            .collect();
        Ok(if found.rank > shape.len() - added.len() {
            Vec::new()
        } else {
            added
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(
        &mut self,
        b: usize,
        shape: &Vec<String>,
        blocks: &[SystemBlock],
        operators: &Instances,
        sides: &mut Option<Vec<Sides>>,
        whence: &str,
    ) -> Result<Option<StateFrame>, FlattenError> {
        let block = &blocks[b];
        let reordered = self.declared_in(&block.name).any(|own| own != shape);
        let known = &self.declared_axes[&block.name];
        if !reordered && shape.iter().all(|axis| known.contains(axis)) {
            return Ok(None);
        }
        if sides.is_none() {
            *sides = Some(expanded_sides(&block.equations, operators)?);
        }
        let sides = sides.as_deref().expect("the sides of every equation");
        let added = self.added(&block.name, shape, blocks, operators, Some(sides))?;
        if added.is_empty() && !reordered {
            return Ok(None);
        }

        // What every dependent unknown gains, of this model and its peers.
        let peers: Vec<String> = self.peers(&block.name).cloned().collect();
        let mut gained: HashMap<String, Vec<String>> = HashMap::new();
        for operator in [&block.name].into_iter().chain(&peers) {
            let more = self.added(operator, shape, blocks, operators, None)?;
            let names = self.dependent_of(operator).iter();
            gained.extend(names.map(|name| (name.clone(), more.clone())));
        }
        let full = self.full_shapes(block, shape, &gained, blocks, operators)?;

        let mut shapes = Shapes::new();
        let mut stored = Shapes::new();
        let mut foreign = HashSet::new();
        for (name, axes) in full {
            let own: Vec<String> = (axes.iter().filter(|a| !added.contains(a)))
                .cloned()
                .collect();
            let placeholder = name == VAR_PLACEHOLDER;
            if own.len() < axes.len() && !placeholder && !gained.contains_key(&name) {
                foreign.insert(name.clone());
            }
            if own.len() < axes.len() || placeholder || gained.contains_key(&name) {
                stored.insert(name.clone(), axes);
            }
            shapes.insert(name, own);
        }

        let placement = Placement {
            axes: &added,
            stored: &stored,
            foreign: &foreign,
            placeholder_rank: None,
        };
        let own = shapes[VAR_PLACEHOLDER].clone();
        let written = self.written_sides(b, blocks, operators.registry())?;
        let mut tables = HashMap::new();
        let mut equations = Vec::with_capacity(written.len());
        for (fe, (lhs, contributions)) in block.equations.iter().zip(&written) {
            // The shape `_var` has where the equation stands.
            let here = self.declared_at(&scope_of(fe, &block.name)).unwrap_or(&own);
            if added.is_empty() && *here == own {
                equations.push(None);
                continue;
            }
            let table = tables.entry(here).or_insert_with(|| {
                let mut shapes = shapes.clone();
                let mut order = here.clone();
                order.extend(own.iter().filter(|axis| !here.contains(axis)).cloned());
                shapes.insert(VAR_PLACEHOLDER.to_string(), order);
                let placement = Placement {
                    placeholder_rank: Some(here.len()),
                    ..placement
                };
                state_table(shapes, &self.index_sets, placement, &self.lifted)
            });
            let mut left = Expr::Integer(0);
            let mut right = Vec::with_capacity(contributions.len());
            for rhs in contributions {
                let mut eq = json!({"lhs": lhs, "rhs": rhs});
                lift_for_state(&mut eq, table, whence).map_err(FlattenError::Placeholder)?;
                left = expression(eq["lhs"].take())?;
                right.push(expression(eq["rhs"].take())?);
            }
            equations.push(Some((left, right)));
        }
        drop(tables);
        Ok(Some(StateFrame {
            added,
            stored,
            equations,
        }))
    }

    /// Both sides of every equation of block `b`, with its references.
    fn written_sides(
        &mut self,
        b: usize,
        blocks: &[SystemBlock],
        registry: &OperatorRegistry,
    ) -> Result<Vec<Sides>, FlattenError> {
        let mut read = |e: &Expr| {
            let written = serde_json::to_value(e).map_err(|why| {
                refusal(codes::LIFT_OVER_UNSUPPORTED, format!("an equation: {why}"))
            })?;
            Ok(self.lifted.resolve(&written, registry, &self.index_sets))
        };
        (blocks[b].equations.iter())
            .map(|fe| {
                let contributions = fe.contributions.iter().map(|c| read(&c.expr));
                let contributions = contributions.collect::<Result<_, FlattenError>>()?;
                Ok((read(&fe.eq.lhs)?, contributions))
            })
            .collect()
    }

    /// The axes of every name the equations of `block` read, directly or through
    /// a definition without a declared shape, for a state of `shape`. An axis that
    /// a dependent unknown gains comes after its own.
    fn full_shapes(
        &self,
        block: &SystemBlock,
        shape: &[String],
        gained: &HashMap<String, Vec<String>>,
        blocks: &[SystemBlock],
        operators: &Instances,
    ) -> Result<Shapes, FlattenError> {
        let mut variables: HashMap<&String, (&ModelVariable, bool)> = HashMap::new();
        let mut definitions: HashMap<&String, &Expr> = HashMap::new();
        for block in blocks {
            for table in [&block.state_vars, &block.parameters, &block.observed_vars] {
                let observed = std::ptr::eq(table, &block.observed_vars);
                variables.extend(table.iter().map(|(n, v)| (n, (v, observed))));
            }
            for FlatEq { eq, .. } in &block.equations {
                if let Expr::Variable(name) = &eq.lhs {
                    definitions.insert(name, &eq.rhs);
                }
            }
        }
        let mut full = Shapes::from([(VAR_PLACEHOLDER.to_string(), shape.to_vec())]);
        let mut undeclared: IndexMap<String, &Expr> = IndexMap::new();
        let mut seen = HashSet::new();
        let sides = block
            .equations
            .iter()
            .flat_map(|fe| [&fe.eq.lhs, &fe.eq.rhs]);
        let mut pending: Vec<String> = names_of(sides).into_iter().collect();
        while let Some(name) = pending.pop() {
            if name == VAR_PLACEHOLDER || !seen.insert(name.clone()) {
                continue;
            }
            let (own, definition) = if let Some(own) = self.shapes.get(&name) {
                (own.clone(), self.definitions.get(&name))
            } else if let Some((var, observed)) = variables.get(&name) {
                let definition = observed.then(|| definitions.get(&name).copied()).flatten();
                (var.shape.clone(), definition)
            } else {
                continue;
            };
            match (own, definition) {
                (None, Some(definition)) => {
                    pending.extend(names_of([definition]));
                    undeclared.insert(name, definition);
                }
                (own, _) => {
                    let mut axes = own.unwrap_or_default();
                    axes.extend(gained.get(&name).into_iter().flatten().cloned());
                    full.insert(name, axes);
                }
            }
        }
        if undeclared.is_empty() {
            return Ok(full);
        }
        let read = expanded(undeclared.values().copied(), operators)?;
        let definitions: Vec<(String, Value)> = undeclared.keys().cloned().zip(read).collect();
        let spanned = spanned_shapes(full.clone(), &definitions);
        for name in undeclared.into_keys() {
            let more = gained.get(&name).map_or(&[][..], Vec::as_slice);
            let own = spanned.get(&name).into_iter().flatten();
            let mut axes: Vec<String> = own.filter(|a| !more.contains(a)).cloned().collect();
            axes.extend(more.iter().cloned());
            full.insert(name, axes);
        }
        Ok(full)
    }

    /// The declared shape of `_var` in the model or subsystem at `path`.
    fn declared_at(&self, path: &str) -> Option<&Vec<String>> {
        let around = path.match_indices('.').map(|(at, _)| &path[..at]);
        let mut paths: Vec<&str> = around.chain([path]).collect();
        paths.reverse();
        paths.into_iter().find_map(|path| self.declared.get(path))
    }
}

impl StateFrame {
    /// Equation `k` read for the state, with the names as authored; `None` when
    /// it stands as authored.
    pub(super) fn equation(&self, k: usize) -> Option<&(Expr, Vec<Expr>)> {
        self.equations[k].as_ref()
    }

    /// The declaration `var` of the unknown `name` with the added axes, an array
    /// default with a copy for every cell of them.
    pub(super) fn declaration(
        &self,
        models: &OperatorModels,
        name: &str,
        var: &ModelVariable,
    ) -> Result<ModelVariable, FlattenError> {
        let mut var = var.clone();
        let Some(shape) = self.stored.get(name).filter(|_| !self.added.is_empty()) else {
            return Ok(var);
        };
        let own = shape.len() - self.added.len();
        if let Some(default) = var.default.take() {
            let default = replicate_default(default, own, &self.added, &models.index_sets);
            var.default = Some(default.map_err(|axis| {
                refusal(
                    codes::LIFT_OVER_UNSUPPORTED,
                    format!(
                        "the array default of '{name}' cannot be replicated over the index set \
                         '{axis}', whose size does not fold to an integer (esm-spec §6.4)"
                    ),
                )
            })?);
        }
        var.shape = Some(shape.clone());
        Ok(var)
    }
}

fn check_axes(
    operator: &str,
    state: &str,
    axes: &[String],
    shape: &[String],
) -> Result<(), FlattenError> {
    let Some(missing) = axes.iter().find(|axis| !shape.contains(axis)) else {
        return Ok(());
    };
    Err(refusal(
        codes::PLACEHOLDER_AXIS_MISSING,
        format!(
            "the operator model '{operator}' declares `_var` over the index set '{missing}', \
             which the state '{state}' of shape [{}] does not have (esm-spec §6.4)",
            shape.join(", ")
        ),
    ))
}

/// The declared shape of `_var` in `model` and in each of its subsystems, by
/// path. A subsystem that declares none has the one around it.
fn declared_shapes(
    model: &Model,
    path: &str,
    around: Option<&Vec<String>>,
    out: &mut IndexMap<String, Vec<String>>,
) {
    let shape = model.placeholder.as_ref().map(|p| &p.shape).or(around);
    if let Some(shape) = shape {
        out.insert(path.to_string(), shape.clone());
    }
    for (name, sub) in model.inline_subsystems() {
        declared_shapes(sub, &format!("{path}.{name}"), shape, out);
    }
}

/// The path of the model or subsystem of `operator` that an equation stands in.
/// One that a coupling entry wrote stands where the name it defines does.
fn scope_of(fe: &FlatEq, operator: &str) -> String {
    let origins = fe.contributions.iter().flat_map(|c| &c.origins);
    for origin in origins {
        if let TermOrigin::Component { component } = origin {
            return component.clone();
        }
    }
    match &fe.eq.lhs {
        Expr::Variable(name) => name.rsplit_once('.').map_or(operator, |(scope, _)| scope),
        _ => operator,
    }
    .to_string()
}

fn expression(json: Value) -> Result<Expr, FlattenError> {
    serde_json::from_value(json).map_err(|why| {
        refusal(
            codes::LIFT_OVER_UNSUPPORTED,
            format!("an equation of an operator model read per cell is no expression: {why}"),
        )
    })
}

/// `exprs` as JSON, every reference expanded (esm-spec §9.6.4 rule 2).
fn expanded<'e>(
    exprs: impl IntoIterator<Item = &'e Expr>,
    operators: &Instances,
) -> Result<Vec<Value>, FlattenError> {
    let exprs: Vec<&Expr> = exprs.into_iter().collect();
    let read: Vec<Value> = exprs.iter().map(|e| json!(e)).collect();
    let registry = operators.registry();
    let reached = registry.reachable(exprs);
    if reached.is_empty() {
        return Ok(read);
    }
    let mut definitions = registry.to_json();
    definitions.retain(|name, _| reached.contains(name));
    let mut doc = json!({"models": {"M": {"operators": definitions, "equations": read}}});
    crate::lower_expression_templates::expand(&mut doc).map_err(FlattenError::Placeholder)?;
    crate::lower_expression_templates::strip_template_origins(&mut doc);
    match doc["models"]["M"]["equations"].take() {
        Value::Array(read) => Ok(read),
        _ => unreachable!("the expansion keeps the list"),
    }
}

fn expanded_sides(equations: &[FlatEq], operators: &Instances) -> Result<Vec<Sides>, FlattenError> {
    let sides = equations.iter().flat_map(|fe| {
        let contributions = fe.contributions.iter().map(|c| &c.expr);
        [&fe.eq.lhs].into_iter().chain(contributions)
    });
    let mut read = expanded(sides, operators)?.into_iter();
    let mut next = || read.next().expect("one result for each side");
    Ok((equations.iter())
        .map(|fe| {
            let lhs = next();
            (lhs, fe.contributions.iter().map(|_| next()).collect())
        })
        .collect())
}

/// Add the index sets the loops of `e` run over, and the subscripts of a gather
/// of `_var`.
fn note_use(e: &Value, index_sets: &Map<String, Value>, found: &mut Use) {
    match e {
        Value::Array(items) => items.iter().for_each(|e| note_use(e, index_sets, found)),
        Value::Object(node) => {
            let mut note = |name: Option<&Value>| {
                if let Some(name) = name.and_then(Value::as_str)
                    && index_sets.contains_key(name)
                {
                    found.axes.insert(name.to_string());
                }
            };
            for range in (node.get("ranges").and_then(Value::as_object))
                .into_iter()
                .flat_map(Map::values)
            {
                note(range.get("from"));
            }
            match node.get("op").and_then(Value::as_str) {
                Some("integral") => ["var", "lower", "upper"].map(|k| note(node.get(k))),
                Some("index") => {
                    if let Some((base, subscripts)) =
                        e["args"].as_array().and_then(|a| a.split_first())
                        && base == VAR_PLACEHOLDER
                    {
                        found.rank = found.rank.max(subscripts.len());
                    }
                    [(); 3]
                }
                _ => [(); 3],
            };
            node.values().for_each(|e| note_use(e, index_sets, found));
        }
        _ => {}
    }
}

/// The axes of an array-valued operand that only elementwise operations stand
/// over.
fn authored_rank(e: &Value) -> usize {
    let list = |key: &str| e.get(key).and_then(Value::as_array).into_iter().flatten();
    let max = |ranks: &mut dyn Iterator<Item = usize>| ranks.max().unwrap_or(0);
    match e.get("op").and_then(Value::as_str) {
        Some("faq") => list("output_idx").count(),
        Some("makearray") => max(&mut list("regions").map(|r| r.as_array().map_or(0, Vec::len))),
        Some(op) if op == "broadcast" || crate::op_registry::is_scalar_operator(op) => {
            max(&mut list("args").map(authored_rank))
        }
        _ => 0,
    }
}
