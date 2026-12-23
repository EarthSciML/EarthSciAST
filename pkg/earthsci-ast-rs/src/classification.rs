//! Derived variable classification (esm-spec §6.3.1).
//!
//! esm 1.0.0 declares **two** variable types, `unknown` and `parameter`.
//! Everything finer that a solver needs — which unknowns are ODE states, which
//! parameters are Brownian — is DERIVED from the equations and from each
//! parameter's `distribution` / `update`. This module is the single derivation
//! the whole binding shares: **no site may branch on a declared type to answer
//! a derived question**, which is precisely what 1.0.0 removes.
//!
//! Two partitions, pinned by `tests/conformance/classification/`:
//!
//! | Unknowns | |
//! |---|---|
//! | [`ode_states`] | appear under `D(·, t)` on some equation LHS |
//! | [`observed_unknowns`] | defined by a bare-variable LHS (`y ~ f(…)`) |
//! | [`algebraic_unknowns`] | constrained only implicitly (`H*H*SO4 ~ Ksp`) |
//!
//! | Parameters | |
//! |---|---|
//! | [`brownian_parameters`] | `update.kind == "wiener"` |
//! | [`discrete_parameters`] | any OTHER update |
//! | [`sampled_parameters`] | a `distribution` and no update |
//! | [`constant_parameters`] | neither |
//!
//! Both are partitions of the model's declared variables, asserted by
//! [`Classification::assert_partitions`] and by the conformance suite.
//!
//! Every list this module returns is sorted lexicographically by UTF-8 code
//! point, so the answer never depends on `HashMap` iteration order (the
//! conformance goldens compare order-independently for exactly that reason).

use crate::binders::in_left_hand_frame;
use crate::types::{Equation, Expr, HasSubsystems, Model, ModelVariable, VariableType};
use indexmap::IndexMap;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// The `wrt` value naming the independent (time) variable.
const TIME: &str = "t";

/// The derived system kind (esm-spec §6.3.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SystemKind {
    /// Any Brownian parameter.
    Sde,
    /// No time-derivative equation at all.
    Nonlinear,
    /// Everything else.
    #[default]
    Ode,
}

impl SystemKind {
    /// The wire spelling of the kind, as the `system_kind` field carries it.
    pub fn as_str(self) -> &'static str {
        match self {
            SystemKind::Sde => "sde",
            SystemKind::Nonlinear => "nonlinear",
            SystemKind::Ode => "ode",
        }
    }
}

impl std::fmt::Display for SystemKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One model's complete §6.3.1 classification, computed once. Every name list
/// is sorted.
///
/// The free functions below ([`ode_states`], [`brownian_parameters`], …) are
/// thin wrappers over this; build it directly when a caller needs several sets,
/// so the equation walk happens once.
#[derive(Debug, Clone, Default)]
pub struct Classification {
    /// Unknowns appearing under `D(·, t)` on some equation LHS.
    pub ode_states: Vec<String>,
    /// Unknowns defined by a bare-variable OR indexed-variable LHS
    /// (esm-spec §6.3.1) — the semantic "defined by an equation" set.
    pub observed_unknowns: Vec<String>,
    /// The NARROWER set alongside [`Self::observed_unknowns`]: the observed
    /// unknowns whose defining LHS is a BARE variable, so they are eliminable
    /// **by inlining** (esm-spec §6.3.1, "Note that *eliminable* and
    /// *inlineable* are not the same thing"). An ARRAYED definition
    /// (`y[i] ~ f(i)`) is observed too, but it materializes into a buffer its
    /// consumers index rather than being substituted away, so it is NOT here.
    /// Spelled `inlined_unknowns` in the Python oracle; it does not narrow the
    /// §6.3.1 partition, it sits beside it.
    pub inlined_unknowns: Vec<String>,
    /// Unknowns constrained only implicitly.
    pub algebraic_unknowns: Vec<String>,
    /// Parameters whose update is `wiener`.
    pub brownian_parameters: Vec<String>,
    /// Parameters carrying any OTHER update.
    pub discrete_parameters: Vec<String>,
    /// Parameters with a distribution and no update.
    pub sampled_parameters: Vec<String>,
    /// Parameters with neither.
    pub constant_parameters: Vec<String>,
    /// The DERIVED system kind.
    pub system_kind: SystemKind,
    /// Each observed unknown's defining RHS, keyed by the unknown's name — the
    /// 1.0.0 home of what used to sit in `variables[v].expression`.
    pub observed_definitions: BTreeMap<String, Expr>,
}

impl Classification {
    /// Classify one model node. Classification is per MODEL NODE: a subsystem's
    /// equations classify the subsystem's variables, never the parent's.
    pub fn of(model: &Model) -> Classification {
        Self::from_parts(&model.variables, &model.equations)
    }

    /// Classify from the raw parts, for callers holding a variables map and an
    /// equation list rather than a whole [`Model`] (the JSON-level cadence
    /// pass, the flatten/compile pipelines).
    pub fn from_parts(
        variables: &IndexMap<String, ModelVariable>,
        equations: &[Equation],
    ) -> Classification {
        let UnknownPartition {
            unknowns,
            ode_states,
            observed,
            inlined,
            observed_definitions,
        } = UnknownPartition::of(variables, equations);

        // The three sets partition the unknowns, so `algebraic` is exactly what
        // neither of the first two claimed. That also gives an unknown named by
        // NO equation a home — such a model is unbalanced and
        // `equation_count_mismatch` reports it, but it must not fall out of the
        // partition here.
        let algebraic: Vec<String> = unknowns
            .iter()
            .filter(|n| ode_states.binary_search(n).is_err() && !observed.contains(*n))
            .map(|n| (*n).to_string())
            .collect();

        let ParameterPartition {
            brownian,
            discrete,
            sampled,
            constant,
        } = ParameterPartition::of(variables);
        let owned =
            |names: Vec<&str>| -> Vec<String> { names.into_iter().map(str::to_string).collect() };
        let (brownian, discrete, sampled, constant) = (
            owned(brownian),
            owned(discrete),
            owned(sampled),
            owned(constant),
        );

        let system_kind = derive_system_kind(&brownian, equations, &ode_states);

        Classification {
            ode_states: ode_states.into_iter().map(str::to_string).collect(),
            observed_unknowns: observed.into_iter().map(str::to_string).collect(),
            inlined_unknowns: inlined.into_iter().map(str::to_string).collect(),
            algebraic_unknowns: algebraic,
            brownian_parameters: brownian,
            discrete_parameters: discrete,
            sampled_parameters: sampled,
            constant_parameters: constant,
            system_kind,
            observed_definitions: owned_definitions(observed_definitions),
        }
    }

    /// Classify a model held as raw JSON — the form the cadence-partition pass
    /// and the CLI work in.
    ///
    /// Reads only `variables` and `equations`, and IGNORES every other key, so
    /// a model carrying the document registries merged down onto it (as
    /// [`crate::cadence::model_with_loaders`] does) classifies the same as the
    /// bare one.
    ///
    /// A VARIABLE that does not deserialize is an error: mis-reading the
    /// declared type set is exactly the failure this module exists to prevent,
    /// and it would silently classify as "no variables". An individual
    /// EQUATION that does not deserialize is SKIPPED, because the passes that
    /// call this run over partially-lowered intermediate JSON whose
    /// well-formedness is the schema layer's business, not classification's.
    pub fn from_json(model: &serde_json::Value) -> Result<Classification, serde_json::Error> {
        let variables: IndexMap<String, ModelVariable> = match model.get("variables") {
            Some(v) => serde_json::from_value(v.clone())?,
            None => IndexMap::new(),
        };
        let equations: Vec<Equation> = model
            .get("equations")
            .and_then(|v| v.as_array())
            .map(|eqs| {
                eqs.iter()
                    .filter_map(|eq| serde_json::from_value::<Equation>(eq.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        Ok(Classification::from_parts(&variables, &equations))
    }

    /// Membership test for [`Classification::ode_states`].
    pub fn is_ode_state(&self, name: &str) -> bool {
        sorted_contains(&self.ode_states, name)
    }

    /// Membership test for [`Classification::observed_unknowns`].
    pub fn is_observed(&self, name: &str) -> bool {
        sorted_contains(&self.observed_unknowns, name)
    }

    /// Membership test for [`Classification::inlined_unknowns`].
    pub fn is_inlined(&self, name: &str) -> bool {
        sorted_contains(&self.inlined_unknowns, name)
    }

    /// Membership test for [`Classification::brownian_parameters`].
    pub fn is_brownian(&self, name: &str) -> bool {
        sorted_contains(&self.brownian_parameters, name)
    }

    /// Membership test for [`Classification::discrete_parameters`].
    pub fn is_discrete_parameter(&self, name: &str) -> bool {
        sorted_contains(&self.discrete_parameters, name)
    }

    /// Every unknown of the model, sorted — the union of the three unknown
    /// sets.
    pub fn unknowns(&self) -> Vec<String> {
        let mut all: Vec<String> = self
            .ode_states
            .iter()
            .chain(&self.observed_unknowns)
            .chain(&self.algebraic_unknowns)
            .cloned()
            .collect();
        all.sort();
        all
    }

    /// Every parameter of the model, sorted — the union of the four parameter
    /// sets.
    pub fn parameters(&self) -> Vec<String> {
        let mut all: Vec<String> = self
            .brownian_parameters
            .iter()
            .chain(&self.discrete_parameters)
            .chain(&self.sampled_parameters)
            .chain(&self.constant_parameters)
            .cloned()
            .collect();
        all.sort();
        all
    }

    /// Assert the two §6.3.1 partition laws against the model this was derived
    /// from: the three unknown sets partition the unknowns, and the four
    /// parameter sets partition the parameters — both disjointly and totally.
    ///
    /// Returns the first violation as an `Err`, so a caller can surface it as a
    /// diagnostic rather than panicking.
    pub fn assert_partitions(&self, model: &Model) -> Result<(), String> {
        let declared_unknowns: BTreeSet<&str> = model
            .variables
            .iter()
            .filter(|(_, v)| v.var_type == VariableType::Unknown)
            .map(|(k, _)| k.as_str())
            .collect();
        let declared_parameters: BTreeSet<&str> = model
            .variables
            .iter()
            .filter(|(_, v)| v.var_type == VariableType::Parameter)
            .map(|(k, _)| k.as_str())
            .collect();

        let unknown_total: usize =
            self.ode_states.len() + self.observed_unknowns.len() + self.algebraic_unknowns.len();
        let unknown_union: BTreeSet<&str> = self
            .ode_states
            .iter()
            .chain(&self.observed_unknowns)
            .chain(&self.algebraic_unknowns)
            .map(String::as_str)
            .collect();
        if unknown_union.len() != unknown_total {
            return Err("unknown sets overlap: ode_states / observed_unknowns / \
                        algebraic_unknowns must be disjoint"
                .to_string());
        }
        if unknown_union != declared_unknowns {
            return Err(format!(
                "unknown sets do not cover the declared unknowns: got {unknown_union:?}, \
                 declared {declared_unknowns:?}"
            ));
        }

        let param_total: usize = self.brownian_parameters.len()
            + self.discrete_parameters.len()
            + self.sampled_parameters.len()
            + self.constant_parameters.len();
        let param_union: BTreeSet<&str> = self
            .brownian_parameters
            .iter()
            .chain(&self.discrete_parameters)
            .chain(&self.sampled_parameters)
            .chain(&self.constant_parameters)
            .map(String::as_str)
            .collect();
        if param_union.len() != param_total {
            return Err(
                "parameter sets overlap: brownian / discrete / sampled / constant \
                        must be disjoint"
                    .to_string(),
            );
        }
        if param_union != declared_parameters {
            return Err(format!(
                "parameter sets do not cover the declared parameters: got {param_union:?}, \
                 declared {declared_parameters:?}"
            ));
        }
        Ok(())
    }
}

// === The §6.3.1 API =======================================================

/// Unknowns appearing under `D(·, t)` on some equation LHS.
///
/// Names are sorted lexicographically, not in declaration order (API_SPEC.md §5.3).
pub fn ode_states(model: &Model) -> Vec<String> {
    Classification::of(model).ode_states
}

/// Unknowns defined by a bare-variable LHS (`y ~ f(…)`) — eliminable,
/// materializable.
///
/// Names are sorted lexicographically, not in declaration order (API_SPEC.md §5.3).
pub fn observed_unknowns(model: &Model) -> Vec<String> {
    Classification::of(model).observed_unknowns
}

/// The observed unknowns whose defining LHS is a BARE variable — the strict
/// `y ~ f(…)` form that is eliminable by INLINING (esm-spec §6.3.1). An arrayed
/// definition is observed but materializes into a buffer, so it is excluded.
pub fn inlined_unknowns(model: &Model) -> Vec<String> {
    Classification::of(model).inlined_unknowns
}

/// Unknowns constrained only implicitly (`H*H*SO4 ~ Ksp`).
///
/// Names are sorted lexicographically, not in declaration order (API_SPEC.md §5.3).
pub fn algebraic_unknowns(model: &Model) -> Vec<String> {
    Classification::of(model).algebraic_unknowns
}

/// Membership test for [`ode_states`].
pub fn is_ode_state(model: &Model, name: &str) -> bool {
    Classification::of(model).is_ode_state(name)
}

/// Parameters whose `update.kind` is `wiener` — the SDE noise sources.
///
/// Names are sorted lexicographically, not in declaration order (API_SPEC.md §5.3).
pub fn brownian_parameters(model: &Model) -> Vec<String> {
    Classification::of(model).brownian_parameters
}

/// Parameters carrying any OTHER update — piecewise-constant between
/// refreshes.
///
/// Names are sorted lexicographically, not in declaration order (API_SPEC.md §5.3).
pub fn discrete_parameters(model: &Model) -> Vec<String> {
    Classification::of(model).discrete_parameters
}

/// Parameters with a `distribution` and no update — drawn once at setup.
///
/// Names are sorted lexicographically, not in declaration order (API_SPEC.md §5.3).
pub fn sampled_parameters(model: &Model) -> Vec<String> {
    Classification::of(model).sampled_parameters
}

/// Parameters with neither a distribution nor an update — plain constants.
///
/// Names are sorted lexicographically, not in declaration order (API_SPEC.md §5.3).
pub fn constant_parameters(model: &Model) -> Vec<String> {
    Classification::of(model).constant_parameters
}

/// The DERIVED system kind (esm-spec §6.3.1), which a binding uses when the
/// `system_kind` field is absent and checks against when it is present.
pub fn system_kind(model: &Model) -> SystemKind {
    Classification::of(model).system_kind
}

/// Each observed unknown's defining RHS, keyed by name.
///
/// An observed's definition lives in the model's `equations` (esm-spec
/// §6.3.1): the equation whose left-hand side is the bare variable. A
/// right-hand side that reads the loop symbols of an indexed left-hand side
/// stands in them here, so that it can be read without its equation.
pub fn observed_definitions(model: &Model) -> BTreeMap<String, Expr> {
    observed_definitions_of_parts(&model.variables, &model.equations)
}

/// The first cycle a deterministic DFS closes over an observed dependency
/// graph, as the path in traversal order with the entry node repeated to close
/// it (`["a", "b", "a"]`), or `None` when the graph is acyclic.
///
/// Shared by all three sites that need this answer — the `observed_cycle`
/// structural check (esm-spec §4.9.6), `prepare`'s observed ordering, and the
/// array runtime's `dependency_order_observed` — so that a document reaching
/// any of them is told about the SAME cycle, in the same order, in the same
/// shape. They read different inputs (a model's equations, a definition map,
/// a set of lowered rules); agreeing on the walk is what makes their answers
/// comparable.
///
/// `BTreeMap`/`BTreeSet` on both axes is load-bearing, not tidiness: the cycle
/// a diagnostic NAMES is chosen by the traversal order, and hashed iteration
/// would hand a different member of the same cycle to two runs of one binary.
///
/// ITERATIVE. The depth of this walk is the length of the longest observed
/// CHAIN — a property of the document, and unbounded — rather than the
/// expression nesting the schema caps, so a recursive walk would put a
/// stack-overflow abort between a long acyclic mechanism and its clean
/// verdict. Each frame carries the node's own successor cursor, so resuming a
/// parent after a child finishes picks up exactly where it left off.
pub(crate) fn first_observed_cycle(
    deps: &BTreeMap<String, BTreeSet<String>>,
) -> Option<Vec<String>> {
    const ON_CHAIN: u8 = 1;
    const FINISHED: u8 = 2;
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();

    for root in deps.keys() {
        if state.contains_key(root.as_str()) {
            continue;
        }
        state.insert(root.as_str(), ON_CHAIN);
        let mut chain: Vec<&str> = vec![root.as_str()];
        // One cursor per chain entry: an iterator over that node's successors.
        let mut cursors: Vec<std::collections::btree_set::Iter<'_, String>> =
            vec![empty_successors(deps, root.as_str())];
        while let Some(&name) = chain.last() {
            match cursors.last_mut().and_then(Iterator::next) {
                None => {
                    state.insert(name, FINISHED);
                    chain.pop();
                    cursors.pop();
                }
                Some(successor) => match state.get(successor.as_str()).copied() {
                    Some(ON_CHAIN) => {
                        // Close the cycle at its ENTRY node: the suffix of the
                        // chain from where this name first appeared, repeated
                        // to close it. A PATH, so it is ordered semantically
                        // rather than by the §7.1.0 lexicographic rule.
                        let start = chain
                            .iter()
                            .position(|c| *c == successor.as_str())
                            .unwrap_or(0);
                        let mut cycle: Vec<String> =
                            chain[start..].iter().map(|s| (*s).to_string()).collect();
                        cycle.push(successor.clone());
                        return Some(cycle);
                    }
                    Some(_) => {}
                    None => {
                        state.insert(successor.as_str(), ON_CHAIN);
                        chain.push(successor.as_str());
                        cursors.push(empty_successors(deps, successor.as_str()));
                    }
                },
            }
        }
    }
    None
}

/// The strongly connected components of an observed dependency graph that hold
/// at least two names — the candidates for a §4.3.1.2 recurrence GROUP, before
/// the caller checks that each one's internal edges are `index` reads.
///
/// Kosaraju's two passes, both ITERATIVE for the reason [`first_observed_cycle`]
/// gives (the depth is the length of the longest observed chain, a property of
/// the document). Deterministic: the components come back sorted, each as a
/// sorted set, because every caller turns them into a diagnostic or a rewrite
/// whose order must not depend on hashing.
pub(crate) fn observed_sccs(deps: &BTreeMap<String, BTreeSet<String>>) -> Vec<BTreeSet<String>> {
    // Pass 1: finishing order of a DFS over the graph.
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut finish: Vec<&str> = Vec::new();
    for root in deps.keys() {
        if !visited.insert(root.as_str()) {
            continue;
        }
        let mut stack: Vec<(&str, std::collections::btree_set::Iter<'_, String>)> =
            vec![(root.as_str(), empty_successors(deps, root.as_str()))];
        while let Some((name, it)) = stack.last_mut() {
            match it.next() {
                Some(s) if deps.contains_key(s) => {
                    if visited.insert(s.as_str()) {
                        stack.push((s.as_str(), empty_successors(deps, s.as_str())));
                    }
                }
                Some(_) => {}
                None => {
                    finish.push(name);
                    stack.pop();
                }
            }
        }
    }
    // Pass 2: DFS over the transposed graph in reverse finishing order.
    let mut rev: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (u, succ) in deps {
        for v in succ {
            if deps.contains_key(v) {
                rev.entry(v.as_str()).or_default().push(u.as_str());
            }
        }
    }
    let mut assigned: BTreeSet<&str> = BTreeSet::new();
    let mut out: Vec<BTreeSet<String>> = Vec::new();
    for &root in finish.iter().rev() {
        if !assigned.insert(root) {
            continue;
        }
        let mut comp: BTreeSet<String> = BTreeSet::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            comp.insert(n.to_string());
            for &p in rev.get(n).map(Vec::as_slice).unwrap_or(&[]) {
                if assigned.insert(p) {
                    stack.push(p);
                }
            }
        }
        if comp.len() >= 2 {
            out.push(comp);
        }
    }
    out.sort();
    out
}

/// `name`'s successor iterator, or an empty one when the graph has no entry for
/// it (a dependency on an observed with no defining equation is a leaf).
fn empty_successors<'a>(
    deps: &'a BTreeMap<String, BTreeSet<String>>,
    name: &str,
) -> std::collections::btree_set::Iter<'a, String> {
    static EMPTY: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    deps.get(name)
        .unwrap_or_else(|| EMPTY.get_or_init(BTreeSet::new))
        .iter()
}

/// An observed unknown's defining RHS, read from a model held as RAW JSON.
///
/// The JSON-view counterpart of [`observed_definitions`], for the passes and
/// tools that work on `serde_json::Value` (the cadence partition, the
/// projection-pushdown desugar, the CLI).
pub fn observed_definition_json<'a>(
    model: &'a serde_json::Value,
    name: &str,
) -> Option<&'a serde_json::Value> {
    model
        .get("equations")?
        .as_array()?
        .iter()
        .find(|eq| eq.get("lhs").and_then(serde_json::Value::as_str) == Some(name))?
        .get("rhs")
}

/// Membership in one of a [`Classification`]'s name lists, which are sorted.
fn sorted_contains(names: &[String], name: &str) -> bool {
    names.binary_search_by(|s| s.as_str().cmp(name)).is_ok()
}

// === LHS forms ============================================================

/// What an equation's LHS says about the unknown it names (esm-spec §6.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LhsForm {
    /// A time derivative of the named base variable — an ODE state.
    Derivative(String),
    /// A bare variable — an observed (eliminable) definition.
    Bare(String),
    /// Anything else: an implicit algebraic constraint.
    Expression,
}

/// Classify an equation LHS.
///
/// A derivative LHS may be WRAPPED and still credits its base variable:
/// `D(u)`, `D(u[i])` (an `index` under the `D`), and a `faq` whose
/// `expr` is a `D(…)` — the arrayed spelling every discretized fixture uses.
/// The same unwrapping applies to a bare LHS, so `faq{expr: y[i]}` still
/// reads as a definition of `y`.
pub fn lhs_form(lhs: &Expr) -> LhsForm {
    match lhs_form_ref(lhs) {
        LhsFormRef::Derivative(name) => LhsForm::Derivative(name.to_string()),
        LhsFormRef::Bare(name) => LhsForm::Bare(name.to_string()),
        LhsFormRef::Expression => LhsForm::Expression,
    }
}

/// [`LhsForm`], borrowing the name from the left-hand side.
pub(crate) enum LhsFormRef<'a> {
    Derivative(&'a str),
    Bare(&'a str),
    Expression,
}

pub(crate) fn lhs_form_ref(lhs: &Expr) -> LhsFormRef<'_> {
    match lhs {
        Expr::Variable(name) => LhsFormRef::Bare(name),
        Expr::Operator(node) => match node.op.as_str() {
            // `D(x)` / `D(x[i])`, time only: a `wrt` naming a SPATIAL
            // dimension is a spatial derivative and defines no ODE state.
            "D" if node.wrt.as_deref().unwrap_or(TIME) == TIME => node
                .args
                .first()
                .and_then(base_variable)
                .map(LhsFormRef::Derivative)
                .unwrap_or(LhsFormRef::Expression),
            // A `faq` LHS is a shell around the real form.
            "faq" => node
                .expr
                .as_deref()
                .map(lhs_form_ref)
                .unwrap_or(LhsFormRef::Expression),
            // `u[i] ~ …` defines `u`.
            "index" => node
                .args
                .first()
                .and_then(base_variable)
                .map(LhsFormRef::Bare)
                .unwrap_or(LhsFormRef::Expression),
            _ => LhsFormRef::Expression,
        },
        Expr::Integer(_) | Expr::Number(_) => LhsFormRef::Expression,
    }
}

/// The base variable of an LHS operand. Indexing selects a location in the
/// variable being defined, and a `faq` shell binds the indices. A broadcast
/// computes a new value and does not name a writable variable.
fn base_variable(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Variable(name) => Some(name),
        Expr::Operator(node) => match node.op.as_str() {
            "index" => node.args.first().and_then(base_variable),
            "faq" => node
                .expr
                .as_deref()
                .and_then(base_variable)
                .or_else(|| node.args.first().and_then(base_variable)),
            _ => None,
        },
        _ => None,
    }
}

// === the left-hand-side partition ========================================

/// The part of a [`Classification`] read off the equations' left-hand sides:
/// which unknowns are ODE states and which are observed, and each observed's
/// definition. It walks no right-hand side, so a caller that wants only the
/// definitions ([`observed_definitions_of_parts`]) pays for nothing else.
struct UnknownPartition<'a> {
    /// Sorted.
    unknowns: Vec<&'a str>,
    /// Sorted, without repeats.
    ode_states: Vec<&'a str>,
    observed: BTreeSet<&'a str>,
    inlined: BTreeSet<&'a str>,
    observed_definitions: BTreeMap<&'a str, Cow<'a, Expr>>,
}

impl<'a> UnknownPartition<'a> {
    fn of(variables: &'a IndexMap<String, ModelVariable>, equations: &'a [Equation]) -> Self {
        let mut ode_states = Vec::new();
        let mut observed = BTreeSet::new();
        let mut inlined = BTreeSet::new();
        let mut observed_definitions = BTreeMap::new();

        let mut unknowns: Vec<&str> = variables
            .iter()
            .filter(|(_, v)| v.var_type == VariableType::Unknown)
            .map(|(k, _)| k.as_str())
            .collect();
        unknowns.sort_unstable();
        let is_unknown = |name: &str| unknowns.binary_search(&name).is_ok();

        for eq in equations {
            match lhs_form_ref(&eq.lhs) {
                // `D(x)/dt ~ …`, including the wrapped spellings `D(x[i])` and
                // a `faq` whose `expr` is the derivative.
                LhsFormRef::Derivative(name) => {
                    if is_unknown(name) {
                        ode_states.push(name);
                    }
                }
                // `y ~ f(…)` / `y[i] ~ f(…)` — the LHS DEFINES y.
                LhsFormRef::Bare(name) => {
                    if is_unknown(name) {
                        if !observed.contains(name) {
                            observed_definitions.insert(name, in_left_hand_frame(&eq.lhs, &eq.rhs));
                        }
                        if matches!(eq.lhs, Expr::Variable(_)) {
                            inlined.insert(name);
                        }
                        observed.insert(name);
                    }
                }
                // An expression LHS constrains its unknowns only implicitly.
                LhsFormRef::Expression => {}
            }
        }

        ode_states.sort_unstable();
        ode_states.dedup();

        // An unknown that is BOTH differentiated somewhere and bare-LHS
        // elsewhere is an ODE state: the derivative is what the solver
        // integrates, and the partition must stay disjoint.
        for name in &ode_states {
            observed.remove(name);
            inlined.remove(name);
            observed_definitions.remove(name);
        }

        UnknownPartition {
            unknowns,
            ode_states,
            observed,
            inlined,
            observed_definitions,
        }
    }
}

/// The parameter half of a [`Classification`], each list sorted.
struct ParameterPartition<'a> {
    brownian: Vec<&'a str>,
    discrete: Vec<&'a str>,
    sampled: Vec<&'a str>,
    constant: Vec<&'a str>,
}

impl<'a> ParameterPartition<'a> {
    fn of(variables: &'a IndexMap<String, ModelVariable>) -> Self {
        let mut p = ParameterPartition {
            brownian: Vec::new(),
            discrete: Vec::new(),
            sampled: Vec::new(),
            constant: Vec::new(),
        };
        for (name, var) in variables {
            if var.var_type != VariableType::Parameter {
                continue;
            }
            let set = match (&var.update, &var.distribution) {
                (Some(update), _) if update.is_wiener() => &mut p.brownian,
                (Some(_), _) => &mut p.discrete,
                (None, Some(_)) => &mut p.sampled,
                (None, None) => &mut p.constant,
            };
            set.push(name.as_str());
        }
        for set in [
            &mut p.brownian,
            &mut p.discrete,
            &mut p.sampled,
            &mut p.constant,
        ] {
            set.sort_unstable();
        }
        p
    }
}

/// The role of each variable as a [`Classification`] decides it (an observed
/// unknown, a Brownian or a discrete parameter), without the system kind's
/// walk over every equation and without copying names.
pub(crate) struct VariableRoles<'a> {
    observed: BTreeSet<&'a str>,
    parameters: ParameterPartition<'a>,
}

impl<'a> VariableRoles<'a> {
    pub(crate) fn of(model: &'a Model) -> Self {
        let observed = if defines_by_name(&model.equations) {
            UnknownPartition::of(&model.variables, &model.equations).observed
        } else {
            BTreeSet::new()
        };
        VariableRoles {
            observed,
            parameters: ParameterPartition::of(&model.variables),
        }
    }

    /// [`Classification::is_observed`].
    pub(crate) fn is_observed(&self, name: &str) -> bool {
        self.observed.contains(name)
    }

    /// [`Classification::is_brownian`].
    pub(crate) fn is_brownian(&self, name: &str) -> bool {
        self.parameters.brownian.binary_search(&name).is_ok()
    }

    /// [`Classification::is_discrete_parameter`].
    pub(crate) fn is_discrete_parameter(&self, name: &str) -> bool {
        self.parameters.discrete.binary_search(&name).is_ok()
    }
}

/// [`Classification::observed_definitions`] from the raw parts, without the
/// rest of the classification (the system kind walks every equation).
pub(crate) fn observed_definitions_of_parts(
    variables: &IndexMap<String, ModelVariable>,
    equations: &[Equation],
) -> BTreeMap<String, Expr> {
    if !defines_by_name(equations) {
        return BTreeMap::new();
    }
    owned_definitions(UnknownPartition::of(variables, equations).observed_definitions)
}

/// The unknowns the models of a document target by a dotted name, each by its
/// full scoped name (esm-spec §4.6): `M.c` for `M.c ~ …` inside `M`, and `P.S.c`
/// for `S.c ~ …` inside its parent `P`. [`Classification`] reads a model's own
/// names, so it does not see these.
#[derive(Default)]
pub(crate) struct DottedTargets {
    /// Named by a bare left-hand side, so inlined.
    pub(crate) bare: BTreeSet<String>,
    /// Defined by a left-hand side of either form.
    pub(crate) defined: BTreeSet<String>,
    /// Under a time derivative.
    pub(crate) differentiated: BTreeSet<String>,
}

impl DottedTargets {
    /// Those of `models` and their subsystems.
    pub(crate) fn of(models: Option<&IndexMap<String, Model>>) -> Self {
        let mut out = Self::default();
        for (name, model) in models.into_iter().flatten() {
            out.visit(name, model);
        }
        out
    }

    fn visit(&mut self, path: &str, model: &Model) {
        let subsystem = |head: &str| {
            (model.subsystems.as_ref()).is_some_and(|subsystems| subsystems.contains_key(head))
        };
        // A subsystem's name is read here, any other from the top level.
        let full = |name: &str| {
            let (head, _) = name.split_once('.')?;
            Some(if subsystem(head) {
                format!("{path}.{name}")
            } else {
                name.to_string()
            })
        };
        for eq in &model.equations {
            match lhs_form_ref(&eq.lhs) {
                LhsFormRef::Derivative(name) => self.differentiated.extend(full(name)),
                LhsFormRef::Bare(name) => {
                    if matches!(eq.lhs, Expr::Variable(_)) {
                        self.bare.extend(full(name));
                    }
                    self.defined.extend(full(name));
                }
                LhsFormRef::Expression => {}
            }
        }
        for (name, sub) in model.inline_subsystems() {
            self.visit(&format!("{path}.{name}"), sub);
        }
    }
}

/// Whether any equation's left-hand side is a bare (or indexed) variable, the
/// only form that defines an observed unknown.
fn defines_by_name(equations: &[Equation]) -> bool {
    equations
        .iter()
        .any(|eq| matches!(lhs_form_ref(&eq.lhs), LhsFormRef::Bare(_)))
}

fn owned_definitions(defs: BTreeMap<&str, Cow<'_, Expr>>) -> BTreeMap<String, Expr> {
    defs.into_iter()
        .map(|(name, rhs)| (name.to_string(), rhs.into_owned()))
        .collect()
}

// === system_kind ==========================================================

/// Derive the system kind, testing the three §6.3.1 conditions IN ORDER and
/// taking the first that holds: `sde`, then `nonlinear`, then `ode`. Spatial
/// derivatives do not affect the kind (there is no `pde` kind since esm
/// 2.4.0).
fn derive_system_kind(
    brownian: &[String],
    equations: &[Equation],
    ode_states: &[&str],
) -> SystemKind {
    if !brownian.is_empty() {
        return SystemKind::Sde;
    }
    if ode_states.is_empty() && !equations.iter().any(|eq| has_time_derivative(&eq.lhs)) {
        return SystemKind::Nonlinear;
    }
    SystemKind::Ode
}

/// The model's explicit `system_kind` field, or `None` when absent. Compare
/// it with [`system_kind`] to detect `system_kind_mismatch` (esm-spec §6.3.1).
/// A declared `"pde"` (deprecated at esm 2.4.0, warned
/// `deprecated_system_kind` at load) counts as absent: `None`.
pub fn declared_system_kind(model: &Model) -> Option<&str> {
    model
        .system_kind
        .as_deref()
        .filter(|k| *k != crate::parse::DEPRECATED_SYSTEM_KIND)
}

/// The explicitly declared system kind, or the derived kind when absent.
/// Deprecated declarations are ignored, as in [`declared_system_kind`].
pub fn effective_system_kind(model: &Model) -> &str {
    declared_system_kind(model).unwrap_or_else(|| system_kind(model).as_str())
}

/// `Some((declared, derived))` when a model's declared `system_kind`
/// contradicts the derived one (`system_kind_mismatch`, esm-spec §6.3.1);
/// `None` when it agrees or declares none. A declared `"pde"` never
/// mismatches: it counts as absent.
#[cfg(test)]
pub(crate) fn system_kind_mismatch(model: &Model) -> Option<(String, SystemKind)> {
    let declared = declared_system_kind(model)?;
    let derived = Classification::of(model).system_kind;
    (declared != derived.as_str()).then(|| (declared.to_string(), derived))
}

/// True when the expression contains a TIME derivative anywhere.
///
/// Asked of an equation's LHS, this is the §6.3.1 test for whether a document
/// declares a differential equation at all, and it has to see through every
/// wrapper an LHS can carry: `D(u)`, `faq{expr: D(u[i])}` (the arrayed
/// spelling, and what the pointwise lift writes), and `index(D(u), i)`.
pub(crate) fn has_time_derivative(expr: &Expr) -> bool {
    match expr {
        Expr::Operator(node) => {
            let here = node.op == "D" && node.wrt.as_deref().unwrap_or(TIME) == TIME;
            here || node.any_child(&mut has_time_derivative)
        }
        _ => false,
    }
}

/// The rank a build-time field takes when its body evaluates to a plain
/// number, decided by the DECLARATION rather than by the value (issue #431).
///
/// An unshaped `unknown`/`observed` is a 0-D quantity, and materializing its
/// value is the only place its rank is chosen. Materializing it as `[1]` —
/// which is what every scalar body did — handed a rank-1 array to every later
/// reader of the name. Those readers are rank-sensitive: `simulate_array`'s
/// `lookup_variable` returns a `Value::Scalar` for a 0-D entry and a
/// `Value::Array` for anything else, so a bare `base` inside a `faq` body
/// resolved to an ARRAY where the body wanted a number. `base + k` then
/// broadcast to a one-element ARRAY, which is not what a `faq` writes into an
/// output cell: the cell takes `eval(body).as_scalar().unwrap_or(NAN)`, and
/// `as_scalar` answers only for rank 0. So the cell got the evaluator's NaN
/// sentinel — silently, since a rank-1 field of one element still reports the
/// right number when it is OBSERVED directly.
///
/// [`DeclaredRank::Unknown`] keeps `[1]`. A variable declared WITH a shape
/// the registry can size never reaches it on the build pipeline, which fills
/// a plain-number body over the declared extents (esm-spec §4.3.4,
/// `prepare::BuildState::scalar_shape`); what is left is a shape it cannot
/// size. Its other arm — a name the
/// declaration table does not hold at all — is unreachable from every call
/// site. The callers walk `self.order`, which is the key set of
/// `observed_defs`, and `classification::observed_definitions` admits only
/// names the model declares as `unknown` variables;
/// `problem::static_observed_fields` looks names up in the very map
/// (`FlattenedSystem::observed_variables`) whose keys those names came from.
/// That arm is a conservative default, not a decision this makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclaredRank {
    /// The model declares this name with no `shape`: it is 0-D.
    Scalar,
    /// Declared WITH a `shape` — or, unreachably from either caller, a name
    /// no declaration table holds.
    Unknown,
}

impl DeclaredRank {
    /// The shape a scalar body materializes into under this rank.
    pub(crate) fn scalar_shape(self) -> &'static [usize] {
        match self {
            DeclaredRank::Scalar => &[],
            DeclaredRank::Unknown => &[1],
        }
    }

    /// Read the rank off a DECLARATION: present, and with no (or an empty)
    /// `shape`, is the 0-D case.
    ///
    /// Takes the declaration rather than a model so the rule has ONE
    /// implementation across the two places that materialize a scalar body:
    /// this pipeline, which looks the name up in [`Model::variables`], and
    /// `problem::static_observed_fields`, which has only a flattened system
    /// and looks it up in `FlattenedSystem::observed_variables`. Two copies
    /// would let the same document come back rank-0 down one path and rank-1
    /// down the other.
    pub(crate) fn of_declaration(decl: Option<&crate::types::ModelVariable>) -> Self {
        Self::of_built(decl, None)
    }

    /// [`Self::of_declaration`] for a variable the build gave `built` as its
    /// shape where the declaration has none (esm-spec §4.3.4, an unshaped
    /// mixed-rank `ifelse`: [`crate::simulate_array::ShapeTable::built_axes`]). A route that
    /// reads a flattened declaration rather than the built model passes it,
    /// so it reads the same rank the build did.
    pub(crate) fn of_built(
        decl: Option<&crate::types::ModelVariable>,
        built: Option<&[String]>,
    ) -> Self {
        match decl {
            Some(v) if v.shape.as_deref().or(built).is_none_or(|s| s.is_empty()) => {
                DeclaredRank::Scalar
            }
            _ => DeclaredRank::Unknown,
        }
    }

    /// Read the rank off the model.
    pub(crate) fn of(model: &Model, name: &str) -> Self {
        Self::of_declaration(model.variables.get(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(json: serde_json::Value) -> Model {
        serde_json::from_value(json).expect("model deserializes")
    }

    /// The esm-spec §6.3.1 worked example, verbatim.
    #[test]
    fn worked_example() {
        let m = model(serde_json::json!({
            "variables": {
                "c":     { "type": "unknown",   "units": "kg" },
                "v_dep": { "type": "unknown",   "units": "m/s" },
                "SO4":   { "type": "unknown",   "units": "mol" },
                "k":     { "type": "parameter", "units": "1/s", "default": 0.1 },
                "eps":   { "type": "parameter", "units": "1/s^0.5",
                           "distribution": { "kind": "normal", "mean": 0.0, "std": 1.0 },
                           "update": { "kind": "wiener" } }
            },
            "equations": [
                { "lhs": { "op": "D", "args": ["c"], "wrt": "t" },
                  "rhs": { "op": "*", "args": ["k", "c", "eps"] } },
                { "lhs": "v_dep", "rhs": { "op": "/", "args": [1, "k"] } },
                { "lhs": { "op": "*", "args": ["SO4", "SO4"] }, "rhs": "k" }
            ]
        }));
        let c = Classification::of(&m);
        assert_eq!(c.ode_states, ["c"]);
        assert_eq!(c.observed_unknowns, ["v_dep"]);
        assert_eq!(c.algebraic_unknowns, ["SO4"]);
        assert_eq!(c.brownian_parameters, ["eps"]);
        assert_eq!(c.constant_parameters, ["k"]);
        assert!(c.sampled_parameters.is_empty());
        assert!(c.discrete_parameters.is_empty());
        assert_eq!(c.system_kind, SystemKind::Sde);
        c.assert_partitions(&m).expect("partitions hold");
    }

    /// A distribution WITHOUT an update is sampled, not Brownian; an update
    /// that is not `wiener` is discrete, whatever its kind.
    #[test]
    fn parameter_partition_discriminates_distribution_from_update() {
        let m = model(serde_json::json!({
            "variables": {
                "u":    { "type": "unknown", "units": "1" },
                "p":    { "type": "parameter", "units": "1", "default": 1.0 },
                "samp": { "type": "parameter", "units": "1",
                          "distribution": { "kind": "uniform", "low": 0.0, "high": 1.0 } },
                "cond": { "type": "parameter", "units": "1", "default": 1.0,
                          "update": { "kind": "condition",
                                      "when": { "op": ">", "args": ["u", 1.0] },
                                      "expression": 0.5 } },
                "w":    { "type": "parameter", "units": "1",
                          "distribution": { "kind": "normal", "mean": 0.0, "std": 1.0 },
                          "update": { "kind": "wiener" } }
            },
            "equations": [
                { "lhs": { "op": "D", "args": ["u"], "wrt": "t" }, "rhs": "p" }
            ]
        }));
        let c = Classification::of(&m);
        assert_eq!(c.brownian_parameters, ["w"]);
        assert_eq!(c.discrete_parameters, ["cond"]);
        assert_eq!(c.sampled_parameters, ["samp"]);
        assert_eq!(c.constant_parameters, ["p"]);
        c.assert_partitions(&m).expect("partitions hold");
    }

    /// An update ARRAY is discrete, never Brownian (the schema forbids
    /// `wiener` inside one, so the array form can only ever be discrete).
    #[test]
    fn update_array_is_discrete() {
        let m = model(serde_json::json!({
            "variables": {
                "u": { "type": "unknown", "units": "1" },
                "season": { "type": "parameter", "units": "1", "default": 1.0,
                    "update": [
                        { "kind": "condition", "when": { "op": "==", "args": ["u", 1] },
                          "expression": 1.0 },
                        { "kind": "condition", "when": { "op": "==", "args": ["u", 2] },
                          "expression": 2.0 }
                    ] }
            },
            "equations": [
                { "lhs": { "op": "D", "args": ["u"], "wrt": "t" }, "rhs": "season" }
            ]
        }));
        let c = Classification::of(&m);
        assert_eq!(c.discrete_parameters, ["season"]);
        assert!(c.brownian_parameters.is_empty());
    }

    /// A derivative LHS may be wrapped: `D(u[i])` and a `faq` whose
    /// `expr` is the derivative both credit `u`.
    #[test]
    fn wrapped_derivative_lhs_credits_the_base_variable() {
        let m = model(serde_json::json!({
            "variables": {
                "u": { "type": "unknown", "units": "1", "shape": ["cells"] },
                "k": { "type": "parameter", "units": "1/s", "default": 1.0 }
            },
            "equations": [
                { "lhs": { "op": "faq", "output_idx": ["i"],
                           "ranges": { "i": { "from": "cells" } },
                           "args": ["u"],
                           "expr": { "op": "D",
                                     "args": [{ "op": "index", "args": ["u", "i"] }],
                                     "wrt": "t" } },
                  "rhs": "k" }
            ]
        }));
        assert_eq!(Classification::of(&m).ode_states, ["u"]);
    }

    /// system_kind's three conditions, in the normative order.
    #[test]
    fn system_kind_order() {
        // Spatial derivatives do not affect the kind: a steady-state model
        // written with them has no time derivative, so it is nonlinear.
        let steady = model(serde_json::json!({
            "variables": { "phi": { "type": "unknown" }, "f": { "type": "parameter" } },
            "equations": [ { "lhs": { "op": "+", "args": [
                { "op": "D", "args": [{ "op": "D", "args": ["phi"], "wrt": "x" }], "wrt": "x" },
                { "op": "D", "args": [{ "op": "D", "args": ["phi"], "wrt": "y" }], "wrt": "y" }
            ] }, "rhs": "f" } ]
        }));
        assert_eq!(system_kind(&steady), SystemKind::Nonlinear);

        // A Brownian parameter with a spatial derivative: sde.
        let both = model(serde_json::json!({
            "variables": {
                "v": { "type": "unknown" },
                "xi": { "type": "parameter",
                        "distribution": { "kind": "normal", "mean": 0.0, "std": 1.0 },
                        "update": { "kind": "wiener" } }
            },
            "equations": [ { "lhs": { "op": "D", "args": ["v"], "wrt": "t" },
                             "rhs": { "op": "*", "args": [{ "op": "D", "args": ["v"], "wrt": "x" }, "xi"] } } ]
        }));
        assert_eq!(system_kind(&both), SystemKind::Sde);

        // No derivative anywhere: nonlinear.
        let nl = model(serde_json::json!({
            "variables": { "H": { "type": "unknown" }, "SO4": { "type": "unknown" },
                           "Ksp": { "type": "parameter" } },
            "equations": [
                { "lhs": "H", "rhs": { "op": "*", "args": ["SO4", 2.0] } },
                { "lhs": { "op": "*", "args": ["H", "H", "SO4"] }, "rhs": "Ksp" }
            ]
        }));
        assert_eq!(system_kind(&nl), SystemKind::Nonlinear);

        // A plain time derivative: ode.
        let ode = model(serde_json::json!({
            "variables": { "u": { "type": "unknown" }, "r": { "type": "parameter" } },
            "equations": [ { "lhs": { "op": "D", "args": ["u"], "wrt": "t" }, "rhs": "r" } ]
        }));
        assert_eq!(system_kind(&ode), SystemKind::Ode);
    }

    /// Classification is a property of the equation SET, not of traversal
    /// order: definitions may appear out of dependency order.
    #[test]
    fn observed_chain_out_of_order() {
        let m = model(serde_json::json!({
            "variables": {
                "z": { "type": "unknown" }, "y": { "type": "unknown" },
                "x": { "type": "unknown" }, "a": { "type": "parameter" }
            },
            "equations": [
                { "lhs": "z", "rhs": { "op": "*", "args": ["y", 2.0] } },
                { "lhs": { "op": "D", "args": ["x"], "wrt": "t" }, "rhs": "a" },
                { "lhs": "y", "rhs": { "op": "+", "args": ["x", 1.0] } }
            ]
        }));
        let c = Classification::of(&m);
        assert_eq!(c.ode_states, ["x"]);
        assert_eq!(c.observed_unknowns, ["y", "z"]);
        assert!(c.observed_definitions.contains_key("y"));
        assert!(c.observed_definitions.contains_key("z"));
    }

    /// [`first_observed_cycle`]'s walk descends the longest observed CHAIN,
    /// which is a property of the DOCUMENT and unbounded — not the expression
    /// nesting the schema caps. A recursive walk therefore puts a stack
    /// overflow between a long acyclic mechanism and its clean verdict, and a
    /// stack overflow in Rust is an abort, not a diagnosis.
    #[test]
    fn a_chain_far_deeper_than_a_call_stack_is_walked_without_recursing() {
        const N: usize = 200_000;
        // x_i -> x_{i+1}, with x_{N-1} the base case: the DFS entered at the
        // sorted-first root descends the whole thing in one go.
        let mut deps: BTreeMap<String, BTreeSet<String>> = (0..N - 1)
            .map(|i| (format!("x{i}"), BTreeSet::from([format!("x{}", i + 1)])))
            .collect();
        deps.insert(format!("x{}", N - 1), BTreeSet::new());
        assert_eq!(first_observed_cycle(&deps), None);

        // Closing it into a ring at the same depth must still name the path.
        deps.insert(format!("x{}", N - 1), BTreeSet::from(["x0".to_string()]));
        let cycle = first_observed_cycle(&deps).expect("the ring is a cycle");
        assert_eq!(cycle.len(), N + 1);
        assert_eq!(cycle.first().map(String::as_str), Some("x0"));
        assert_eq!(cycle.last().map(String::as_str), Some("x0"));
    }

    /// A DIAMOND is not a cycle: `a` reaches `d` by two routes, and `d` being
    /// already FINISHED on the second is a shared tail, not a closed loop.
    #[test]
    fn a_diamond_is_not_a_cycle() {
        let deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::from([
            (
                "a".to_string(),
                BTreeSet::from(["b".to_string(), "c".to_string()]),
            ),
            ("b".to_string(), BTreeSet::from(["d".to_string()])),
            ("c".to_string(), BTreeSet::from(["d".to_string()])),
            ("d".to_string(), BTreeSet::new()),
        ]);
        assert_eq!(first_observed_cycle(&deps), None);
    }
}
