//! A `lift_over` mount kept as a record (esm-spec §4.7 "Lifting a mounted
//! component over index sets", *Evaluation per cell*).
//!
//! The default load writes the lift into the mounted component's equations
//! ([`crate::lift_over`]). [`crate::load_document_recording_lifts`] keeps a
//! top-level component mounted with `lift_over` as its author wrote it instead,
//! and records the axes it is lifted over
//! ([`crate::EsmFile::lifted_mounts`]). Flattening such a document
//! gives two kinds of system ([`crate::FlattenedSystem::lifted`]):
//!
//! * the host, where every variable of a lifted component has its lifted
//!   shape `H ++ S` and no equation, except an ODE state that a component of
//!   the host is composed onto: the host has it with the terms that component
//!   gives it, and an operator model written for `_var` once for all the states
//!   it is composed onto ([`AppliedOperators`]);
//! * for each list of lift axes, ONE cell of the components lifted over it:
//!   their equations, definitions and references as authored, the couplings
//!   between them applied, and the parameters another component supplies.
//!
//! The cell system evaluated once for each cell of `H` gives the values and
//! the faults of the lifted equations. [`write_lifts`] gives those equations
//! themselves, and refuses a construct the lift cannot express. Emitting the
//! document calls it. Building the whole system does not: every build of a
//! document or a flattened system that records a lift is refused
//! ([`crate::compile_error`]), so none evaluates one cell as if it were the
//! whole component.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::diagnostic::{DiagnosticError, codes, err};
use crate::flatten::{FlattenError, FlattenedSystem, TermOrigin};
use crate::types::{CouplingEntry, EsmFile, Expr, Model, ModelVariable, ReactionSystem, Subsystem};

/// One top-level component mounted with `lift_over` and kept as authored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiftedMount {
    /// The component's key in `models` or `reaction_systems`.
    pub component: String,
    /// The edge's `lift_over`: the lift axes, in order.
    pub over: Vec<String>,
}

/// What supplies a parameter of a [`LiftedCell`] from outside it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellInput {
    /// The value, over the names of the host system.
    pub source: Expr,
    /// `true` when `source` runs over the lift axes in front of the
    /// parameter's own shape, so each cell reads its own part of it; `false`
    /// when every cell reads the same value, which may be held once.
    pub per_cell: bool,
}

/// One cell of the components lifted over the same axes, in the same order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiftedCell {
    /// The lift axes, in order: index sets of the host.
    pub over: Vec<String>,
    /// The components lifted over them, in document order.
    pub components: Vec<String>,
    /// Every variable of those components with its lifted shape, the lift
    /// axes followed by its own: what a host equation, a coupling or an
    /// output reads.
    pub variables: IndexMap<String, ModelVariable>,
    /// The parameters of [`Self::system`] another component supplies. A
    /// parameter not listed has no source per cell (its value is its
    /// `default` or its `update`) and may be held once.
    pub inputs: IndexMap<String, CellInput>,
    /// The observed unknowns of those components that this record leaves out,
    /// from every system: each reads the time derivative of a state that the
    /// host adds terms to, which is known neither here nor in the host, and
    /// nothing in the document reads it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
    /// One cell, flattened: no equation names a lift axis, and operator
    /// references are still references.
    pub system: Box<FlattenedSystem>,
    /// The document [`Self::system`] is the flattening of.
    #[serde(skip)]
    pub document: Box<EsmFile>,
}

/// Operator models written for `_var` (esm-spec §6.4) and the states an
/// `operator_compose` entry puts them onto, with their equations held once
/// instead of written out for each state.
///
/// The system has one state, [`Self::state`], in the place of `_var`: the terms
/// in its equation, with the unknowns they read, are what every state of
/// [`Self::states`] gets with that state read for [`Self::state`]. Those states
/// are states of the system too, whose own equations do not have the terms. An
/// unknown of an operator that reads [`Self::state`], itself or through others,
/// has one value per state; its value for `x` is what §6.4 names the instance
/// for `x`. Models composed onto the same states of one target share an entry,
/// so where one reads another's unknown it reads the value of the same state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedOperators {
    /// The component the operator models are composed onto.
    pub target: String,
    /// The state that stands for each of [`Self::states`]. It has no value of
    /// its own.
    pub state: String,
    /// The shape of every one of the states.
    pub shape: Vec<String>,
    /// The states matched, in the order of the target's ODE states.
    pub states: Vec<String>,
    /// The operator models, in the order of their entries.
    pub operators: Vec<String>,
}

/// Prefix for private variables used to extract the source of a cell input.
const SOURCE_PREFIX: &str = "_lift_source_";

/// The lifts of the top-level model edges, left where they are. An edge whose
/// axes do not read is refused where the lift is applied.
pub(crate) fn edges(document: &Value) -> Vec<LiftedMount> {
    let models = document.get("models").and_then(Value::as_object);
    let lifted = |(name, model): (&String, &Value)| {
        let edge = model.as_object().filter(|o| o.contains_key("ref"))?;
        let over = crate::lift_over::read_axes(edge, name).ok()??;
        Some(LiftedMount {
            component: name.clone(),
            over,
        })
    };
    models.into_iter().flatten().filter_map(lifted).collect()
}

/// Refuse a lift written into the equations of a component that reads another
/// component by name where they cannot say what one cell reads (esm-spec §4.7
/// "Sibling reads"). The rewrite sees one component, so a read of a lifted one
/// would stay on the subscripts of one column, and a bare array of one that is
/// not lifted would stand whole in an equation for one element.
pub(crate) fn refuse_sibling_reads(
    models: Option<&Value>,
    lifts: &[LiftedMount],
) -> Result<(), DiagnosticError> {
    let Some(models) = models.filter(|_| !lifts.is_empty()) else {
        return Ok(());
    };
    refuse_lifted_reads(models, lifts)?;
    refuse_bare_array_reads(models, lifts)
}

fn refuse_lifted_reads(models: &Value, lifts: &[LiftedMount]) -> Result<(), DiagnosticError> {
    for lift in lifts {
        let read = components_read(&models[&lift.component]);
        if let Some(other) = lifts
            .iter()
            .find(|o| o.component != lift.component && read.contains(&o.component))
        {
            return Err(err(
                codes::LIFT_OVER_UNSUPPORTED,
                format!(
                    "'{}', lifted over {:?}, reads a variable of '{}', lifted over {:?}, by name, \
                     which the lifted equations do not express; load with \
                     `load_document_recording_lifts` to evaluate the components per cell, or map the \
                     variable to a parameter with a `variable_map` (esm-spec §4.7)",
                    lift.component, lift.over, other.component, other.over
                ),
            ));
        }
    }
    Ok(())
}

fn refuse_bare_array_reads(models: &Value, lifts: &[LiftedMount]) -> Result<(), DiagnosticError> {
    // The rewrite does not know the shape of a variable of a component that is
    // not lifted, so its bare name would stand for a whole array in an equation
    // for one element.
    let bare: Vec<(&LiftedMount, String)> = lifts
        .iter()
        .flat_map(|lift| {
            let component = &models[&lift.component];
            let own = component.get("subsystems").and_then(Value::as_object);
            let mut reads = BTreeSet::new();
            equation_bare_reads(component, &mut reads);
            reads.retain(|r| {
                r.contains('.')
                    && owner(r) != lift.component
                    && !own.is_some_and(|o| o.contains_key(owner(r)))
            });
            reads.into_iter().map(move |r| (lift, r))
        })
        .collect();
    if bare.is_empty() {
        return Ok(());
    }
    let shapes = crate::lift_over::document_shapes(&json!({"models": models}), &HashMap::new());
    match bare
        .iter()
        .find(|(_, r)| shapes.get(r).is_some_and(|s| !s.is_empty()))
    {
        None => Ok(()),
        Some((lift, read)) => Err(err(
            codes::LIFT_OVER_UNSUPPORTED,
            format!(
                "'{}', lifted over {:?}, reads the whole array '{read}' by its bare name, which \
                 the lifted equations do not express; read it through `index`, load with \
                 `load_document_recording_lifts` to evaluate the component per cell, or map it to a \
                 parameter with a `variable_map` (esm-spec §4.7)",
                lift.component, lift.over
            ),
        )),
    }
}

/// The names the equations of a system and of its subsystems read without a
/// subscript, where the equation computes one element.
fn equation_bare_reads(system: &Value, out: &mut BTreeSet<String>) {
    for equation in system["equations"].as_array().into_iter().flatten() {
        bare_reads(&equation["rhs"], false, out);
    }
    for subsystem in system["subsystems"].as_object().into_iter().flatten() {
        equation_bare_reads(subsystem.1, out);
    }
}

/// `whole` says that the operator around `e` reads it as an array.
fn bare_reads(e: &Value, whole: bool, out: &mut BTreeSet<String>) {
    let each = |key: &str| e[key].as_array().into_iter().flatten();
    match e {
        Value::String(name) if !whole => {
            out.insert(name.clone());
        }
        Value::Object(o) => match o.get("op").and_then(Value::as_str) {
            Some("faq") => {
                for key in ["expr", "filter", "key"] {
                    bare_reads(&e[key], false, out);
                }
            }
            Some("makearray") => each("values").for_each(|v| bare_reads(v, whole, out)),
            Some("index") => each("args")
                .enumerate()
                .for_each(|(i, a)| bare_reads(a, i == 0, out)),
            Some(op) => {
                let elementwise = op == "broadcast" || crate::op_registry::is_scalar_operator(op);
                each("args").for_each(|a| bare_reads(a, whole || !elementwise, out));
            }
            None => {}
        },
        _ => {}
    }
}

/// The blocks whose edges mount a component, with what a message calls one.
const MOUNT_BLOCKS: [(&str, &str); 2] = [
    ("models", "top-level model"),
    ("reaction_systems", "top-level reaction system"),
];

/// The entry of [`MOUNT_BLOCKS`] that holds the component `name`.
fn mount_block(document: &Value, name: &str) -> (&'static str, &'static str) {
    MOUNT_BLOCKS
        .into_iter()
        .find(|(block, _)| document[*block].get(name).is_some())
        .unwrap_or(MOUNT_BLOCKS[0])
}

/// Take `lift_over` off the document's top-level mount edges, before the
/// mounts resolve, and return what they said.
pub(crate) fn take_edges(document: &mut Value) -> Result<Vec<LiftedMount>, DiagnosticError> {
    let mut out: Vec<LiftedMount> = Vec::new();
    for (block, what) in MOUNT_BLOCKS {
        let components = document.get_mut(block).and_then(Value::as_object_mut);
        for (name, component) in components.into_iter().flatten() {
            let Some(edge) = component.as_object_mut().filter(|o| o.contains_key("ref")) else {
                continue;
            };
            if let Some(over) = crate::lift_over::read_axes(edge, &format!("{what} '{name}'"))? {
                edge.remove(crate::lift_over::LIFT_OVER_KEY);
                out.push(LiftedMount {
                    component: name.clone(),
                    over,
                });
            }
        }
    }
    // A lift is recorded by the component's name alone.
    let both = out.iter().find(|lift| {
        MOUNT_BLOCKS
            .iter()
            .all(|(block, _)| document[*block].get(&lift.component).is_some())
    });
    if let Some(lift) = both {
        return Err(err(
            codes::LIFT_OVER_UNSUPPORTED,
            format!(
                "'{}' names both a model and a reaction system, so its lift does not say which \
                 of them it lifts",
                lift.component
            ),
        ));
    }
    Ok(out)
}

/// The checks of the edge that need the mounted component, after the mounts
/// resolved; and the component's `examples`, which do not cross the edge.
pub(crate) fn check_mounts(
    document: &mut Value,
    lifts: &[LiftedMount],
) -> Result<(), DiagnosticError> {
    for lift in lifts {
        let (block, what) = mount_block(document, &lift.component);
        let noun = format!("{what} '{}'", lift.component);
        for axis in &lift.over {
            if document
                .get("index_sets")
                .and_then(|sets| sets.get(axis))
                .is_none()
            {
                return Err(err(
                    codes::UNDEFINED_INDEX_SET,
                    format!("{noun}: lift_over names undeclared index set '{axis}'"),
                ));
            }
        }
        let Some(component) = document
            .get_mut(block)
            .and_then(|m| m.get_mut(&lift.component))
        else {
            continue;
        };
        crate::lift_over::check_kept_component(component, &lift.over, &noun)?;
    }
    Ok(())
}

/// `file` with every recorded lift written into its component's equations: the
/// document the default load gives. `None` when nothing is recorded.
///
/// # Errors
///
/// `lift_over_unsupported` for a construct the lifted equations cannot
/// express.
pub fn write_lifts(file: &EsmFile) -> Result<Option<EsmFile>, DiagnosticError> {
    if file.lifted_mounts.is_empty() {
        return Ok(None);
    }
    let render = |e: serde_json::Error| {
        err(
            codes::LIFT_OVER_UNSUPPORTED,
            format!("writing the recorded lifts: {e}"),
        )
    };
    let mut plain = file.clone();
    plain.lifted_mounts.clear();
    let index_sets = index_sets_value(file).map_err(render)?;
    let env = BTreeMap::new();
    let mut whole = crate::serialize::document_value(&plain).map_err(render)?;
    refuse_lifted_reads(&whole["models"], &file.lifted_mounts)?;
    let received = crate::lower_expression_templates::received_transform_refs(
        whole.as_object().expect("serialized document"),
    );
    for lift in &file.lifted_mounts {
        let (block, what) = mount_block(&whole, &lift.component);
        let mut component = whole[block][&lift.component].clone();
        let axes: Map<String, Value> = [(
            crate::lift_over::LIFT_OVER_KEY.to_string(),
            json!(lift.over),
        )]
        .into_iter()
        .collect();
        // The component's own index sets: the registry without the lift axes.
        let own: Map<String, Value> = index_sets
            .iter()
            .filter(|(k, _)| !lift.over.contains(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        crate::lift_over::apply_mount_lift_over(
            &mut component,
            &axes,
            &own,
            &crate::lift_over::LiftHost {
                index_sets: &index_sets,
                env: &env,
            },
            &format!("{what} '{}'", lift.component),
            received.get(&lift.component).map_or(&[][..], Vec::as_slice),
        )?;
        whole[block][&lift.component] = component;
    }
    refuse_bare_array_reads(&whole["models"], &file.lifted_mounts)?;
    for lift in &file.lifted_mounts {
        let (block, _) = mount_block(&whole, &lift.component);
        let mut component = whole[block][&lift.component].take();
        let operators = component.get_mut("operators").map(Value::take);
        if block == "models" {
            let model: Model = serde_json::from_value(component).map_err(render)?;
            if let Some(models) = &mut plain.models {
                models.insert(lift.component.clone(), model);
            }
        } else {
            let system: ReactionSystem = serde_json::from_value(component).map_err(render)?;
            if let Some(systems) = &mut plain.reaction_systems {
                systems.insert(lift.component.clone(), system);
            }
        }
        if let Some(blocks) = &mut plain.component_templates {
            let key = format!("{block}.{}", lift.component);
            if let Some(operators) = operators {
                blocks.insert(key, operators);
            } else {
                blocks.shift_remove(&key);
            }
        }
    }
    Ok(Some(plain))
}

/// Serializing a document that records a lift would drop it: the emitting
/// functions write the lifts first ([`write_lifts`]).
pub(crate) fn refuse_to_serialize<S: serde::Serializer>(
    _: &[LiftedMount],
    _: S,
) -> Result<S::Ok, S::Error> {
    Err(serde::ser::Error::custom(
        "the document records a `lift_over` mount; `write_lifts` gives the document to emit",
    ))
}

fn index_sets_value(file: &EsmFile) -> Result<Map<String, Value>, serde_json::Error> {
    Ok(match serde_json::to_value(&file.index_sets)? {
        Value::Object(m) => m,
        _ => Map::new(),
    })
}

fn unsupported(message: String) -> FlattenError {
    err(codes::LIFT_OVER_UNSUPPORTED, message).into()
}

/// The top-level component a scoped name belongs to.
fn owner(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

/// A parameter standing for `var` in a system that only reads it.
fn stand_in(var: &ModelVariable, shape: Vec<String>) -> ModelVariable {
    ModelVariable {
        var_type: crate::types::VariableType::Parameter,
        shape: (!shape.is_empty()).then_some(shape),
        default: None,
        default_units: None,
        distribution: None,
        update: None,
        lb: None,
        ub: None,
        ..var.clone()
    }
}

/// What the rest of a document sees of a reaction system: a model of its
/// species and parameters, with no equation.
fn reaction_interface(system: &ReactionSystem) -> Model {
    let mut subsystems = IndexMap::new();
    for (name, sub) in system.subsystems.iter().flatten() {
        if let Subsystem::Inline(sub) = sub {
            let sub = Box::new(reaction_interface(sub));
            subsystems.insert(name.clone(), Subsystem::Inline(sub));
        }
    }
    Model {
        subsystems: (!subsystems.is_empty()).then_some(subsystems),
        ..crate::reactions::reaction_declarations(system)
    }
}

/// A component's variables, by path from its root.
fn variables_of(model: &Model, path: &str, out: &mut Vec<(String, ModelVariable)>) {
    for (name, var) in &model.variables {
        out.push((format!("{path}{name}"), var.clone()));
    }
    for (name, sub) in model.subsystems.iter().flatten() {
        if let Subsystem::Inline(sub) = sub {
            variables_of(sub, &format!("{path}{name}."), out);
        }
    }
}

/// A model of the stand-ins of `vars` (paths from the component's root), and
/// no equation.
fn stand_in_model(vars: Vec<(String, ModelVariable)>) -> Model {
    let mut model = Model::default();
    let mut subs: IndexMap<String, Vec<(String, ModelVariable)>> = IndexMap::new();
    for (path, var) in vars {
        match path.split_once('.') {
            Some((sub, rest)) => subs
                .entry(sub.to_string())
                .or_default()
                .push((rest.to_string(), var)),
            None => {
                model.variables.insert(path, var);
            }
        }
    }
    if !subs.is_empty() {
        model.subsystems = Some(
            subs.into_iter()
                .map(|(k, v)| (k, Subsystem::Inline(Box::new(stand_in_model(v)))))
                .collect(),
        );
    }
    model
}

/// The lifted component that an `operator_compose` entry puts a component which
/// is not lifted onto.
fn composed_onto<'e>(entry: &'e CouplingEntry, over: &HashMap<&str, &[String]>) -> Option<&'e str> {
    match entry {
        CouplingEntry::OperatorCompose { systems, .. } => match systems.as_slice() {
            [a, b] if over.contains_key(a.as_str()) && !over.contains_key(owner(b)) => Some(a),
            _ => None,
        },
        _ => None,
    }
}

/// The name of the component that holds the states [`AppliedOperators`] writes
/// the operators of `target` for: no other component has it.
fn stand_in_name(target: &str, models: &IndexMap<String, Model>, file: &EsmFile) -> String {
    let mut name = format!("{target}_each");
    while models.contains_key(&name)
        || file.reaction_systems.iter().any(|r| r.contains_key(&name))
        || file.data_sources.iter().any(|d| d.contains_key(&name))
    {
        name.push('_');
    }
    name
}

/// Give the stand-in `model` of a component that an operator of the host is
/// composed onto an equation with the value 0 for each of its unknowns
/// (`true`: an ODE state). `operator_compose` then matches what it matches in
/// the component itself, and [`take_zeros`] takes the zeros out.
fn stand_in_equations(component: &str, model: &mut Model, unknowns: &[(String, bool)]) {
    for (name, state) in unknowns {
        let mut scope = &mut *model;
        let mut segments = name[component.len() + 1..].split('.');
        let own = segments.next_back().expect("split returns one segment");
        for sub in segments {
            let Some(Subsystem::Inline(inner)) =
                scope.subsystems.as_mut().and_then(|s| s.get_mut(sub))
            else {
                unreachable!("the stand-in of '{name}' has the subsystems of its path");
            };
            scope = inner;
        }
        scope.variables[own].var_type = crate::types::VariableType::Unknown;
        let variable = Expr::Variable(own.to_string());
        scope.equations.push(crate::types::Equation {
            comment: None,
            lhs: if *state {
                Expr::operator(crate::types::ExpressionNode {
                    op: "D".into(),
                    args: vec![variable],
                    wrt: Some("t".into()),
                    ..Default::default()
                })
            } else {
                variable
            },
            rhs: Expr::Number(0.0),
        });
    }
}

/// Take the zeros of [`stand_in_equations`] out of `flat`. A state that an
/// operator of the host adds to keeps its equation, with the operator's terms
/// alone, and a state in `applied` or `started`, which the host gives a start
/// value, keeps the zero if it has no other term; every other unknown of
/// `components` leaves, with its declaration. Returns the states with host
/// contributions, excluding start-only states.
fn take_zeros(
    flat: &mut FlattenedSystem,
    components: &IndexMap<String, Vec<(String, bool)>>,
    applied: &[AppliedOperators],
    started: &BTreeSet<String>,
) -> Result<BTreeSet<String>, FlattenError> {
    let states: HashMap<&str, bool> = components
        .values()
        .flatten()
        .map(|(name, state)| (name.as_str(), *state))
        .collect();
    let mut kept = BTreeSet::new();
    kept.extend(applied.iter().flat_map(|a| a.states.clone()));
    let stand_ins: BTreeSet<&str> = applied.iter().map(|a| a.state.as_str()).collect();
    let flags = std::mem::take(&mut flat.equation_lifted);
    let equations = std::mem::take(&mut flat.equations);
    let lists = std::mem::take(&mut flat.equation_contributions);
    for (i, (mut equation, mut list)) in equations.into_iter().zip(lists).enumerate() {
        let lifted = flags.get(i).copied();
        let name = crate::flatten::compose_dependent(&equation.lhs).map(str::to_string);
        let state = name.as_deref().and_then(|name| {
            let stand_in = stand_ins.contains(name).then_some(true);
            stand_in.or_else(|| states.get(name).copied())
        });
        if let (Some(name), Some(state)) = (name, state) {
            let zero = |o: &TermOrigin| match o {
                TermOrigin::Component { component } => owner(component) == owner(&name),
                TermOrigin::Coupling { .. } => false,
            };
            let added = list.iter().any(|c| !c.origins.iter().all(zero));
            if !added && !kept.contains(&name) && !started.contains(&name) {
                continue;
            }
            if !state {
                return Err(unsupported(format!(
                    "an `operator_compose` entry adds a term of a component that is not lifted \
                     to '{name}', which is no ODE state of the lifted component"
                )));
            }
            if added {
                list.retain(|c| !c.origins.iter().all(zero));
                let wrapper =
                    crate::flatten::lift_wrapper(&equation.rhs, lifted.unwrap_or_default())
                        .cloned();
                let body = crate::flatten::fold_contributions(&list);
                equation.rhs = crate::flatten::rebuild_body(wrapper, body);
                if !stand_ins.contains(name.as_str()) {
                    kept.insert(name);
                }
            }
        }
        flat.equations.push(equation);
        flat.equation_contributions.push(list);
        flat.equation_lifted.extend(lifted);
    }
    for map in [
        &mut flat.state_variables,
        &mut flat.observed_variables,
        &mut flat.algebraic_variables,
    ] {
        map.retain(|name, _| {
            !states.contains_key(name.as_str()) || kept.contains(name) || started.contains(name)
        });
    }
    Ok(kept)
}

/// Whether `system`, a component as a document writes it, is written for `_var`.
fn reads_placeholder(system: &Value) -> bool {
    let mut names = std::collections::HashSet::new();
    crate::lift_over::names_in(system, &mut names);
    names.contains(crate::flatten::VAR_PLACEHOLDER)
}

/// Refuse what an operator model written for `_var` may not have where its
/// equations are held once: what `operator_compose` would match by another name
/// than `_var`, a start value or an event of `_var`.
fn check_applied(
    entry: &CouplingEntry,
    operator: &str,
    system: &Value,
    unknowns: &IndexMap<String, Vec<(String, bool)>>,
    target: &str,
) -> Result<(), FlattenError> {
    let refuse = |what: String| {
        Err(unsupported(format!(
            "'{operator}' is written for `_var` and composed onto the lifted component \
             '{target}'; the recorded form of a lift does not accept {what} there"
        )))
    };
    if let CouplingEntry::OperatorCompose {
        translate: Some(translate),
        ..
    } = entry
        && translate.as_object().is_none_or(|t| !t.is_empty())
    {
        return refuse("a `translate`".into());
    }
    for key in ["continuous_events", "discrete_events"] {
        if system.get(key).is_some_and(reads_placeholder) {
            return refuse("an event of `_var`".into());
        }
    }
    let equations = system["equations"].as_array().map_or(&[][..], |e| &e[..]);
    let equations: Vec<(Option<String>, std::collections::HashSet<String>)> = equations
        .iter()
        .map(|eq| {
            let mut names = std::collections::HashSet::new();
            crate::lift_over::names_in(eq, &mut names);
            let lhs = serde_json::from_value::<Expr>(eq["lhs"].clone()).ok();
            let of = lhs.as_ref().and_then(crate::flatten::compose_dependent);
            (of.map(str::to_string), names)
        })
        .collect();
    if system["equations"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|eq| eq["lhs"]["op"] == "ic" && reads_placeholder(&eq["lhs"]))
    {
        return refuse("a start value of `_var`".into());
    }
    // An unknown that depends on `_var` takes no part in the matching (§6.4).
    let mut dependent = BTreeSet::from([crate::flatten::VAR_PLACEHOLDER.to_string()]);
    loop {
        let more: Vec<String> = equations
            .iter()
            .filter(|(_, names)| names.iter().any(|n| dependent.contains(n)))
            .filter_map(|(of, _)| of.clone())
            .filter(|of| !dependent.contains(of))
            .collect();
        if more.is_empty() {
            break;
        }
        dependent.extend(more);
    }
    let of_target = unknowns.get(target).into_iter().flatten();
    for of in equations.iter().filter_map(|(of, _)| of.as_deref()) {
        if !dependent.contains(of) && of_target.clone().any(|(n, _)| n[target.len() + 1..] == *of) {
            return refuse(format!(
                "an equation for '{of}' that is matched with '{target}.{of}' by its name; \
                 put it in a component of its own"
            ));
        }
    }
    Ok(())
}

/// Operands differentiated by the structural rules (§4.2). An index
/// selects an element of the tendency without differentiating the subscripts.
fn differentiated_names(v: &Value, out: &mut BTreeSet<String>) {
    if let Some(name) = v.as_str() {
        out.insert(name.to_string());
    } else if v["op"] == "index" {
        differentiated_names(&v["args"][0], out);
    } else if let Some(args) = v["args"].as_array() {
        for arg in args {
            differentiated_names(arg, out);
        }
    }
}

/// The names whose time derivative the right-hand sides of a system read.
fn derivative_reads(v: &Value, rhs: bool, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(node) => {
            if rhs
                && node.get("op").and_then(Value::as_str) == Some("D")
                && node.get("wrt").and_then(Value::as_str).unwrap_or("t") == "t"
            {
                differentiated_names(&v["args"][0], out);
            }
            for (key, child) in node.iter().filter(|(key, _)| *key != "lhs") {
                derivative_reads(child, rhs || key == "rhs" || key == "transform", out);
            }
        }
        Value::Array(items) => items.iter().for_each(|x| derivative_reads(x, rhs, out)),
        _ => {}
    }
}

fn observed_definitions(system: &Value) -> HashMap<&str, &Value> {
    system["equations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|eq| Some((eq["lhs"].as_str()?, &eq["rhs"])))
        .collect()
}

/// As in structural derivative resolution, follow observed definitions until
/// reaching states. A state's own tendency is not differentiated again.
fn split_read(
    definitions: &HashMap<&str, &Value>,
    name: &str,
    split: &BTreeSet<String>,
    mut reads: BTreeSet<String>,
) -> Option<String> {
    let prefix = format!("{name}.");
    let mut seen = BTreeSet::new();
    while let Some(x) = reads.pop_first() {
        if split.contains(&x) || split.contains(&format!("{prefix}{x}")) {
            return Some(x);
        }
        let local = x.strip_prefix(&prefix).unwrap_or(&x);
        if let Some(rhs) = definitions.get(local)
            && seen.insert(x)
        {
            differentiated_names(rhs, &mut reads);
        }
    }
    None
}

/// Every string in `v`, and every key.
fn each_string<'v>(v: &'v Value, f: &mut impl FnMut(&'v str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(items) => items.iter().for_each(|x| each_string(x, f)),
        Value::Object(o) => o.iter().for_each(|(key, x)| {
            f(key);
            each_string(x, f);
        }),
        _ => {}
    }
}

/// Takes out of the lifted component `name`, onto which a component that is
/// not lifted is composed, the observed unknowns that read the time derivative
/// of a state, themselves or through others, and returns them. None is taken
/// where something else reads one of them: the caller then refuses the read.
fn take_unread_derivatives(
    name: &str,
    model: &mut Model,
    whole: &Value,
    split: &BTreeSet<String>,
) -> Vec<String> {
    let system = &whole["models"][name];
    let prefix = format!("{name}.");
    let equations = system["equations"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let definitions = observed_definitions(system);
    let mut taken: BTreeSet<&str> = BTreeSet::new();
    loop {
        let before = taken.len();
        for eq in equations {
            let Some(lhs) = eq["lhs"].as_str().filter(|x| !x.contains('.')) else {
                continue;
            };
            let mut derivatives = BTreeSet::new();
            derivative_reads(&eq["rhs"], true, &mut derivatives);
            let mut reads = split_read(&definitions, name, split, derivatives).is_some();
            each_string(&eq["rhs"], &mut |s| {
                reads |= taken.contains(s.strip_prefix(&prefix).unwrap_or(s));
            });
            if reads {
                taken.insert(lhs);
            }
        }
        if taken.len() == before {
            break;
        }
    }
    let defines = |eq: &Value| eq["lhs"].as_str().is_some_and(|x| taken.contains(x));
    // What the component itself reads, by either name. A test of it runs it alone.
    let mut own: Vec<&Value> = Vec::new();
    for (key, block) in system.as_object().into_iter().flatten() {
        match key.as_str() {
            "tests" | "examples" => {}
            "equations" => own.extend(equations.iter().filter(|e| !defines(e))),
            "variables" => own.extend(block.as_object().into_iter().flat_map(|v| v.values())),
            _ => own.push(block),
        }
    }
    let mut read = false;
    for block in own {
        each_string(block, &mut |s| {
            read |= taken.contains(s.strip_prefix(&prefix).unwrap_or(s));
        });
    }
    // What the others read, by the scoped name.
    let full: BTreeSet<String> = taken.iter().map(|x| format!("{prefix}{x}")).collect();
    for (section, block) in whole.as_object().into_iter().flatten() {
        let systems = block.as_object().filter(|_| section == "models");
        let others: Vec<&Value> = match systems {
            Some(systems) => {
                let others = systems.iter().filter(|(other, _)| *other != name);
                others.map(|(_, v)| v).collect()
            }
            None => vec![block],
        };
        for block in others {
            each_string(block, &mut |s| read |= full.contains(s));
        }
    }
    if read {
        return Vec::new();
    }
    model.equations.retain(|eq| match &eq.lhs {
        Expr::Variable(x) => !taken.contains(x.as_str()),
        _ => true,
    });
    model.variables.retain(|x, _| !taken.contains(x.as_str()));
    full.into_iter().collect()
}

/// The components an entry names.
fn components_of(entry: &CouplingEntry) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    match entry {
        CouplingEntry::OperatorCompose { systems, .. } => {
            out.extend(systems.iter().map(|s| owner(s).to_string()));
        }
        CouplingEntry::Couple {
            systems, connector, ..
        } => {
            out.extend(systems.iter().map(|s| owner(s).to_string()));
            scoped_owners(connector, &mut out);
        }
        CouplingEntry::VariableMap { from, to, .. } => {
            out.insert(owner(from).to_string());
            out.insert(owner(to).to_string());
            if let Ok(v) = serde_json::to_value(entry) {
                scoped_owners(&v["transform"], &mut out);
            }
        }
        _ => {
            if let Ok(v) = serde_json::to_value(entry) {
                scoped_owners(&v, &mut out);
            }
        }
    }
    out
}

fn entry_kind(entry: &CouplingEntry) -> &'static str {
    match entry {
        CouplingEntry::OperatorCompose { .. } => "operator_compose",
        CouplingEntry::Couple { .. } => "couple",
        CouplingEntry::VariableMap { .. } => "variable_map",
        CouplingEntry::OperatorApply { .. } => "operator_apply",
        CouplingEntry::Callback { .. } => "callback",
        CouplingEntry::Event { .. } => "event",
        CouplingEntry::CouplingImport { .. } => "coupling_import",
    }
}

/// The first segment of every scoped name (`A.b`) in `v`.
fn scoped_owners(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::String(s) if s.contains('.') && !s.contains(char::is_whitespace) => {
            out.insert(owner(s).to_string());
        }
        Value::Array(a) => a.iter().for_each(|x| scoped_owners(x, out)),
        Value::Object(o) => o
            .iter()
            .filter(|(k, _)| *k != "description")
            .for_each(|(_, x)| scoped_owners(x, out)),
        _ => {}
    }
}

/// The top-level components a system reads by name: its own subsystems come
/// before a component of the same name.
pub(crate) fn components_read(system: &Value) -> BTreeSet<String> {
    fn walk(
        system: &Value,
        registry: &crate::operator_refs::OperatorRegistry,
        memo: &crate::operator_refs::DependencyMemo,
        out: &mut BTreeSet<String>,
    ) {
        let subsystems = system["subsystems"].as_object();
        let mut read = |site: &Value| {
            if let Ok(expr) = serde_json::from_value::<Expr>(site.clone()) {
                crate::operator_refs::for_each_site_dependency(
                    memo,
                    &expr,
                    registry,
                    &mut |name| {
                        if let Some((head, _)) = name.split_once('.')
                            && !subsystems.is_some_and(|own| own.contains_key(head))
                        {
                            out.insert(head.to_string());
                        }
                    },
                );
            }
        };
        for block in [
            "equations",
            "initialization_equations",
            "constraint_equations",
        ] {
            for eq in system[block].as_array().into_iter().flatten() {
                read(&eq["lhs"]);
                read(&eq["rhs"]);
            }
        }
        for guess in system["guesses"]
            .as_object()
            .into_iter()
            .flat_map(Map::values)
        {
            read(guess);
        }
        for reaction in system["reactions"].as_array().into_iter().flatten() {
            read(&reaction["rate"]);
        }
        for block in ["variables", "parameters"] {
            for var in system[block].as_object().into_iter().flat_map(Map::values) {
                read(&var["lb"]);
                read(&var["ub"]);
                let update = &var["update"];
                for rule in update
                    .as_array()
                    .map_or(std::slice::from_ref(update), Vec::as_slice)
                {
                    read(&rule["when"]);
                    read(&rule["expression"]);
                    for field in ["read_vars", "read_params"] {
                        for name in rule["handler"][field].as_array().into_iter().flatten() {
                            read(name);
                        }
                    }
                    let conversion = &rule["from"]["unit_conversion"];
                    if conversion.is_object() {
                        read(conversion);
                    }
                }
            }
        }
        for sub in subsystems.into_iter().flat_map(Map::values) {
            walk(sub, registry, memo, out);
        }
    }
    let registry = crate::operator_refs::OperatorRegistry::from_json(
        system["operators"].as_object().into_iter().flatten(),
    );
    let mut out = BTreeSet::new();
    walk(system, &registry, &Default::default(), &mut out);
    out
}

/// The owners of the scoped names a system's equations and events write.
fn written_owners(system: &Value, out: &mut BTreeSet<String>) {
    match system {
        Value::Array(a) => a.iter().for_each(|x| written_owners(x, out)),
        Value::Object(o) => {
            for (k, v) in o {
                match k.as_str() {
                    "lhs" | "affects" | "affect" | "affect_neg" => scoped_owners(v, out),
                    _ => written_owners(v, out),
                }
            }
        }
        _ => {}
    }
}

/// Take the start values that the equations `ic(name) = …` of `system` give
/// variables of the components `over` out of it, into `out`.
fn take_starts(system: &mut Value, over: &HashMap<&str, &[String]>, out: &mut BTreeSet<String>) {
    if let Some(equations) = system.get_mut("equations").and_then(Value::as_array_mut) {
        equations.retain(|eq| {
            let name = eq["lhs"]["args"][0].as_str().filter(|n| n.contains('.'));
            match name.filter(|n| eq["lhs"]["op"] == "ic" && over.contains_key(owner(n))) {
                Some(name) => {
                    out.insert(name.to_string());
                    false
                }
                None => true,
            }
        });
    }
    let subsystems = system.get_mut("subsystems").and_then(Value::as_object_mut);
    for system in subsystems.into_iter().flat_map(|s| s.values_mut()) {
        take_starts(system, over, out);
    }
}

/// Flatten a document that records lifts: the host with
/// [`FlattenedSystem::lifted`] filled in.
pub(crate) fn flatten_recorded(file: &EsmFile) -> Result<FlattenedSystem, FlattenError> {
    let render = |e: serde_json::Error| unsupported(format!("a recorded lift: {e}"));
    let over: HashMap<&str, &[String]> = file
        .lifted_mounts
        .iter()
        .map(|l| (l.component.as_str(), l.over.as_slice()))
        .collect();
    let mut plain = file.clone();
    plain.lifted_mounts.clear();
    let mut whole = crate::serialize::document_value(&plain).map_err(render)?;
    let mut models = plain.models.clone().unwrap_or_default();
    // A lifted reaction system stands among the models by what the others see
    // of it; its cell holds it as authored.
    for (name, system) in file.reaction_systems.iter().flatten() {
        if over.contains_key(name.as_str()) {
            let interface = reaction_interface(system);
            whole["models"][name] = serde_json::to_value(&interface).map_err(render)?;
            models.insert(name.clone(), interface);
        }
    }

    // Each variable's shape, by scoped name: a lifted component's as authored
    // (`own`), and every one as the host reads it (`seen`).
    let own = crate::lift_over::document_shapes(&whole, &HashMap::new());
    let lifted_shapes: HashMap<String, Vec<String>> = own
        .iter()
        .filter_map(|(name, shape)| {
            let axes = over.get(owner(name))?;
            Some((name.clone(), [*axes, shape.as_slice()].concat()))
        })
        .collect();
    let seen = crate::lift_over::document_shapes(&whole, &lifted_shapes);

    // The cells: the lifted components, by their axes.
    let mut groups: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    for lift in &file.lifted_mounts {
        match groups.iter_mut().find(|(axes, _)| *axes == lift.over) {
            Some((_, members)) => members.push(lift.component.clone()),
            None => groups.push((lift.over.clone(), vec![lift.component.clone()])),
        }
    }
    let group_of = |component: &str| -> Option<usize> {
        groups
            .iter()
            .position(|(_, members)| members.iter().any(|m| m == component))
    };

    // Each coupling entry belongs to one cell, to the host, or is a map of a
    // host value to a lifted parameter.
    let mut host_coupling: Vec<CouplingEntry> = Vec::new();
    let mut cell_coupling: Vec<Vec<CouplingEntry>> = vec![Vec::new(); groups.len()];
    // The lifted components that an operator of the host is composed onto.
    let mut composed: BTreeSet<String> = BTreeSet::new();
    // Of those entries, the ones whose operator is written for `_var`.
    let mut for_placeholder: Vec<(usize, String, String)> = Vec::new();
    for (i, entry) in file.coupling.iter().flatten().enumerate() {
        let named = components_of(entry);
        let sides: BTreeSet<Option<usize>> = named.iter().map(|c| group_of(c)).collect();
        match (sides.len(), sides.iter().next().copied().flatten()) {
            (1, Some(g)) => cell_coupling[g].push(entry.clone()),
            _ if sides.iter().all(Option::is_none) => host_coupling.push(entry.clone()),
            _ => match entry {
                CouplingEntry::VariableMap { .. } => host_coupling.push(entry.clone()),
                _ if composed_onto(entry, &over).is_some() => {
                    let component = composed_onto(entry, &over).expect("checked");
                    composed.insert(component.to_string());
                    if let CouplingEntry::OperatorCompose { systems, .. } = entry
                        && reads_placeholder(&whole["models"][&systems[1]])
                    {
                        let at = (host_coupling.len(), systems[0].clone(), systems[1].clone());
                        for_placeholder.push(at);
                    }
                    host_coupling.push(entry.clone());
                }
                _ => {
                    return Err(unsupported(format!(
                        "coupling entry {i} ({}) joins {named:?}, which are not all lifted over \
                         the same axes. The recorded form of a lift accepts such an entry only \
                         if it is a `variable_map`, or an `operator_compose` of a lifted \
                         component with one that is not lifted, in this order",
                        entry_kind(entry)
                    )));
                }
            },
        }
    }

    // A component outside reads a lifted one and may give its states their
    // start values; it does not define its variables or change them at an event.
    let mut started = BTreeSet::new();
    for name in models.keys().filter(|n| !over.contains_key(n.as_str())) {
        let mut defined = BTreeSet::new();
        let mut system = whole["models"][name].clone();
        take_starts(&mut system, &over, &mut started);
        written_owners(&system, &mut defined);
        if let Some(lifted) = defined.iter().find(|c| over.contains_key(c.as_str())) {
            return Err(unsupported(format!(
                "'{name}' defines or changes a variable of '{lifted}', a component whose lift is recorded; the recorded form does not accept that yet"
            )));
        }
    }

    let mut applied: Vec<AppliedOperators> = Vec::new();
    // The lifted components whose states the host has too, with their unknowns.
    let mut shared_with: IndexMap<String, Vec<(String, bool)>> = IndexMap::new();
    if !composed.is_empty() || !started.is_empty() {
        let unknowns = crate::flatten::component_unknowns(&plain)?;
        let mut components = composed.clone();
        components.extend(started.iter().map(|x| owner(x).to_string()));
        let reserved: std::collections::HashSet<_> = for_placeholder
            .iter()
            .flat_map(|(_, _, operator)| unknowns.get(operator).into_iter().flatten())
            .map(|(name, _)| name.rsplit('.').next().unwrap())
            .collect();
        for component in components {
            shared_with.insert(component.clone(), unknowns[&component].clone());
        }
        let states: std::collections::HashSet<_> = shared_with
            .values()
            .flatten()
            .filter_map(|(name, state)| state.then_some(name.as_str()))
            .collect();
        if let Some(x) = started.iter().find(|x| !states.contains(x.as_str())) {
            return Err(unsupported(format!(
                "a component that is not lifted gives '{x}' a start value, and it is no ODE \
                 state of its component"
            )));
        }
        for (at, target, operator) in for_placeholder {
            let system = &whole["models"][&operator];
            check_applied(&host_coupling[at], &operator, system, &shared_with, &target)?;
            let component = stand_in_name(&target, &models, file);
            let mut shapes: Vec<(Vec<String>, Vec<String>)> = Vec::new();
            for (name, _) in shared_with[&target].iter().filter(|(_, state)| *state) {
                let shape = seen.get(name).cloned().unwrap_or_default();
                match shapes.iter_mut().find(|(s, _)| *s == shape) {
                    Some((_, states)) => states.push(name.clone()),
                    None => shapes.push((shape, vec![name.clone()])),
                }
            }
            for (k, (shape, states)) in shapes.into_iter().enumerate() {
                let same = |a: &&mut AppliedOperators| {
                    a.target == target && a.shape == shape && a.states == states
                };
                if let Some(a) = applied.iter_mut().find(same) {
                    a.operators.push(operator.clone());
                    continue;
                }
                let mut state = match k {
                    0 => "state".to_string(),
                    _ => format!("state_{}", k + 1),
                };
                // Bare-name fallback must never merge an independent equation.
                while reserved.contains(state.as_str()) {
                    state.push('_');
                }
                applied.push(AppliedOperators {
                    target: target.clone(),
                    state: format!("{component}.{state}"),
                    shape,
                    states,
                    operators: vec![operator.clone()],
                });
            }
            let CouplingEntry::OperatorCompose {
                systems,
                description,
                ..
            } = &mut host_coupling[at]
            else {
                unreachable!("only an `operator_compose` entry is one");
            };
            if description.is_none() {
                *description = Some(format!("operator_compose({})", systems.join(" + ")));
            }
            systems[0] = component;
        }
    }

    // Each lifted component stands in for its lifted fields in the host.
    // Route inbound maps through private parameters so ordinary map substitution
    // leaves the host's reads of the lifted fields intact.
    let mut host = plain.clone();
    if let Some(systems) = &mut host.reaction_systems {
        systems.retain(|name, _| !over.contains_key(name.as_str()));
    }
    if let Some(blocks) = &mut host.component_templates {
        for lift in &file.lifted_mounts {
            if let Some(block) =
                blocks.shift_remove(&format!("reaction_systems.{}", lift.component))
            {
                blocks.insert(format!("models.{}", lift.component), block);
            }
        }
    }
    let mut host_models = models.clone();
    let mut lifted_unknowns = std::collections::HashSet::new();
    for lift in &file.lifted_mounts {
        let mut vars = Vec::new();
        variables_of(&models[&lift.component], "", &mut vars);
        let vars = vars
            .into_iter()
            .map(|(path, var)| {
                let scoped = format!("{}.{path}", lift.component);
                let shape = seen.get(&scoped).cloned().unwrap_or_default();
                if var.var_type == crate::types::VariableType::Unknown {
                    lifted_unknowns.insert(scoped);
                }
                (path, stand_in(&var, shape))
            })
            .collect();
        let mut model = stand_in_model(vars);
        if let Some(unknowns) = shared_with.get(&lift.component) {
            stand_in_equations(&lift.component, &mut model, unknowns);
        }
        host_models.insert(lift.component.clone(), model);
    }
    for a in &applied {
        let component = owner(&a.state);
        let name = a.state[component.len() + 1..].to_string();
        // The states' own declarations differ only in what `_var` does not have:
        // a default, bounds and units.
        let var = ModelVariable {
            var_type: crate::types::VariableType::Unknown,
            shape: (!a.shape.is_empty()).then(|| a.shape.clone()),
            ..Default::default()
        };
        let model = host_models.entry(component.to_string()).or_default();
        model.variables.insert(name, var);
        stand_in_equations(component, model, &[(a.state.clone(), true)]);
    }

    let mut next_name = 0;
    let mut mapped = HashMap::new();
    let mut probes = HashMap::new();
    for entry in &mut host_coupling {
        let CouplingEntry::VariableMap {
            from,
            to,
            transform,
            factor,
            description,
            ..
        } = entry
        else {
            continue;
        };
        let Some((component, path)) = to.split_once('.') else {
            continue;
        };
        if !over.contains_key(component) {
            continue;
        }
        let model = &mut host_models[component];
        let target = if let Some(target) = mapped.get(to) {
            String::clone(target)
        } else {
            let mut scope = &*model;
            let mut segments = path.split('.');
            let name = segments.next_back().expect("split returns one segment");
            for sub in segments {
                let Some(Subsystem::Inline(inner)) =
                    scope.subsystems.as_ref().and_then(|subs| subs.get(sub))
                else {
                    return Err(unsupported(format!(
                        "the source of '{to}' could not be read"
                    )));
                };
                scope = inner;
            }
            let parameter =
                scope.variables.get(name).cloned().ok_or_else(|| {
                    unsupported(format!("the source of '{to}' could not be read"))
                })?;
            let mut fresh = || loop {
                let name = format!("{SOURCE_PREFIX}{next_name}");
                next_name += 1;
                if !model.variables.contains_key(&name) {
                    break name;
                }
            };
            let target = fresh();
            let expression = matches!(transform, crate::types::VariableMapTransform::Expression(_));
            let source = if expression { target.clone() } else { fresh() };
            model.variables.insert(
                target.clone(),
                ModelVariable {
                    // The transform itself decides the source shape.
                    shape: if expression {
                        None
                    } else {
                        parameter.shape.clone()
                    },
                    ..parameter
                },
            );
            if !expression {
                model.variables.insert(
                    source.clone(),
                    ModelVariable {
                        var_type: crate::types::VariableType::Unknown,
                        ..Default::default()
                    },
                );
                model.equations.push(crate::types::Equation {
                    comment: None,
                    lhs: Expr::Variable(source.clone()),
                    rhs: Expr::Variable(target.clone()),
                });
            }
            let target = format!("{component}.{target}");
            mapped.insert(to.clone(), target.clone());
            probes.insert(format!("{component}.{source}"), to.clone());
            target
        };
        if description.is_none() {
            let factor = factor.map(|f| format!(" [factor={f}]")).unwrap_or_default();
            *description = Some(format!("variable_map({from} -> {to}, {transform}){factor}"));
        }
        *to = target;
    }

    // A retained transform still resolves in the receiving component's
    // registry. Keep its definition closure for the normal registry merger.
    if let Some(blocks) = &mut host.component_templates {
        let coupling = json!({ "coupling": host_coupling });
        let received = crate::lower_expression_templates::received_transform_refs(
            coupling.as_object().expect("object"),
        );
        for lift in &file.lifted_mounts {
            let key = format!("models.{}", lift.component);
            if let Some(block) = blocks.get_mut(&key) {
                let refs = received.get(&lift.component).map_or(&[][..], Vec::as_slice);
                let needed =
                    crate::lower_expression_templates::transform_operator_block(block, refs);
                *block = Value::Object(needed);
            }
        }
    }
    host.models = Some(host_models);
    host.coupling = Some(host_coupling);
    let original_maps = (!mapped.is_empty()).then_some((
        file.coupling.as_deref().unwrap_or_default(),
        &lifted_unknowns,
    ));
    let mut flat = crate::flatten::flatten_with_original_maps(&host, original_maps)?;
    let private_targets: HashMap<_, _> =
        mapped.iter().map(|(name, target)| (target, name)).collect();
    flat.metadata
        .bound_inputs
        .retain(|name, _| !private_targets.contains_key(name));
    flat.metadata
        .coupling_rewritten_names
        .retain(|name| !private_targets.contains_key(name));
    for (_, target, _) in &mut flat.metadata.reserved_liftings {
        if let Some(name) = private_targets.get(target) {
            *target = (*name).clone();
        }
    }

    let mut sources = HashMap::new();
    if !probes.is_empty() {
        let axes_of = flat.observed_named_axes();
        let has_flags = !flat.equation_lifted.is_empty();
        let mut flags = std::mem::take(&mut flat.equation_lifted).into_iter();
        let probe_names: std::collections::HashSet<_> = probes.keys().cloned().collect();
        for (equation, contributions) in std::mem::take(&mut flat.equations)
            .into_iter()
            .zip(std::mem::take(&mut flat.equation_contributions))
        {
            let lifted = flags.next();
            if let Expr::Variable(name) = &equation.lhs
                && let Some(target) = probes.remove(name)
            {
                let axes = axes_of.get(name).cloned().unwrap_or_default();
                sources.insert(target, (equation.rhs, axes));
                continue;
            }
            flat.equations.push(equation);
            flat.equation_contributions.push(contributions);
            if has_flags {
                flat.equation_lifted
                    .push(lifted.expect("one flag per equation"));
            }
        }
        if let Some(target) = probes.values().next() {
            return Err(unsupported(format!(
                "the source of '{target}' could not be read"
            )));
        }
        for map in [&mut flat.observed_variables, &mut flat.state_variables] {
            map.retain(|name, _| !probe_names.contains(name));
        }
    }
    let mut left_out = Vec::new();
    let mut shared = BTreeSet::new();
    if !shared_with.is_empty() {
        // Use the actual matches after composition, including translations.
        // A host start alone does not split a state's tendency.
        let split = take_zeros(&mut flat, &shared_with, &applied, &started)?;
        for name in &composed {
            if let Some(model) = models.get_mut(name) {
                let omitted = take_unread_derivatives(name, model, &whole, &split);
                if !omitted.is_empty() {
                    whole["models"][name] = serde_json::to_value(&*model).map_err(render)?;
                    left_out.extend(omitted);
                }
            }
        }
        // What still reads the whole derivative of such a state is read itself.
        let systems = [&whole["models"], &whole["reaction_systems"]];
        let systems = systems.iter().filter_map(|block| block.as_object());
        let coupling = json!({"coupling": file.coupling});
        for (name, system) in systems
            .flatten()
            .map(|(name, system)| (name.as_str(), system))
            .chain([("coupling", &coupling)])
        {
            let mut read = BTreeSet::new();
            derivative_reads(system, false, &mut read);
            if !read.is_empty()
                && let Some(x) = split_read(&observed_definitions(system), name, &split, read)
            {
                return Err(unsupported(format!(
                    "'{name}' reads the time derivative of '{x}', a state of a lifted component \
                     that a component which is not lifted also advances; the recorded form has \
                     no place where the whole derivative is known"
                )));
            }
        }
        shared = split;
        shared.extend(started.iter().cloned());
    }
    flat.applied = applied;
    for map in [
        &mut flat.parameters,
        &mut flat.discrete_parameters,
        &mut flat.brownian_parameters,
    ] {
        map.retain(|name, _| !over.contains_key(owner(name)));
    }

    for ((axes, members), coupling) in groups.iter().zip(cell_coupling) {
        let mut cell = flatten_cell(
            &plain, &models, axes, members, coupling, &whole, &own, &seen, &over, &sources,
        )?;
        check_shared_states(&cell, &shared_with, &shared, &started)?;
        let own = left_out
            .iter()
            .filter(|x| members.iter().any(|m| m == owner(x)));
        cell.left_out = own.cloned().collect();
        flat.lifted.push(cell);
    }
    Ok(flat)
}

/// The couplings inside the cell leave the components `composed`, whose states
/// the host has too, the ODE states the host was given: none is merged away, and none
/// becomes one.
fn check_shared_states(
    cell: &LiftedCell,
    composed: &IndexMap<String, Vec<(String, bool)>>,
    shared: &BTreeSet<String>,
    started: &BTreeSet<String>,
) -> Result<(), FlattenError> {
    let mut starts = cell.system.field_ics.iter().map(|(name, _)| name);
    if let Some(name) = starts.find(|name| started.contains(*name)) {
        return Err(unsupported(format!(
            "'{name}' has a start value of its component and one of a component that is not lifted"
        )));
    }
    let states: BTreeSet<&str> = composed
        .values()
        .flatten()
        .filter_map(|(name, state)| state.then_some(name.as_str()))
        .collect();
    let derived =
        cell.system.equations.iter().filter_map(
            |equation| match crate::classification::lhs_form_ref(&equation.lhs) {
                crate::classification::LhsFormRef::Derivative(name) => Some(name),
                _ => None,
            },
        );
    let changed = derived
        .filter(|name| composed.contains_key(owner(name)))
        .find(|name| !states.contains(name));
    let merged = shared.iter().map(String::as_str).find(|name| {
        cell.variables.contains_key(*name) && !cell.system.state_variables.contains_key(*name)
    });
    match changed.or(merged) {
        None => Ok(()),
        Some(name) => Err(unsupported(format!(
            "another coupling entry changes whether '{name}' is an ODE state of its component, \
             which a component that is not lifted is composed onto"
        ))),
    }
}

/// One cell of the components `members`, lifted over `axes`.
#[allow(clippy::too_many_arguments)]
fn flatten_cell(
    plain: &EsmFile,
    models: &IndexMap<String, Model>,
    axes: &[String],
    members: &[String],
    coupling: Vec<CouplingEntry>,
    whole: &Value,
    own: &HashMap<String, Vec<String>>,
    seen: &HashMap<String, Vec<String>>,
    over: &HashMap<&str, &[String]>,
    sources: &HashMap<String, (Expr, Vec<String>)>,
) -> Result<LiftedCell, FlattenError> {
    let render = |e: serde_json::Error| unsupported(format!("a recorded lift: {e}"));
    // The other components the members read by name.
    let mut read = BTreeSet::new();
    for m in members {
        let authored = match whole["reaction_systems"].get(m) {
            Some(system) => system,
            None => &whole["models"][m],
        };
        read.extend(components_read(authored));
    }
    let is_reactions = |name: &str| {
        plain
            .reaction_systems
            .as_ref()
            .is_some_and(|systems| systems.contains_key(name))
    };
    let mut cell_models: IndexMap<String, Model> = IndexMap::new();
    let mut variables = IndexMap::new();
    let mut outside: Vec<String> = Vec::new();
    let mut stand_ins: Vec<(String, Vec<(String, ModelVariable)>)> = Vec::new();
    for (name, model) in models {
        if members.contains(name) {
            if !is_reactions(name) {
                cell_models.insert(name.clone(), model.clone());
            }
            let mut vars = Vec::new();
            variables_of(model, "", &mut vars);
            for (path, mut var) in vars {
                let name = format!("{name}.{path}");
                var.shape = seen.get(&name).cloned();
                variables.insert(name, var);
            }
        } else if read.contains(name) {
            if let Some(other) = over.get(name.as_str()) {
                return Err(unsupported(format!(
                    "{members:?}, lifted over {axes:?}, read a variable of '{name}', lifted over \
                     {other:?}: a lifted component reads a lifted sibling at its own cell, so \
                     both are lifted over the same axes in the same order (esm-spec §4.7)"
                )));
            }
            let mut vars = Vec::new();
            variables_of(model, "", &mut vars);
            let vars: Vec<(String, ModelVariable)> = vars
                .into_iter()
                .map(|(path, var)| {
                    let full = format!("{name}.{path}");
                    let shape = seen.get(&full).cloned().unwrap_or_default();
                    outside.push(full);
                    let var = stand_in(&var, shape);
                    (path, var)
                })
                .collect();
            cell_models.insert(name.clone(), stand_in_model(vars.clone()));
            stand_ins.push((name.clone(), vars));
        }
    }
    let mut reactions = IndexMap::new();
    let mut lifted_reactions = IndexMap::new();
    for (name, system) in plain.reaction_systems.iter().flatten() {
        if members.contains(name) {
            lifted_reactions.insert(name.clone(), system.clone());
            continue;
        }
        if !read.contains(name) || over.contains_key(name.as_str()) {
            continue;
        }
        // Its species and parameters, read as scalars or over their shapes.
        let mut vars = Vec::new();
        let value = serde_json::to_value(system).map_err(render)?;
        for block in ["species", "parameters"] {
            for (path, decl) in value
                .get(block)
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                let full = format!("{name}.{path}");
                let var: ModelVariable = serde_json::from_value(json!({
                    "type": "parameter",
                    "units": decl.get("units").cloned().unwrap_or(json!("1")),
                }))
                .map_err(render)?;
                let shape = seen.get(&full).cloned().unwrap_or_default();
                outside.push(full);
                vars.push((path.clone(), stand_in(&var, shape)));
            }
        }
        reactions.insert(name.clone(), stand_in_model(vars.clone()));
        stand_ins.push((name.clone(), vars));
    }
    cell_models.extend(reactions);

    let mut document = plain.clone();
    if let Some(blocks) = &mut document.component_templates {
        blocks.retain(|key, _| {
            key.strip_prefix("models.")
                .or_else(|| key.strip_prefix("reaction_systems."))
                .is_some_and(|name| members.iter().any(|m| m == name))
        });
    }
    document.models = Some(cell_models);
    document.reaction_systems = (!lifted_reactions.is_empty()).then_some(lifted_reactions);
    document.coupling = (!coupling.is_empty()).then_some(coupling);
    let mut system = crate::flatten::flatten_impl(&document)?;

    // Keep of the components outside only what the members read.
    let mut used = std::collections::HashSet::new();
    for e in system
        .equations
        .iter()
        .chain(&system.initialization_equations)
    {
        crate::lift_over::names_in(&serde_json::to_value(e).map_err(render)?, &mut used);
    }
    for expr in system
        .field_ics
        .iter()
        .map(|(_, rhs)| rhs)
        .chain(system.guesses.values())
    {
        crate::lift_over::names_in(&serde_json::to_value(expr).map_err(render)?, &mut used);
    }
    for v in system
        .observed_variables
        .values()
        .chain(system.parameters.values())
    {
        crate::lift_over::names_in(&serde_json::to_value(v).map_err(render)?, &mut used);
    }
    if let Some(models) = &mut document.models {
        for (name, mut vars) in stand_ins {
            vars.retain(|(path, _)| used.contains(&format!("{name}.{path}")));
            models.insert(name, stand_in_model(vars));
        }
    }
    let mut inputs = IndexMap::new();
    for name in outside {
        if !used.contains(&name) {
            system.parameters.shift_remove(&name);
            continue;
        }
        let shape = seen.get(&name).cloned().unwrap_or_default();
        if let Some(axis) = shape.iter().find(|a| axes.contains(a)) {
            return Err(unsupported(format!(
                "{members:?} read '{name}', which runs over the lift axis '{axis}' in a \
                 component that is not lifted; map it to a parameter with a `variable_map` \
                 (esm-spec §4.7)"
            )));
        }
        inputs.insert(
            name.clone(),
            CellInput {
                source: Expr::Variable(name),
                per_cell: false,
            },
        );
    }
    for name in variables.keys() {
        let Some((source, found)) = sources.get(name) else {
            continue;
        };
        let shape = own.get(name).cloned().unwrap_or_default();
        let lifted = [axes, shape.as_slice()].concat();
        let per_cell = *found == lifted;
        if !per_cell && *found != shape {
            return Err(err(
                codes::ARRAY_SHAPE_MISMATCH,
                format!(
                    "the source of '{name}' has shape {found:?}; a component lifted over \
                     {axes:?} takes {lifted:?}, or {shape:?} for one value in every cell \
                     (esm-spec §4.7)"
                ),
            )
            .into());
        }
        inputs.insert(
            name.clone(),
            CellInput {
                source: source.clone(),
                per_cell,
            },
        );
    }
    Ok(LiftedCell {
        over: axes.to_vec(),
        components: members.to_vec(),
        variables,
        inputs,
        left_out: Vec::new(),
        system: Box::new(system),
        document: Box::new(document),
    })
}
