//! Compile path: model → [`ArrayCompiled`]. Array-op / spatial-model file
//! detection, subsystem mounting (esm-spec §4.6), ragged keyed-factor scope
//! resolution (RFC §5.4), the staged [`ArrayCompiled::from_model_with_arrays`] build, the
//! build-time field evaluators, and the shape-inference / LHS-parsing
//! lowering helpers.

use super::normalize::{BuildInput, NormalizedModel, normalize};
use super::shape_table::{BuiltVariables, ShapeTable};
use super::*;
use crate::binders::Binders;
use crate::causal_self_read::{self, SelfReadDefect};
use crate::faq::{effective_reduce_kind, is_faq_op, validate_oplus_spellings};
use crate::flatten::FlattenedSystem;
use crate::op_registry::OpError;
use crate::simulate::{CompileError, SimulateError};
use crate::types::{EsmFile, ExpressionNode, Model, ModelVariable, VariableType};
use crate::types::{TreeOrder, component_tree};
use crate::value_invention::{Factors, ValueInventionResult, invent_values};
use indexmap::IndexMap;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

// ============================================================================
// Detection: does the file contain array-op expressions anywhere?
// ============================================================================

/// Names of the array-op sidecar operators introduced in gt-t5c. `faq`
/// and `makearray` are the composition primitives; the rest are shape /
/// extraction helpers that are only meaningful when operating on array
/// intermediates.
pub(super) const ARRAY_OP_NAMES: &[&str] = &[
    "faq", // unified Functional Aggregate Query op (RFC semiring-faq-unified-ir §5.6)
    "makearray",
    "reshape",
    "transpose",
    "concat",
    "broadcast",
];

/// Return true if any expression in the file uses a gt-t5c array op.
pub fn file_has_array_ops(file: &EsmFile) -> bool {
    let Some(models) = &file.models else {
        return false;
    };
    models
        .values()
        .any(|model| model_tree_any(model, &model_has_array_ops))
}

/// Whether `pred` holds for `model` or for any component mounted beneath it
/// through `subsystems` (esm-spec §4.6). A mounted component's equations and
/// variables are part of the model `flatten` builds, so a routing
/// question about the model is a question about its whole mount tree: a
/// document whose only array or derivative lives in a subsystem is otherwise
/// routed as if it had none. An unresolved `{"ref": …}` contributes nothing
/// here; the build reports it.
pub(crate) fn model_tree_any(model: &Model, pred: &dyn Fn(&Model) -> bool) -> bool {
    component_tree(model, "", "", TreeOrder::Declared)
        .iter()
        .any(|node| pred(node.component))
}

/// Return true if the file has spatial structure: any model with array-shaped
/// state variables (`shape` field non-empty).
///
/// Used by [`crate::compile_array`] to accept discretized-PDE files even when
/// the equations do not yet contain explicit `faq`/`index` nodes (e.g. a
/// spatial model whose equations were rewritten using indexed-scalar
/// `D(u[i]) = ...` form rather than the `faq` wrapper).
pub fn file_has_spatial_model(file: &EsmFile) -> bool {
    let Some(models) = &file.models else {
        return false;
    };
    let has_shaped_variable = |model: &Model| {
        model
            .variables
            .values()
            .any(|var| var.shape.as_ref().is_some_and(|shape| !shape.is_empty()))
    };
    models
        .values()
        .any(|model| model_tree_any(model, &has_shaped_variable))
}

pub(super) fn model_has_array_ops(model: &Model) -> bool {
    for eq in &model.equations {
        if expr_has_array_op(&eq.lhs) || expr_has_array_op(&eq.rhs) {
            return true;
        }
    }
    // Also detect by the presence of bracketed initial conditions in the
    // variable definitions — not strictly an AST signal but a strong hint.
    for name in model.variables.keys() {
        if name.contains('[') {
            return true;
        }
    }
    false
}

pub(super) fn expr_has_array_op(expr: &Expr) -> bool {
    match expr {
        Expr::Number(_) | Expr::Integer(_) | Expr::Variable(_) => false,
        Expr::Operator(node) => {
            if ARRAY_OP_NAMES.contains(&node.op.as_str()) {
                return true;
            }
            if node.op == "index" {
                // `index` is only meaningful when there is an array to index
                // into — always recognise it as an array-op signal.
                return true;
            }
            node.any_child(&mut expr_has_array_op)
        }
    }
}

/// Walk an expression and reject every operator node that may not reach an
/// evaluator (esm-spec §4.2 / §9.6.8).
///
/// This is the crate's single compile-time operator gate, delegating to
/// [`crate::op_registry`]: a malformed-but-schema-valid node (`atan2` with one
/// argument, `min` with one, a ragged `makearray`, a typo'd `"expp"`) is
/// refused here rather than reaching an evaluator. Past this gate every
/// surviving node is an evaluable-core op with a legal arity, so the
/// evaluators only ever have to agree on nodes that are *legal*.
///
/// The walk uses `for_each_child`, so it descends into sidecar expression fields
/// (`aggregate.expr`, `makearray.values`, `filter`, `key`, …), not just `args`.
///
/// # Errors
///
/// [`CompileError::UnloweredOperatorError`] for a rewrite-target op (a spatial
/// `D`, `integral`, a user op, or a misspelling); [`CompileError::InvalidOperatorArity`]
/// for a core op with the wrong argument count;
/// [`CompileError::MakearrayRegionInvalid`] for a ragged, inverted or
/// out-of-range `makearray`;
/// [`CompileError::InvalidBroadcastFn`] for a `broadcast` whose `fn` is absent
/// or names no scalar operator.
pub(super) fn check_no_spatial_ops(expr: &Expr) -> Result<(), CompileError> {
    crate::op_registry::check_expr(expr).map_err(|e| match e {
        OpError::Unlowered { op } => CompileError::UnloweredOperatorError {
            op,
            why: String::new(),
        },
        OpError::Arity { op, got, expected } => {
            CompileError::InvalidOperatorArity { op, got, expected }
        }
        OpError::MakearrayRegion { code, reason } => {
            CompileError::MakearrayRegionInvalid { code, reason }
        }
        OpError::BroadcastFn { reason, .. } => CompileError::InvalidBroadcastFn { reason },
    })
}

// ============================================================================
// Subsystem mounting (esm-spec §4.6 dot notation).
// ============================================================================

/// The flattened system as one synthetic [`Model`]: the typed variable maps
/// re-merged into a single registry (each variable already carries its
/// `var_type`) over the flattened equations and initialization equations,
/// every name dot-namespaced.
///
/// The maps are disjoint by construction (a variable has exactly one
/// `var_type`), so no key collides. `parameters` is the WHOLE parameter set of
/// every cadence (esm-libraries-spec §4.7.5 step 4: the wiener / discrete
/// subsets partition it rather than sitting beside it), so a Brownian
/// parameter still reaches `from_model` and gets its explicit "no SDE"
/// rejection, and a `data`-kind discrete parameter still reaches the provider
/// forcing seam `classify_variables` routes.
///
/// The model keeps each variable's DECLARED shape, as `flatten` does: the
/// shape an unshaped mixed-rank `ifelse` is built at (esm-spec §4.3.4) is
/// written by [`apply_shape_rewrites`], which the build runs on it.
///
/// Shared by [`ArrayCompiled::from_flattened_with`] and the build pipeline's
/// whole-document build (`crate::prepare`), so a document of several models
/// is one namespaced system on both routes.
pub(crate) fn model_from_flattened(flat: &FlattenedSystem) -> Model {
    model_from_flattened_with(flat, &crate::initialization::InitSystem::of(flat))
}

/// [`model_from_flattened`], with the system's initialization system
/// already analysed.
pub(crate) fn model_from_flattened_with(
    flat: &FlattenedSystem,
    init: &crate::initialization::InitSystem,
) -> Model {
    let mut variables: IndexMap<String, ModelVariable> = IndexMap::new();
    for (name, var) in flat
        .state_variables
        .iter()
        .chain(&flat.parameters)
        .chain(&flat.observed_variables)
    {
        variables.insert(name.clone(), var.clone());
    }
    // The solved-form equations of the initialization system (esm-spec
    // §11.4.3), each `u ~ e` with `ic(w)` read as `w`, in equation order, go
    // back into the model's own block, so every later stage resolves their
    // ranges and joins as it does an authored model's. Which of them a build
    // evaluates, and in what order, depends on the supplied values
    // ([`crate::initialization::InitSystem::plan`]).
    let steps = init.step_equations();
    let initialization_equations = (!steps.is_empty()).then_some(steps);
    Model {
        variables,
        equations: flat.equations.clone(),
        initialization_equations,
        ..Default::default()
    }
}

// ============================================================================
// Ragged keyed-factor scope resolution (esm-spec §4.3.1 / RFC §5.4).
// ============================================================================

/// Resolve each ragged index set's `offsets`/`values` keyed factors against the
/// model scope, rewriting the registry copy in place. A keyed factor binds by
/// BARE name (the document-scoped registry keeps the authored name), but
/// flattening/mounting prefixes every variable with its owning component path
/// (`nEdgesOnCell` → `Divergence.nEdgesOnCell` alias and
/// `Divergence.mesh.nEdgesOnCell` const). Resolution rule (mirror of the Julia
/// tree_walk `_factor_scope`): an exact-name variable wins; otherwise the
/// dot-suffix match at the SHALLOWEST namespace depth (the model's own
/// re-exposed alias, not the mounted subsystem's original). Multiple matches at
/// that depth are a hard error — never a silent empty contraction. A factor
/// with no in-scope match is left bare (it may be supplied by the caller's
/// runtime channels), preserving existing behavior. No-op (byte-identical) for
/// documents without ragged index sets.
pub(super) fn apply_ragged_factor_scope(
    index_sets: &mut HashMap<String, IndexSet>,
    variables: &IndexMap<String, ModelVariable>,
) -> Result<(), CompileError> {
    let set_names: Vec<String> = index_sets
        .iter()
        .filter(|(_, s)| s.kind == "ragged")
        .map(|(n, _)| n.clone())
        .collect();
    for name in set_names {
        let (off, vals) = {
            let s = &index_sets[&name];
            (s.offsets.clone(), s.values.clone())
        };
        if let Some(f) = off
            && let Some(scoped) = scoped_ragged_factor(&f, &name, variables)?
        {
            index_sets.get_mut(&name).expect("present").offsets = Some(scoped);
        }
        if let Some(f) = vals
            && let Some(scoped) = scoped_ragged_factor(&f, &name, variables)?
        {
            index_sets.get_mut(&name).expect("present").values = Some(scoped);
        }
    }
    Ok(())
}

/// A ragged factor's qualified name when it needs a scope rewrite.
pub(super) fn scoped_ragged_factor<V>(
    fname: &str,
    set_name: &str,
    variables: &IndexMap<String, V>,
) -> Result<Option<String>, CompileError> {
    if variables.contains_key(fname) {
        return Ok(None);
    }
    let suffix = format!(".{fname}");
    let cands: Vec<&String> = variables.keys().filter(|n| n.ends_with(&suffix)).collect();
    let Some(mindepth) = cands.iter().map(|c| c.matches('.').count()).min() else {
        return Ok(None);
    };
    let mut best: Vec<&String> = cands
        .into_iter()
        .filter(|c| c.matches('.').count() == mindepth)
        .collect();
    if best.len() > 1 {
        best.sort_unstable();
        let names: Vec<&str> = best.iter().map(|n| n.as_str()).collect();
        return Err(CompileError::build_err(format!(
            "ragged index set '{set_name}': keyed factor '{fname}' is ambiguous in the \
                 model scope — {} candidates at namespace depth {mindepth}: {}",
            names.len(),
            names.join(", ")
        )));
    }
    Ok(Some(best[0].clone()))
}

/// The shape rewrites every build makes, from a flattened system or an
/// authored model, and the [`ShapeTable`] they leave. In order:
///
/// 1. each shape `inherited` (the table of the program a restricted system
///    was cut from) records where no declaration does is declared, since the
///    restricted system may no longer decide it — `RhsProgram::select` keeps
///    a state a kept summand reads but drops its `D` equation, and an
///    unshaped state with no `D` equation has no rank the inference can read;
/// 2. an expression template applied elementwise over an array argument
///    (esm-spec §9.6.11) is lifted to a per-cell `faq`
///    ([`crate::elementwise_lift`]); a variable declared without a `shape`
///    that the lift defines takes the lift's index sets;
/// 3. a variable with no declared `shape` whose value is an array on one arm
///    of an `ifelse` and a scalar on the other takes the array arm's shape
///    (esm-spec §4.3.4, [`crate::flatten::conditional_shape_promotions_with`]),
///    written into its declaration. `flatten` does not record this shape in
///    its output (esm-libraries-spec §4.7.5), so every build gets it here. A
///    variable whose shape only data can decide (its only arrays are
///    unshaped data-fed parameters) is left undeclared, and the build records
///    it on the variable's rule ([`AlgebraicRule::Scalar`]'s `data_shaped`);
/// 4. the bare-array-operand check on the lifted equations
///    ([`refuse_faq_bare_array_operands`]), whose declared-or-inferred axes
///    of every variable the table records.
#[cfg(test)]
pub(crate) fn apply_shape_rewrites(
    model: &mut Model,
    index_sets: &HashMap<String, IndexSet>,
    inherited: Option<&ShapeTable>,
) -> Result<ShapeTable, CompileError> {
    apply_shape_rewrites_with(model, index_sets, inherited, &mut IndexMap::new())
}

/// [`apply_shape_rewrites`] over a model whose operator references resolve
/// against `registry` (a flattened system's merged registry, on the wire):
/// the elementwise lift reads each reference's parameter roles from it and
/// may add to it, and the conditional shapes and the bare-array-operand
/// check read each reference through it.
pub(crate) fn apply_shape_rewrites_with(
    model: &mut Model,
    index_sets: &HashMap<String, IndexSet>,
    inherited: Option<&ShapeTable>,
    registry: &mut IndexMap<String, serde_json::Value>,
) -> Result<ShapeTable, CompileError> {
    if let Some(parent) = inherited {
        set_declared_shapes(model, parent.built());
    }
    let size = |set: &str| {
        let extent = crate::initialization::index_set_size(index_sets.get(set)?)?;
        i64::try_from(extent).ok()
    };
    let lifted =
        crate::elementwise_lift::lift_elementwise_applications_with(model, &size, registry)
            .map_err(CompileError::build_err)?;
    crate::elementwise_lift::place_misaligned_references(model, index_sets, registry)
        .map_err(CompileError::build_err)?;
    let operators = crate::operator_refs::OperatorRegistry::from_json(registry.iter());
    let ops = Instances::new(operators.clone());
    let conditional = crate::flatten::conditional_shape_promotions_with(
        &|n: &str| model.variables.get(n),
        model.equations.iter(),
        index_sets,
        &operators,
    );
    set_declared_shapes(
        model,
        conditional.built.iter().map(|(n, a)| (n, a.as_slice())),
    );
    let axes = refuse_faq_bare_array_operands(model, &ops)?;
    Ok(ShapeTable::assemble(
        model,
        axes,
        conditional,
        lifted,
        inherited,
    ))
}

/// Refuse a `faq` whose `expr` or `filter` reads a shaped variable by bare name
/// (`faq_bare_array_operand`, esm-spec §4.3.1), on the model a build compiles:
/// flattened or mounted, every template expanded, after the shape rewrites
/// ([`apply_shape_rewrites`]), against declared and inferred shapes
/// ([`crate::structural::promoted_var_shapes`]). `validate` reports the rule on
/// the authored document, where a template application is opaque; this is the
/// check on what the application expanded into, on every input a build takes —
/// a typed document, a flattened system, a subsystem, a cross-model read.
///
/// Returns the shapes it checked against: every variable's index-set axes,
/// the declared `shape`, else the shape its defining equation infers. A
/// variable a pointwise lift evaluates over a grid (esm-spec §10.5) is there
/// with the grid's index sets although its declaration has no `shape`
/// (esm-libraries-spec §4.7.5). A scalar is absent.
pub(crate) fn refuse_faq_bare_array_operands(
    model: &Model,
    ops: &Instances,
) -> Result<HashMap<String, Vec<String>>, CompileError> {
    let shapes = crate::structural::promoted_var_shapes(model);
    if shapes.values().all(Vec::is_empty) {
        return Ok(shapes);
    }
    let mut through_refs = BareThroughRefs {
        ops,
        shapes: &shapes,
        memo: HashMap::new(),
    };
    for eq in &model.equations {
        if crate::operator_refs::has_reference(&eq.rhs)
            && let Some(message) = through_refs.check(&eq.rhs)?
        {
            return Err(CompileError::build_err(format!(
                "[faq_bare_array_operand] the equation defining `{}`: {message}",
                eq.lhs
            )));
        }
    }
    for (k, eq) in model.equations.iter().enumerate() {
        let mut errors = Vec::new();
        crate::structural::faq_bare_array_operand_errors(
            &eq.lhs,
            &eq.rhs,
            &format!("/equations/{k}/rhs"),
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
    Ok(shapes)
}

/// What one operator instance's body reads bare (whole-array, in an
/// elementwise position) of its parameters, computed once per instance:
/// `elem`, from the body's root down through elementwise operators only (what
/// a `faq` around the reference would read per tuple), and `in_faq`, what a
/// `faq` inside the body reads so in its `expr` or `filter`.
#[derive(Default)]
struct BareParams {
    elem: HashSet<String>,
    in_faq: HashSet<String>,
}

/// The `faq_bare_array_operand` check (esm-spec §4.3.1) through operator
/// references: each instance body is analysed once ([`BareParams`]), and at
/// each reference the bindings of the parameters it reads bare are checked
/// for a bare shaped variable. Never expands a reference.
struct BareThroughRefs<'a> {
    ops: &'a Instances,
    shapes: &'a HashMap<String, Vec<String>>,
    memo: HashMap<usize, Rc<BareParams>>,
}

impl BareThroughRefs<'_> {
    fn instance(
        &self,
        node: &ExpressionNode,
    ) -> Result<std::sync::Arc<crate::operator_refs::CallInstance>, CompileError> {
        let r = crate::operator_refs::reference_node(node)
            .ok_or_else(|| CompileError::build_err("an operator reference with no name"))?;
        self.ops
            .instance(&r)
            .map_err(|e| CompileError::build_err(e.to_string()))
    }

    fn summary(&mut self, node: &ExpressionNode) -> Result<Rc<BareParams>, CompileError> {
        let inst = self.instance(node)?;
        let key = std::sync::Arc::as_ptr(&inst) as usize;
        if let Some(s) = self.memo.get(&key) {
            return Ok(Rc::clone(s));
        }
        let params: HashSet<&str> = inst.definition.params.iter().map(String::as_str).collect();
        let mut out = BareParams::default();
        self.elem_params(&inst.body, &params, &mut out.elem)?;
        self.faq_params(&inst.body, &params, &mut out.in_faq)?;
        let out = Rc::new(out);
        self.memo.insert(key, Rc::clone(&out));
        Ok(out)
    }

    /// The parameters `e` reads bare in elementwise position.
    fn elem_params(
        &mut self,
        e: &Expr,
        params: &HashSet<&str>,
        out: &mut HashSet<String>,
    ) -> Result<(), CompileError> {
        match e {
            Expr::Variable(n) if params.contains(n.as_str()) => {
                out.insert(n.clone());
            }
            Expr::Operator(node) if node.op == crate::operator_refs::APPLY_OP => {
                let s = self.summary(node)?;
                if let Some(b) = &node.bindings {
                    for q in &s.elem {
                        if let Some(be) = b.get(q) {
                            self.elem_params(be, params, out)?;
                        }
                    }
                }
            }
            Expr::Operator(node) if crate::op_registry::is_elementwise_node(node) => {
                node.try_for_each_child(&mut |c| self.elem_params(c, params, out))?;
            }
            _ => {}
        }
        Ok(())
    }

    /// The parameters a `faq` anywhere in `e` reads bare in its `expr` or
    /// `filter`, through the references in it.
    fn faq_params(
        &mut self,
        e: &Expr,
        params: &HashSet<&str>,
        out: &mut HashSet<String>,
    ) -> Result<(), CompileError> {
        let Expr::Operator(node) = e else {
            return Ok(());
        };
        if crate::faq::is_faq_op(&node.op) {
            for part in [node.expr.as_deref(), node.filter.as_deref()]
                .into_iter()
                .flatten()
            {
                self.elem_params(part, params, out)?;
            }
        }
        if node.op == crate::operator_refs::APPLY_OP {
            let s = self.summary(node)?;
            if let Some(b) = &node.bindings {
                for q in &s.in_faq {
                    if let Some(be) = b.get(q) {
                        self.elem_params(be, params, out)?;
                    }
                }
            }
        }
        node.try_for_each_child(&mut |c| self.faq_params(c, params, out))
    }

    /// The shaped variables `e` (in the equation's scope) reads bare in
    /// elementwise position, through the references in it.
    fn bare_shaped(&mut self, e: &Expr, out: &mut Vec<String>) -> Result<(), CompileError> {
        match e {
            Expr::Variable(n) if self.shapes.get(n).is_some_and(|s| !s.is_empty()) => {
                out.push(n.clone());
            }
            Expr::Operator(node) if node.op == crate::operator_refs::APPLY_OP => {
                let s = self.summary(node)?;
                if let Some(b) = &node.bindings {
                    for q in &s.elem {
                        if let Some(be) = b.get(q) {
                            self.bare_shaped(be, out)?;
                        }
                    }
                }
            }
            Expr::Operator(node) if crate::op_registry::is_elementwise_node(node) => {
                node.try_for_each_child(&mut |c| self.bare_shaped(c, out))?;
            }
            _ => {}
        }
        Ok(())
    }

    /// The first bare shaped read a `faq` makes through a reference in `e`,
    /// as a message.
    fn check(&mut self, e: &Expr) -> Result<Option<String>, CompileError> {
        let Expr::Operator(node) = e else {
            return Ok(None);
        };
        let mut found: Vec<String> = Vec::new();
        if crate::faq::is_faq_op(&node.op) {
            for part in [node.expr.as_deref(), node.filter.as_deref()]
                .into_iter()
                .flatten()
            {
                // Only what a reference delivers: a bare read written in place
                // is the structural check's.
                self.refs_in_elem(part, &mut found)?;
            }
        }
        if node.op == crate::operator_refs::APPLY_OP {
            let s = self.summary(node)?;
            if let Some(b) = &node.bindings {
                for q in &s.in_faq {
                    if let Some(be) = b.get(q) {
                        self.bare_shaped(be, &mut found)?;
                    }
                }
            }
        }
        if let Some(name) = found.first() {
            return Ok(Some(format!(
                "a faq reads '{name}', declared over [{}], by bare name through an operator \
                 reference. A faq names its axes by its range symbols, and its body is \
                 evaluated once per index tuple, so a whole array there does not say which \
                 symbol each of its axes is. Read it through `index` (esm-spec §4.3.1)",
                self.shapes[name].join(", ")
            )));
        }
        let mut first = None;
        node.try_for_each_child(&mut |c| {
            if first.is_none() {
                first = self.check(c)?;
            }
            Ok::<(), CompileError>(())
        })?;
        Ok(first)
    }

    /// The bare shaped reads the references in elementwise position of a
    /// `faq` part deliver.
    fn refs_in_elem(&mut self, e: &Expr, out: &mut Vec<String>) -> Result<(), CompileError> {
        match e {
            Expr::Operator(node) if node.op == crate::operator_refs::APPLY_OP => {
                self.bare_shaped(e, out)
            }
            Expr::Operator(node) if crate::op_registry::is_elementwise_node(node) => {
                node.try_for_each_child(&mut |c| self.refs_in_elem(c, out))
            }
            _ => Ok(()),
        }
    }
}

/// Write `shapes` into `model`'s declarations, by name.
fn set_declared_shapes<'a>(
    model: &mut Model,
    shapes: impl Iterator<Item = (&'a String, &'a [String])>,
) {
    for (name, axes) in shapes {
        if let Some(var) = model.variables.get_mut(name) {
            var.shape = Some(axes.to_vec());
        }
    }
}

/// The key of a document's only model, when the document is exactly that model
/// ([`crate::simulate::whole_document_is_one_model`]).
fn one_model_name(file: &EsmFile) -> Option<String> {
    if !crate::simulate::whole_document_is_one_model(file) {
        return None;
    }
    file.models.as_ref()?.keys().next().cloned()
}

/// `file` reduced to its one model: `from_file` builds that model alone, so a
/// reaction system and the coupling beside it are not part of the build.
fn model_alone(mut file: EsmFile) -> EsmFile {
    file.reaction_systems = None;
    file.coupling = None;
    file
}

/// Refuse a document that is not one model, which `from_file` documents as its
/// input.
fn require_one_model(file: &EsmFile) -> Result<(), CompileError> {
    match file.models.as_ref().map(|m| m.len()) {
        None | Some(0) => Err(CompileError::build_err("File has no models to simulate")),
        Some(1) => Ok(()),
        Some(_) => Err(CompileError::build_err(
            "Array-op path currently only supports a single model file (no coupling)",
        )),
    }
}

// ============================================================================
// Compile path: model → ArrayCompiled.
// ============================================================================

impl ArrayCompiled {
    pub fn from_file(file: &EsmFile) -> Result<Self, CompileError> {
        Self::from_file_with(
            file,
            crate::RuntimeArrayParameters::None,
            crate::Compiler::Native,
        )
    }

    /// [`Self::from_file`], with `runtime_array_parameters` as
    /// [`Self::from_flattened_with`] takes it, serving `compiler`.
    pub(crate) fn from_file_with(
        file: &EsmFile,
        runtime_array_parameters: crate::RuntimeArrayParameters,
        compiler: crate::Compiler,
    ) -> Result<Self, CompileError> {
        require_one_model(file)?;
        let alone = model_alone(file.clone());
        Self::from_document(
            std::borrow::Cow::Owned(alone),
            None,
            None,
            runtime_array_parameters,
            compiler,
            false,
        )
        .map(|(compiled, _)| compiled)
    }

    /// [`Self::from_file`], consuming the file, which is dropped as soon as it
    /// is flattened. Both build the document's one model alone: a reaction
    /// system and the coupling beside it are not part of the build.
    pub fn from_file_owned(file: EsmFile) -> Result<Self, CompileError> {
        Self::from_file_owned_with(
            file,
            crate::RuntimeArrayParameters::None,
            crate::Compiler::Native,
        )
    }

    /// [`Self::from_file_owned`], with `runtime_array_parameters` as
    /// [`Self::from_flattened_with`] takes it, serving `compiler`.
    pub(crate) fn from_file_owned_with(
        file: EsmFile,
        runtime_array_parameters: crate::RuntimeArrayParameters,
        compiler: crate::Compiler,
    ) -> Result<Self, CompileError> {
        require_one_model(&file)?;
        Self::from_document(
            std::borrow::Cow::Owned(model_alone(file)),
            None,
            None,
            runtime_array_parameters,
            compiler,
            false,
        )
        .map(|(compiled, _)| compiled)
    }

    /// The one build of a document into the array runtime: refuse an event
    /// `flatten` would not carry, flatten the document (or take `flattened`,
    /// its flattened system, when the caller holds it), drop the document, and
    /// compile the flattened system ([`Self::from_flattened_with`]). Return
    /// that system alongside the model so external programs can reuse it.
    ///
    /// Every name the build makes is the flattened, model-qualified one. A
    /// document that is exactly one model ([`crate::simulate::whole_document_is_one_model`])
    /// records that model as [`Self::namespace`], and an error the build
    /// raises names its variables without it, as the document spells them.
    ///
    /// `invented` is the value invention a build already ran over this same
    /// system ([`InventedSets`]); the compile then sizes the derived sets from
    /// it rather than running value invention again.
    pub(crate) fn from_document(
        file: std::borrow::Cow<'_, EsmFile>,
        flattened: Option<&Arc<FlattenedSystem>>,
        invented: Option<InventedSets<'_>>,
        runtime_array_parameters: crate::RuntimeArrayParameters,
        compiler: crate::Compiler,
        problem_build: bool,
    ) -> Result<(Self, Arc<FlattenedSystem>), CompileError> {
        let shown = one_model_name(&file);
        let show = |e: CompileError| match &shown {
            Some(ns) => e.unqualified(ns),
            None => e,
        };
        // `flatten` lifts only the top-level components' events, so an event a
        // subsystem owns is refused here, while the document still holds it.
        if let Some((construct, name)) = crate::compile_error::first_event_in_file(&file) {
            return Err(show(crate::compile_error::event_refusal(
                construct,
                crate::compile_error::ARRAY_EVALUATOR,
                name.as_deref(),
            )));
        }
        let flat = match flattened {
            Some(flat) => Arc::clone(flat),
            None if problem_build => {
                Arc::new(crate::document_passes::flatten_for_build(&file, true)?)
            }
            None => Arc::new(crate::flatten::flatten(&file)?),
        };
        drop(file);
        let supplied = BuildTimeData {
            vi_arrays: None,
            invented,
        };
        let mut compiled =
            Self::compile_flattened(&flat, runtime_array_parameters, None, supplied, compiler)
                .map_err(show)?;
        compiled.namespace = shown;
        Ok((compiled, flat))
    }

    /// Build from a [`FlattenedSystem`]: every build into the array runtime
    /// compiles one. [`crate::flatten::flatten`] mounts every subsystem,
    /// applies the coupling and qualifies every name with its component, and
    /// the build compiles the system's variables, merged back into one
    /// registry ([`model_from_flattened`]), under those names.
    pub fn from_flattened(flat: &FlattenedSystem) -> Result<Self, CompileError> {
        Self::from_flattened_with(
            flat,
            crate::RuntimeArrayParameters::None,
            crate::Compiler::Native,
        )
    }

    /// [`Self::from_flattened`], with every shaped parameter that has a value
    /// and no `update` left as a run-time input read from the forcing
    /// buffer (`runtime_array_parameters`, API_SPEC §5.8) rather than lowered
    /// into build-time data, serving `compiler`.
    pub(crate) fn from_flattened_with(
        flat: &FlattenedSystem,
        runtime_array_parameters: crate::RuntimeArrayParameters,
        compiler: crate::Compiler,
    ) -> Result<Self, CompileError> {
        Self::from_flattened_shaped(flat, runtime_array_parameters, None, compiler)
    }

    /// [`Self::from_flattened_with`], building each variable at the shape
    /// `inherited`, the [`ShapeTable`] of the program the system `flat` was
    /// cut from, built it at where no declaration records it (esm-spec
    /// §4.3.4, [`apply_shape_rewrites`]).
    pub(crate) fn from_flattened_shaped(
        flat: &FlattenedSystem,
        runtime_array_parameters: crate::RuntimeArrayParameters,
        inherited: Option<&ShapeTable>,
        compiler: crate::Compiler,
    ) -> Result<Self, CompileError> {
        Self::compile_flattened(
            flat,
            runtime_array_parameters,
            inherited,
            BuildTimeData::default(),
            compiler,
        )
    }

    /// [`Self::from_flattened_shaped`], with what the build supplies beyond
    /// the system ([`BuildTimeData`]).
    fn compile_flattened(
        flat: &FlattenedSystem,
        runtime_array_parameters: crate::RuntimeArrayParameters,
        inherited: Option<&ShapeTable>,
        supplied: BuildTimeData<'_>,
        compiler: crate::Compiler,
    ) -> Result<Self, CompileError> {
        // A coupling can mix precisions the per-model inference never saw
        // (esm-spec §4.7 "Working precision crosses a mount", §11.3.1).
        crate::precision_infer::check_flattened(flat)?;
        // Reject hybrid dimensionality and model events. The data-loader
        // refresh path that drives
        // this seam is event-free by design (a driver-level segmented solve,
        // not an in-solver event), so rejecting here loses no in-scope
        // capability while preventing a model that *does* declare events from
        // compiling with its events silently dropped.
        //
        // esm-spec §4.2: a right-hand-side structural `D` that `flatten`'s
        // tendency resolution left standing is a rewrite-target reaching
        // evaluation, and no implementation may invent a value for it — in
        // particular not the `0` this runtime's `eval`/tape lowering return.
        // Outside the dimensionality guard below, which only admits a system
        // with a SPATIAL independent variable: this defect lives in 0-D
        // documents. Same check, same code, as the scalar
        // `reject_unsupported_features`.
        if crate::flatten::first_unresolved_rhs_time_derivative(flat).is_some() {
            return Err(CompileError::UnloweredOperatorError {
                op: "D".to_string(),
                why: String::new(),
            });
        }
        if flat.independent_variables != ["t"] {
            // A spatial independent variable means a rewrite-target operator was
            // never discretized. Report THAT, with the uniform
            // `unlowered_operator` code esm-spec §4.2 / §9.6.8 specifies for
            // an op reaching evaluation unlowered; the dimensionality error
            // is the fallback for a spatial axis with no such op behind it.
            if let Some((op, why)) = crate::flatten::first_unlowered_call(flat) {
                return Err(CompileError::UnloweredOperatorError { op, why });
            }
            return Err(CompileError::UnsupportedDimensionalityError {
                independent_variables: flat.independent_variables.clone(),
            });
        }
        crate::compile_error::refuse_reserved_lifting(flat)?;
        crate::compile_error::refuse_recorded_lifts(flat)?;
        if let Some(event) = flat.continuous_events.first() {
            return Err(crate::compile_error::continuous_event_refusal(
                crate::compile_error::ARRAY_EVALUATOR,
                event.name.as_deref(),
            ));
        }
        if let Some(event) = flat.discrete_events.first() {
            return Err(crate::compile_error::discrete_event_refusal(
                crate::compile_error::ARRAY_EVALUATOR,
                event.name.as_deref(),
            ));
        }

        // The document `index_sets` registry is carried through flatten
        // (`FlattenedSystem::index_sets`), with every mounted subsystem's sets,
        // so `faq` `ranges` `{ "from": <set> }`, `join.on` gates and
        // derived-set references resolve against it.
        let index_sets: HashMap<String, IndexSet> = flat
            .index_sets
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // The initialization system (esm-spec §11.4.3), analysed once: its
        // solved-form equations are the model's initialization equations,
        // and the checks that depend on supplied values run where they are
        // known.
        let init = crate::initialization::InitSystem::of(flat);
        let normalized = normalize(
            BuildInput::Flattened {
                flat,
                inherited,
                init: Some(&init),
            },
            index_sets,
        )?;
        let mut compiled = Self::compile_normalized(
            normalized,
            &flat.field_ics,
            &reads_beside_model(flat),
            supplied,
            runtime_array_parameters,
        )?;
        // `flatten` routed every `ic` equation out of `flat.equations`, so the
        // synthetic model's stage-(0) walk never saw an initial-condition
        // right-hand side. Walk them here, before anything evaluates one
        // (esm-spec §9.6.3 constraint 6), so an unlowered op in an initial
        // condition is refused at build exactly as it is in an equation.
        check_evaluable_all(
            flat.field_ics.iter().map(|(_, rhs)| rhs),
            &compiled.operators,
        )?;
        compiled.init_system = std::rc::Rc::new(init);
        compiled.init_guesses = flat.guesses.clone();
        // …and the merge's rename map, so an override key naming a state an
        // `operator_compose` renaming match DELETED resolves to the survivor
        // rather than designating nothing (issue #230). The synthetic `Model`
        // above cannot carry it: it is a property of the COUPLING, not of any
        // one component.
        compiled.merged_renames = flat
            .metadata
            .merged_variable_renames
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        compiled.built_variables.set_coupled(flat);
        compiled.runtime_mode = RuntimeMode::of(compiler);
        Ok(compiled)
    }

    /// Build from a single [`Model`] and the document-scoped `index_sets`
    /// registry (RFC semiring-faq-unified-ir §5.2), with a caller-supplied
    /// factor-array channel for the build-time value-invention engine. The
    /// registry lives on the top-level document and is shared by all models,
    /// so it is passed in explicitly; pass an empty map for a model with no
    /// `{ "from": <set> }` range references.
    ///
    /// `vi_arrays` is overlaid on the `const`-literal factors the document
    /// carries (caller wins on a name collision — see `vi_factor_arrays`) and
    /// handed to the relational engine. Supply it whenever a producer's factors
    /// arrive from OUTSIDE the document: ISRM's overlap gate reads its envelopes
    /// from `type: "parameter"` variables that data loaders fill through
    /// `coupling` `param_to_var` edges, which the `const` scan cannot see, so
    /// without this channel the gate has no envelopes to build and the producer
    /// invents nothing.
    ///
    /// `None` supplies no arrays beyond the document's own.
    pub fn from_model_with_arrays(
        model: &Model,
        index_sets: &HashMap<String, IndexSet>,
        vi_arrays: Option<&HashMap<String, ArrayD<f64>>>,
    ) -> Result<Self, CompileError> {
        // The model is built as the one model of a document, under a name of
        // its own, and shown without it.
        const NAME: &str = "Model";
        let mut sets: Vec<(&String, &IndexSet)> = index_sets.iter().collect();
        sets.sort_by(|a, b| a.0.cmp(b.0));
        let file = EsmFile {
            index_sets: Some(
                sets.into_iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ),
            models: Some(IndexMap::from([(NAME.to_string(), model.clone())])),
            ..Default::default()
        };
        let show = |e: CompileError| e.unqualified(NAME);
        if let Some((construct, name)) = crate::compile_error::first_event_in_file(&file) {
            return Err(show(crate::compile_error::event_refusal(
                construct,
                crate::compile_error::ARRAY_EVALUATOR,
                name.as_deref(),
            )));
        }
        let flat = crate::flatten::flatten(&file)?;
        drop(file);
        let vi_arrays: Option<HashMap<String, ArrayD<f64>>> = vi_arrays.map(|arrays| {
            arrays
                .iter()
                .map(|(k, v)| (crate::problem::qualify(NAME, k), v.clone()))
                .collect()
        });
        let supplied = BuildTimeData {
            vi_arrays: vi_arrays.as_ref(),
            invented: None,
        };
        let mut compiled = Self::compile_flattened(
            &flat,
            crate::RuntimeArrayParameters::None,
            None,
            supplied,
            crate::Compiler::Native,
        )
        .map_err(show)?;
        compiled.namespace = Some(NAME.to_string());
        Ok(compiled)
    }

    /// Compile a [`NormalizedModel`]. `flat_ics` are the flattened system's
    /// `ic` right-hand sides (`field_ics`), which flatten moved out of the
    /// model's equations; `outside_reads` is every name the build reads of
    /// the system from outside the model ([`reads_beside_model`]).
    fn compile_normalized(
        normalized: NormalizedModel,
        flat_ics: &[(String, Expr)],
        outside_reads: &HashSet<String>,
        supplied: BuildTimeData<'_>,
        runtime_array_parameters: crate::RuntimeArrayParameters,
    ) -> Result<Self, CompileError> {
        let NormalizedModel {
            model,
            index_sets,
            shapes,
            operators,
        } = normalized;
        let mut flat_ics = flat_ics.to_vec();
        let ResolvedModel {
            model: mut model_owned,
            index_sets,
            runtime_params,
            unread_broadcasts,
            broadcast_defaults,
            const_scope,
            any_index,
            ops,
            derived_extents,
            invention_params,
        } = resolve_for_compile(
            model,
            &mut flat_ics,
            index_sets,
            &shapes,
            outside_reads,
            supplied,
            runtime_array_parameters,
            operators,
        )?;
        let index_sets = &index_sets;

        // Stages (0)-(5) read the model immutably; only OWNED products leave
        // them, so stage (6) below can borrow the model mutably (it moves each
        // observed body out of the variable registry).
        let Classified {
            observed_names,
            forcing_decls,
            declared_forcing_shapes,
            eliminated,
            held_at_ic,
            slots,
            param_names,
            param_index,
            param_defaults,
            unvalued_shaped_params,
            forcing_defaults,
            data_fed,
        } = classify_model(
            &model_owned,
            index_sets,
            &runtime_params,
            supplied,
            any_index,
            &ops,
        )?;

        // (5c) The build-time array scope a field `ic` may read (esm-spec
        // §6.6.5) — captured before stage (6) moves the bodies out.
        let ic_scope = capture_ic_scope(
            &model_owned,
            &flat_ics,
            &observed_names,
            &forcing_decls,
            &slots.var_shapes,
            &eliminated,
            &ops,
        );

        // Every variable's index-set axes as the build has them, which both
        // rule builders below align operands by.
        let array_axes = array_axis_names(&model_owned, &shapes, index_sets);

        // (6)+(6b) Build the dependency-ordered observed algebraic rules,
        // MOVING each declared observed's body expression out of the model.
        let observed_rules = build_observed_rules(
            &mut model_owned,
            &observed_names,
            &eliminated,
            index_sets,
            &shapes,
            &array_axes,
            &ops,
        )?;

        let model = &model_owned;

        // Classify scoped-reference / array `ic` equations (esm-spec §11.4.1)
        // out of the rule builder into `field_ics` (see [`classify_field_ics`]).
        let mut field_ics = classify_field_ics(model);
        field_ics.extend(flat_ics);
        let mut field_ics = align_field_ics(field_ics, &array_axes, &ops);
        // Explicit ICs are outside the solved initialization equations. Their
        // invented bounds must be concrete before deciding which cells they set.
        if !derived_extents.is_empty() {
            for (_, rhs) in &mut field_ics {
                crate::faq::resolve_expr_ranges_with_extents(rhs, index_sets, &derived_extents)?;
            }
        }
        // An explicit initial condition over some of its target's cells (a
        // `faq` over bounded ranges, or under a filter) assigns exactly those
        // cells, as the initialization-equation seed does; the field-`ic` path
        // fills a whole field.
        let (mut init_faqs, field_ics): (Vec<_>, Vec<_>) = field_ics
            .into_iter()
            .partition(|(t, rhs)| assigns_some_cells(rhs, slots.var_shapes.get(t)));
        for (_, rhs) in init_faqs.iter().chain(&field_ics) {
            crate::precision::check_expr_subscript_ranges(
                rhs,
                crate::precision::document(),
                index_sets,
                Some(&ops),
                false,
            )?;
        }
        let n_explicit_faqs = init_faqs.len();
        init_faqs.extend(classify_initialization_equations(model, &array_axes, &ops)?);

        // (7)+(7b)+(8) Build the RHS rules, cover held-at-ic slots, and
        // validate that every state slot has a defining equation.
        let (rhs_rules, rhs_same_row_key_columns) =
            build_rhs_rules(model, &slots, &held_at_ic, &ops, &array_axes)?;
        let held_at_ic_names = held_at_ic.clone();

        let SlotTables {
            var_shapes,
            state_defaults,
            n_states,
        } = slots;
        // Every name this model declares (issue #181): the state slots, the
        // parameters, and each observed rule's target. Read only by the
        // evaluator's fault arm, to tell a name declared NOWHERE from one
        // declared here but not yet materialized — see [`EvalCtx::declared`].
        let declared_names: HashSet<String> = var_shapes
            .keys()
            .cloned()
            .chain(param_names.iter().cloned())
            .chain(observed_rules.iter().map(|r| observed_rule_var(r).clone()))
            .collect();

        Ok(ArrayCompiled {
            runtime_mode: crate::simulate_array::RuntimeMode::Native,
            passes: crate::passes::PassSwitches::DEFAULT,
            #[cfg(feature = "xla")]
            xla_rhs: std::cell::OnceCell::new(),
            xla_passes: std::cell::OnceCell::new(),
            var_shapes,
            state_names: std::cell::OnceCell::new(),
            qualified_state_names: std::cell::OnceCell::new(),
            shown_param_names: std::cell::OnceCell::new(),
            state_defaults,
            param_names,
            param_index,
            param_defaults,
            observed_rules,
            rhs_rules,
            rhs_same_row_key_columns,
            broadcast_defaults,
            n_states,
            declared_names,
            built_variables: BuiltVariables {
                shapes: std::sync::Arc::new(shapes),
                ..Default::default()
            },
            forcing: Rc::new(RefCell::new(HashMap::new())),
            data_fed,
            field_ics,
            init_faqs,
            n_explicit_faqs,
            init_system: Default::default(),
            init_guesses: Default::default(),
            init_stripped: false,
            alg_stripped: false,
            ic_scope,
            index_sets: index_sets.clone(),
            namespace: None,
            const_scope,
            precision: crate::precision::Env::capture(),
            merged_renames: HashMap::new(),
            #[cfg(feature = "solve")]
            field_ic_memo: RefCell::new(None),
            forcing_decls,
            declared_forcing_shapes,
            forcing_defaults,
            unvalued_shaped_params,
            invention_params,
            unread_broadcasts,
            held_at_ic: held_at_ic_names,
            tape_cache: tape::TapeCache::new(),
            operators: ops,
        })
    }
}

/// A normalized model with everything a range or a gate reads resolved to
/// concrete values: the stage between [`normalize`] and the staged build.
struct ResolvedModel {
    model: Model,
    /// The registry with every ragged keyed factor scoped and every recurrence
    /// group's index set in place.
    index_sets: HashMap<String, IndexSet>,
    /// Shaped parameters kept as run-time inputs.
    runtime_params: HashSet<String>,
    /// The scalar-broadcast parameters dropped as unread.
    unread_broadcasts: Vec<UnreadBroadcast>,
    broadcast_defaults: HashMap<String, Option<f64>>,
    /// The const-array registry (CONFORMANCE_SPEC §5.5.5).
    const_scope: std::sync::Arc<ConstArrayScope>,
    /// Whether any `index` node survives, which is all shape inference needs
    /// to know before it walks the equations.
    any_index: bool,
    /// The operator instances the model's references name, each body
    /// resolved by the same passes as the model's expressions.
    ops: std::sync::Arc<crate::operator_refs::Instances>,
    derived_extents: HashMap<String, i64>,
    /// The scalar parameters value invention read.
    invention_params: Vec<String>,
}

/// Resolve a [`NormalizedModel`]'s data-dependent structure for the compile:
/// inline array parameters lowered, ragged keyed factors scoped, derived
/// index sets sized by value invention and its scaffolding stripped, `join.on`
/// clauses lowered, and every `{ "from": <set> }` range made a concrete
/// interval. The order is fixed here: the joins read the `from` linkage the
/// range resolution erases, and value invention reads the producers the strip
/// drops. `shapes` is the normalized model's table, whose declared axes the
/// join lowering reads.
#[allow(clippy::too_many_arguments)]
fn resolve_for_compile(
    mut model: Model,
    flat_ics: &mut [(String, Expr)],
    mut index_sets: HashMap<String, IndexSet>,
    shapes: &ShapeTable,
    outside_reads: &HashSet<String>,
    supplied: BuildTimeData<'_>,
    runtime_array_parameters: crate::RuntimeArrayParameters,
    operators: crate::operator_refs::OperatorRegistry,
) -> Result<ResolvedModel, CompileError> {
    // Lower every SHAPED parameter whose value the document supplies —
    // inline array data, or one scalar broadcast over the grid (esm-spec
    // §6.3 / §6.6.2) — into the `const`-observed channel this runtime
    // already reads. Runs after mounting so a subsystem's shaped parameter
    // is lowered under its namespaced name too; `vi_arrays` is passed so a
    // caller-supplied factor array stays authoritative over a declared
    // default.
    let derived_axis_arrays =
        inline_arrays_over_derived_axes(&model, &index_sets, supplied.vi_arrays);
    let (runtime_params, unread_broadcasts, broadcast_defaults) = lower_inline_array_parameters(
        &mut model,
        &index_sets,
        supplied.vi_arrays,
        &runtime_array_parameters,
        outside_reads,
    )?;
    apply_ragged_factor_scope(&mut index_sets, &model.variables)?;
    // Under `element_type: "Float32"`, reject an index set whose subscripts
    // binary32 cannot address exactly. Index expressions share the value
    // kernels — there is no integer type in the expression language — so
    // `i + 1` above 2^24 would round, and a gather would silently read the
    // wrong cell. A no-op under Float64, and for every realistic extent.
    if crate::precision::is_f32() {
        let mut names: Vec<&String> = index_sets.keys().collect();
        names.sort();
        for name in names {
            if let Some(size) = index_sets[name].size {
                crate::precision::check_index_set_extent(name, size)?;
            }
        }
    }
    let vi_ops = crate::operator_refs::Instances::new(operators.clone());
    let has_derived_sets = index_sets
        .values()
        .any(|set| set.kind == "derived" && set.from_faq.is_some());
    // A compound subscript over small extents can still reach past 2^24 (a
    // flat offset `layer * N + c`), so each one evaluated in binary32 has its
    // range bounded too, in a binary64 document's binary32 equations as well
    // (CONFORMANCE_SPEC §5.18.1). Check the expressions value invention can
    // read now, and defer FAQ bodies whose derived ranges might be empty.
    crate::precision::check_subscript_ranges_with_instances(
        &model.equations,
        &index_sets,
        Some(&vi_ops),
        has_derived_sets,
    )?;
    // Build-time value invention for every derived index set (a
    // `distinct` producer, RFC §6.1): the producer's member count sizes a
    // range over the set. Runs before `strip_value_invention` drops the
    // producer, unless the build already ran it over this system. A producer
    // that cannot run is recorded rather than raised, and is refused below
    // only if a surviving expression ranges over its set.
    // Value invention reads a producer's references through the system's
    // registry, each instance body compiled once.
    let derived = materialize_derived_extents(&model, &index_sets, supplied, &vi_ops);
    refuse_derived_axis_mismatches(&derived_axis_arrays, &index_sets, &derived.extents)?;
    bind_member_factors(&mut model, &derived.member_factors);
    let invention_params =
        crate::value_invention::invention_parameters(&model, &index_sets, &vi_ops);
    // Drop value-invention (relational) scaffolding — `distinct` producers
    // and membership sets over `kind: "derived"` index sets — plus the
    // `join.on` gates keyed on them, BEFORE join/range resolution. The
    // extents counted above (and the fed-back member factors) are all that
    // survive of such a set (see `strip_value_invention`). A no-op unless a
    // `distinct` producer or a derived-set-shaped variable is present.
    // A producer that could not run leaves its derived set with no
    // members: a stage that then trips over the stripped producer (a
    // surviving read of one of its outputs, an output shaped on its set)
    // names that set (`derived_index_set_unmaterialized`, esm-spec §4.2)
    // rather than the operator or the axis it met.
    strip_value_invention(&mut model, &index_sets, &operators)
        .or_else(|e| derived.refuse_on_failure(&index_sets).and(Err(e)))?;
    // The model's CONST-ARRAY registry (CONFORMANCE_SPEC §5.5.5): the
    // `const`-literal factor variables — Fornberg weights, mesh
    // connectivity, a geometry table — that [`collect_const_factor_arrays`]
    // already identifies as the Rust analogue of the Julia reference's
    // `const_arrays`. Captured HERE, before stage (6) MOVES each observed
    // body out of the variable registry. A gather on one of these resolves
    // an out-of-range index by its declared boundary policy instead of the
    // state gather's zero ghost, which §5.5.5 says is never a const array's.
    // A shaped parameter's scalar default broadcast over its grid is
    // build-time data too, though it is lowered to a `faq` observed rather
    // than a `const` one: it stays in the registry, so a read past its end
    // fails closed as the Julia reference's does.
    let const_scope = std::sync::Arc::new(ConstArrayScope::from_names(
        observed_bodies(&model)
            .into_iter()
            .filter(|(_, body)| operators.const_operand(body).is_some())
            .map(|(n, _)| n)
            .chain(broadcast_defaults.keys().cloned())
            .chain(supplied.vi_arrays.into_iter().flat_map(|arrays| {
                arrays
                    .iter()
                    .filter(|(_, value)| value.ndim() > 0)
                    .map(|(name, _)| name.clone())
            })),
    ));
    // Resolve `join.on` value-equality clauses (RFC §5.3) FIRST, while each
    // aggregate range still carries its `{ "from": <index set> }` linkage so
    // the join key columns' member values can be read. A join whose key
    // columns resolve to the same loop symbol is the degenerate positional
    // no-op (byte-identical to the no-join form); a join over two distinct
    // loop symbols is the data-derived value-equality case and is lowered
    // into a member-equality `filter` over the contraction; a join over a
    // genuine (non-loop) data column is rejected rather than mis-combined.
    validate_stepped_frames(&mut model, flat_ics, &vi_ops)?;
    refuse_whole_array_mismatches(&model, &index_sets)?;
    crate::faq::refuse_stepped_symbols_in_bindings(&model, flat_ics, &operators)?;
    let declared_shapes = shapes.declared_map(|n| model.variables.contains_key(n));
    crate::join::resolve_aggregate_joins(&mut model, &index_sets, |_| declared_shapes.clone())?;
    // Flattened field ICs are outside the model's equation list. Their
    // evaluators resolve ranges later, so lower the joins before either sees them.
    for (_, rhs) in flat_ics {
        crate::join::resolve_expr_joins(rhs, &index_sets, &declared_shapes)?;
    }
    // Each instance body an operator reference names is resolved by the same
    // passes, once per instance: its joins, then its ranges.
    let ops = build_instances(operators, &index_sets, declared_shapes, &derived.extents);
    // Then rewrite every `{ "from": <index set> }` range reference (§5.2)
    // into a concrete `[lo, hi]` interval before shape inference / rule
    // building, so every downstream consumer sees only dense intervals.
    // The next three passes look only at nodes with `ranges` and at `faq`
    // nodes, and shape inference only at `index` nodes; no pass from here
    // to there adds any of them, so one walk says whether there are any.
    // Range resolution erases the index-set names a producer's output
    // indices range over, so a producer an equation reads elementwise is put
    // in its target's frame by those names first.
    place_named_producers(&mut model, shapes, &vi_ops)?;
    let census = OpCensus::of(&model);
    if census.ranges {
        crate::faq::resolve_aggregate_ranges_with_extents(
            &mut model,
            &index_sets,
            &derived.extents,
        )
        .or_else(|e| derived.refuse_on_failure(&index_sets).and(Err(e)))?;
        // A range over a non-geometry derived set that value invention did
        // not size would contract as empty and read 0 (esm-spec §9.6.6):
        // refuse it.
        refuse_unmaterialized_derived_ranges(&model, &index_sets, &derived)?;
        match_indexed_frames(&mut model, &index_sets)?;
    }
    // Reject any aggregate whose ⊕ is spelled outside the schema's closed
    // `reduce` / `semiring` enums. The gate lives here, at the one funnel
    // every array-runtime build passes through, because the seams that
    // actually resolve ⊕ (`extract_derivative_faq`, `faq_spec`)
    // return `Option` and so could only decline silently.
    if census.faq {
        validate_oplus_spellings(&model)?;
    }
    // Value invention can give surviving gathers a static loop bound that
    // the pre-invention check could not see, including inside operators.
    if has_derived_sets {
        crate::precision::check_subscript_ranges_with_instances(
            model
                .equations
                .iter()
                .chain(model.initialization_equations.iter().flatten()),
            &index_sets,
            Some(&ops),
            false,
        )?;
    }

    Ok(ResolvedModel {
        model,
        index_sets,
        runtime_params,
        unread_broadcasts,
        broadcast_defaults,
        const_scope,
        any_index: census.index,
        ops: std::sync::Arc::new(ops),
        derived_extents: derived.extents,
        invention_params,
    })
}

/// Refuse a stepped output axis (`[start, step, stop]`, esm-spec §4.3.1) where
/// its positions are not what the equation's cells are numbered by, before the
/// range resolution lowers it to those positions:
///
/// * the frame of a causal self-reference, whose axis must be a unit-step
///   interval (`recurrence_not_wellfounded`, esm-spec §4.3.1.1);
/// * an initial condition, whose `faq` assigns the cells its ranges name;
/// * an indexed left-hand side that defines an unknown outright (one that
///   writes `D(index(u, k))` is supported: its subscript carries the stepped
///   value), or whose right-hand side does not range over the same axis.
fn validate_stepped_frames(
    model: &mut Model,
    flat_ics: &[(String, Expr)],
    operators: &Instances,
) -> Result<(), CompileError> {
    fn stepped_output(e: &Expr) -> Option<(&str, crate::types::SteppedRange)> {
        let node = faq_node(e)?;
        let ranges = node.ranges.as_ref()?;
        output_symbols(node)
            .iter()
            .find_map(|sym| Some((sym.as_str(), ranges.get(sym)?.stepped()?)))
    }
    fn sequence(range: &crate::types::RangeSpec) -> Option<(i64, i64, i64)> {
        let count = range.count()?;
        let (start, step) = if let Some(r) = range.stepped() {
            (r.start(), r.step())
        } else {
            (range.bounds()?[0], 1)
        };
        Some((
            count,
            if count > 0 { start } else { 0 },
            if count > 1 { step } else { 0 },
        ))
    }
    let refuse = |(sym, range): (&str, crate::types::SteppedRange), why: &str| {
        Err::<(), _>(crate::faq::stepped_range_refusal(sym, &range, why))
    };
    let initial = "an initial condition assigns the cells its ranges name, one interval of them";
    for (sym, range) in flat_ics
        .iter()
        .filter_map(|(_, rhs)| crate::shape_cover::stepped_output(rhs, operators))
    {
        refuse((&sym, range), initial)?;
    }
    let equations = model
        .equations
        .iter_mut()
        .chain(model.initialization_equations.iter_mut().flatten());
    for eq in equations {
        let (lhs, rhs) = (stepped_output(&eq.lhs), stepped_output(&eq.rhs));
        let Some(found) = lhs.or(rhs) else {
            continue;
        };
        if crate::initialization::is_initialization_equation(eq) {
            refuse(found, initial)?;
        }
        let target = match &eq.lhs {
            Expr::Variable(v) => Some(v.as_str()),
            lhs => faq_node(lhs).and_then(|l| match l.expr.as_deref()? {
                Expr::Operator(ix) if ix.op == "index" => match ix.args.first()? {
                    Expr::Variable(v) => Some(v.as_str()),
                    _ => None,
                },
                _ => None,
            }),
        };
        if let Some(var) = target {
            let reads = causal_self_read::collect_self_reads(&eq.rhs, &[var], &|_| None).reads;
            if !reads.is_empty() {
                let (sym, range) = found;
                let [start, step, stop] = range.into();
                return Err(recur_err(
                    "recurrence_not_wellfounded",
                    format!(
                        "axis '{sym}' of the recurrence definition of '{var}' ranges over \
                         [{start}, {step}, {stop}], which is not a unit-step ascending \
                         interval (esm-spec §4.3.1.1)."
                    ),
                ));
            }
        }
        let Some(l) = faq_node(&eq.lhs) else {
            continue;
        };
        if target.is_some() && lhs.is_some() {
            refuse(
                found,
                "an indexed left-hand side over it defines some cells of an unknown and leaves \
                 the others without a value",
            )?;
        }
        let mut align = Vec::new();
        let same_axes = faq_node(&eq.rhs).is_some_and(|r| {
            output_symbols(l) == output_symbols(r)
                && output_symbols(l).iter().all(|s| {
                    let a = l.ranges.as_ref().and_then(|m| m.get(s));
                    let b = r.ranges.as_ref().and_then(|m| m.get(s));
                    if a == b || ![a, b].into_iter().flatten().any(|r| r.stepped().is_some()) {
                        return true;
                    }
                    if let (Some(a), Some(b)) = (a, b)
                        && let Some(seq) = sequence(a)
                        && sequence(b) == Some(seq)
                    {
                        align.push((s.clone(), a.clone()));
                        return true;
                    }
                    false
                })
        });
        let free = crate::binders::free_names(&eq.rhs, Binders::SCOPE);
        // A right-hand side with no output axis of its own is one value
        // written to every cell of the left-hand side's.
        let one_value = faq_node(&eq.rhs).is_none_or(|r| output_symbols(r).is_empty())
            && !output_symbols(l).iter().any(|s| free.contains(s));
        if !same_axes && !one_value {
            refuse(
                found,
                "the two sides of an equation with an indexed left-hand side must range over \
                 the same axis",
            )?;
        }
        // A singleton spelled as an interval binds its value, while the same
        // stepped singleton binds its position. Lower both sides in the LHS frame.
        if same_axes && !align.is_empty() {
            let ranges = eq.rhs.node_mut().unwrap().ranges.as_mut().unwrap();
            ranges.extend(align);
        }
    }
    Ok(())
}

/// `e` as a `faq` node.
fn faq_node(e: &Expr) -> Option<&ExpressionNode> {
    match e {
        Expr::Operator(node) if is_faq_op(&node.op) => Some(node),
        _ => None,
    }
}

/// The output symbols of a `faq`, none for a scalar reduction.
fn output_symbols(node: &ExpressionNode) -> &[String] {
    node.output_idx.as_deref().unwrap_or_default()
}

/// `array_shape_mismatch` for an array of `produced` extents that defines
/// `name`, of `declared` ones.
fn extent_mismatch(
    name: &str,
    declared: &[usize],
    produced: &impl std::fmt::Debug,
) -> CompileError {
    CompileError::coded_build_err(
        crate::diagnostic::codes::ARRAY_SHAPE_MISMATCH,
        format!(
            "array_shape_mismatch: '{name}' declares extents {declared:?}, but the array that \
             defines it has extents {produced:?} (esm-spec §6.3.1)"
        ),
    )
}

/// Refuse a whole-array equation (`w ~ …`, `D(w) ~ …`) that reads, on its value
/// path, a `faq` over inline ranges or a `const` array with more axes than `w`
/// declares, or with an extent that is neither `w`'s nor 1. Such an array has no
/// index sets, so it aligns with `w` by position (esm-spec §4.3.4 rule 2), and
/// there is no element for some cell of `w`, or no cell for some element.
///
/// An array of fewer axes, or of one element along an axis, is not decided
/// here. A stepped axis (esm-spec §4.3.1) must have exactly `w`'s extent.
fn refuse_whole_array_mismatches(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
) -> Result<(), CompileError> {
    for eq in &model.equations {
        let name = match &eq.lhs {
            Expr::Variable(v) => v,
            Expr::Operator(d) if d.op == "D" => match d.args.first() {
                Some(Expr::Variable(v)) => v,
                _ => continue,
            },
            _ => continue,
        };
        let declared = model
            .variables
            .get(name)
            .and_then(|v| v.shape.as_deref())
            .filter(|shape| !shape.is_empty())
            .and_then(|shape| resolve_declared_shape(shape, index_sets));
        if let Some(declared) = declared {
            refuse_unalignable_arrays(&eq.rhs, name, &declared, index_sets)?;
        }
    }
    Ok(())
}

fn refuse_unalignable_arrays(
    expr: &Expr,
    name: &str,
    declared: &[usize],
    index_sets: &HashMap<String, IndexSet>,
) -> Result<(), CompileError> {
    let Expr::Operator(node) = expr else {
        return Ok(());
    };
    let axis = |sym: &String| {
        let range = node.ranges.as_ref()?.get(sym)?;
        let extent = match range {
            crate::types::RangeSpec::IndexSetRef { from, of: None } => {
                resolve_declared_shape(std::slice::from_ref(from), index_sets)?[0] as i64
            }
            range => range.count()?,
        };
        Some((extent, range.stepped().is_some()))
    };
    let produced: Option<Vec<(i64, bool)>> = if is_faq_op(&node.op) {
        // Index sets align by name, not by position.
        if crate::structural::producer_index_sets(node).is_some() {
            return Ok(());
        }
        output_symbols(node).iter().map(axis).collect()
    } else if node.op == "const" {
        node.value.as_ref().and_then(|v| v.as_dense()).map(|a| {
            let extent = |&n: &usize| (n as i64, false);
            a.shape().iter().map(extent).collect()
        })
    } else {
        if crate::op_registry::is_elementwise_node(node) {
            for arg in &node.args {
                refuse_unalignable_arrays(arg, name, declared, index_sets)?;
            }
        }
        return Ok(());
    };
    let Some(produced) = produced else {
        return Ok(());
    };
    let aligns = produced.len() <= declared.len()
        && produced
            .iter()
            .zip(declared)
            .all(|(&(n, stepped), &want)| n == want as i64 || (n == 1 && !stepped));
    if aligns {
        return Ok(());
    }
    let produced: Vec<i64> = produced.into_iter().map(|(n, _)| n).collect();
    Err(extent_mismatch(name, declared, &produced))
}

/// The unknown an indexed left-hand side writes (`faq(index(w, …))` or
/// `faq(D(index(w, …)))`), its subscripts, and whether it is the derivative.
fn indexed_target(l: &ExpressionNode) -> Option<(&String, &[Expr], bool)> {
    let Expr::Operator(body) = l.expr.as_deref()? else {
        return None;
    };
    let (gather, derivative) = match (body.op.as_str(), body.args.first()) {
        ("D", Some(Expr::Operator(inner))) => (inner, true),
        _ => (body, false),
    };
    if gather.op != "index" {
        return None;
    }
    match gather.args.split_first()? {
        (Expr::Variable(name), subscripts) => Some((name, subscripts, derivative)),
        _ => None,
    }
}

/// Write an equation whose two sides are `faq`s over output indices of their
/// own in one frame, the right-hand side's.
///
/// An index symbol is local to the `faq` that binds it (esm-spec §4.3), so the
/// right-hand side is an array whose elements are numbered `1..n` along each
/// axis (§4.3.1), and its `p`-th element goes to the `p`-th cell the left-hand
/// side names, whatever either side calls its symbols and wherever its ranges
/// start. The rule builders evaluate the right-hand body under the left-hand
/// side's symbols, which is the same thing only when both sides spell one frame.
///
/// Runs once every range is an interval. A left-hand side that defines the
/// unknown outright, over the whole of it, becomes the bare name.
///
/// # Errors
///
/// `array_shape_mismatch` when the two frames differ in extent, or the right-hand
/// side has more axes. An array of fewer axes, or of one element along an axis,
/// is gathered explicitly for derivatives.
fn match_indexed_frames(
    model: &mut Model,
    index_sets: &HashMap<String, IndexSet>,
) -> Result<(), CompileError> {
    fn intervals(node: &ExpressionNode) -> Option<Vec<[i64; 2]>> {
        let range = |sym| node.ranges.as_ref()?.get(sym)?.bounds();
        output_symbols(node).iter().map(range).collect()
    }
    for i in 0..model.equations.len() {
        let eq = &model.equations[i];
        let (Some(l), Some(r)) = (faq_node(&eq.lhs), faq_node(&eq.rhs)) else {
            continue;
        };
        let (l_syms, r_syms) = (output_symbols(l), output_symbols(r));
        if r_syms.is_empty() || crate::initialization::is_initialization_equation(eq) {
            continue;
        }
        let Some((name, subscripts, derivative)) = indexed_target(l) else {
            continue;
        };
        let (Some(l_box), Some(r_box)) = (intervals(l), intervals(r)) else {
            continue;
        };
        if (l_syms, &l_box) == (r_syms, &r_box) {
            continue;
        }
        let count = |&[lo, hi]: &[i64; 2]| (hi - lo + 1).max(0);
        let cells: Vec<i64> = l_box.iter().map(count).collect();
        let elements: Vec<i64> = r_box.iter().map(count).collect();
        if cells != elements {
            let aligns = elements.len() <= cells.len()
                && elements.iter().zip(&cells).all(|(&n, c)| n == *c || n == 1);
            if aligns {
                if derivative {
                    // Read the RHS in its own frame. Singleton axes always
                    // take position one, and missing axes need no subscript.
                    let mut args = vec![eq.rhs.clone()];
                    for ((sym, [lo, _]), n) in l_syms.iter().zip(&l_box).zip(elements) {
                        let mut pos = Expr::Variable(sym.clone());
                        if n == 1 {
                            pos = Expr::Integer(1);
                        } else {
                            crate::faq::shift_symbol(&mut pos, sym, 1 - lo);
                        }
                        args.push(pos);
                    }
                    model.equations[i].rhs = Expr::operator(ExpressionNode {
                        op: "index".into(),
                        args,
                        ..Default::default()
                    });
                }
                continue;
            }
            return Err(CompileError::coded_build_err(
                crate::diagnostic::codes::ARRAY_SHAPE_MISMATCH,
                format!(
                    "array_shape_mismatch: the left-hand side of an equation for '{name}' names \
                     cells over extents {cells:?}, but its right-hand faq has extents \
                     {elements:?} (esm-spec §4.3.4)"
                ),
            ));
        }
        let lhs = if derivative {
            let rename = |n: &str| Some(r_syms[l_syms.iter().position(|s| s == n)?].clone());
            let mut lhs = l.clone();
            lhs.output_idx = r.output_idx.clone();
            lhs.ranges = r.ranges.as_ref().map(|ranges| {
                let kept = ranges.iter().filter(|(sym, _)| r_syms.contains(sym));
                kept.map(|(sym, range)| (sym.clone(), range.clone()))
                    .collect()
            });
            let mut body = crate::binders::rename_free_names(
                l.expr.as_deref().expect("an indexed target has a body"),
                Binders::SCOPE,
                &rename,
            );
            for (sym, ([l_lo, _], [r_lo, _])) in r_syms.iter().zip(l_box.iter().zip(&r_box)) {
                crate::faq::shift_symbol(&mut body, sym, l_lo - r_lo);
            }
            lhs.expr = Some(Box::new(body));
            Expr::operator(lhs)
        } else {
            let whole = subscripts.len() == l_syms.len()
                && subscripts
                    .iter()
                    .zip(l_syms)
                    .all(|(e, s)| matches!(e, Expr::Variable(v) if v == s))
                && l_box.iter().all(|[lo, _]| *lo == 1);
            if !whole {
                return Err(CompileError::UnsupportedConstruct {
                    construct: crate::compile_error::INDEXED_LHS,
                    evaluator: crate::compile_error::ARRAY_EVALUATOR,
                    detail: format!(
                        "that defines cells of '{name}' from a right-hand faq over another range"
                    ),
                });
            }
            check_observed_frame_extent(model, name, l, index_sets)?;
            Expr::Variable(name.clone())
        };
        model.equations[i].lhs = lhs;
    }
    Ok(())
}

/// Resolve the join clauses and ranges in each operator instance by the
/// same passes as the model equations (esm-spec §9.6.4 rule 3).
pub(crate) fn build_instances(
    registry: crate::operator_refs::OperatorRegistry,
    index_sets: &HashMap<String, IndexSet>,
    declared_shapes: HashMap<String, Vec<String>>,
    extents: &HashMap<String, i64>,
) -> crate::operator_refs::Instances {
    let sets = index_sets.clone();
    let sets2 = index_sets.clone();
    let extents = extents.clone();
    let definitions = crate::operator_refs::Instances::new(registry.clone());
    crate::operator_refs::Instances::new(registry)
        .with_rewrite(move |e| {
            if let Some(even) = crate::shape_cover::arms_of_one_shape(e, &definitions) {
                *e = even;
            }
            Ok(())
        })
        .with_rewrite(move |e| {
            crate::join::resolve_expr_joins(e, &sets, &declared_shapes)
                .map_err(|err| err.to_string())
        })
        .with_rewrite(move |e| {
            crate::faq::resolve_expr_ranges_with_extents(e, &sets2, &extents)
                .map_err(|err| err.to_string())
        })
}

/// What stages (0)-(5) of the staged build decide about a resolved model,
/// all owned, so stage (6) can then take the observed bodies out of it.
struct Classified {
    /// Observed names, in the order stage (6) consumes their bodies.
    observed_names: Vec<String>,
    /// The forcing buffer's parameters and their shapes, inferred where the
    /// declaration leaves them unsized.
    forcing_decls: IndexMap<String, Option<Vec<usize>>>,
    /// The same parameters at their DECLARED shapes, which a provider's sample
    /// is checked against.
    declared_forcing_shapes: IndexMap<String, Option<Vec<usize>>>,
    eliminated: HashSet<String>,
    held_at_ic: HashSet<String>,
    slots: SlotTables,
    param_names: Vec<String>,
    param_index: HashMap<String, usize>,
    param_defaults: Vec<Option<f64>>,
    /// Shaped parameters that reached the scalar table with no value.
    unvalued_shaped_params: Vec<String>,
    forcing_defaults: HashMap<String, Option<(Vec<usize>, Vec<f64>)>>,
    data_fed: Vec<(String, String)>,
}

/// Stages (0)-(5): refuse what cannot be evaluated, classify the variables,
/// infer state shapes, partition the states and lay out the state and
/// parameter tables.
fn classify_model(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    runtime_params: &HashSet<String>,
    supplied: BuildTimeData<'_>,
    any_index: bool,
    ops: &Instances,
) -> Result<Classified, CompileError> {
    // (0) Reject spatial differential operators anywhere in the model's
    // equations or observed-variable expressions (esm-i7b).
    reject_unlowered_spatial_ops(model, ops)?;

    // (0a) Reject an implicit equation: this runtime has no algebraic
    // solve, and every stage below would skip the equation, leaving the
    // unknown at its initial value.
    if let Some(refusal) = crate::compile_error::refuse_implicit_equation(model, None) {
        return Err(refusal);
    }

    // (0a′) Reject an unknown carrying BOTH a derivative equation and a
    // bare-LHS one. esm-spec §4.9.4 counts both, so the document has one
    // more equation than it has unknowns and `validate` reports
    // `equation_count_mismatch`; the build says the same rather than
    // integrating a system free of the constraint the file declares.
    // After mounting, so a pair inside a subsystem is seen under its
    // mounted names, and ahead of `partition_states`, which would
    // otherwise pick one of the two without saying so.
    if let Some((name, diff, alg)) =
        crate::compile_error::first_doubly_defined_unknown(&model.equations)
    {
        return Err(crate::compile_error::doubly_defined_unknown_refusal(
            &name, diff, alg,
        ));
    }

    // (0b) Reject a reference to a variable bound in NONE of the model's
    // binding categories — the same function `crate::prepare` calls on
    // the build-pipeline route
    // (CONFORMANCE_SPEC §5.23; `extra_bound` is empty here because this
    // path's evaluation scope is the model's own declarations). Without
    // it a typo'd/undeclared bare name reaches `lookup_variable`'s final
    // arm, which now fails closed but only names the fault at the drain;
    // catching it HERE names the variable before anything is built.
    check_free_variables(model, index_sets, &[], ops.registry())?;

    // (1) Collect state / parameter / observed variables.
    let (state_vars, param_vars, observed_vars, data_fed) =
        classify_variables(model, runtime_params)?;
    refuse_unsized_scalar_broadcasts(model, &param_vars, &observed_vars, index_sets, supplied)?;

    // (2)+(2b) Infer state shapes from every equation usage, seeding
    // declared array shapes where the index-usage inference left an
    // array state scalar.
    let shape_map = infer_state_shapes(model, &state_vars, index_sets, any_index, ops)?;

    // (3) Partition state variables into integrated / eliminated /
    // held-at-ic.
    let (final_states, eliminated, held_at_ic) = partition_states(model, &state_vars);

    // (4) Build flat offsets and scalar-slot names per state variable.
    let slots = build_slot_tables(model, &final_states, &shape_map)?;

    // (5) Build the param tables.
    let (param_names, param_index, param_defaults) = build_param_tables(model, &param_vars);
    // A SHAPED parameter that reached the scalar table with no value —
    // no `default`, no `distribution`, no inline data, not refreshed
    // from outside. The front door refuses these by name
    // (`crate::problem::esm_problem`, esm-spec §10.10); a lower-level
    // caller reaches them as a solve-time missing parameter.
    let unvalued_shaped_params: Vec<String> = param_vars
        .iter()
        .filter(|name| {
            model.variables.get(**name).is_some_and(|v| {
                v.shape.as_ref().is_some_and(|s| !s.is_empty())
                    && v.default.is_none()
                    && v.distribution.is_none()
            })
        })
        .map(|name| (*name).clone())
        .collect();

    // Stage (6) consumes the observed bodies by NAME (sorted order,
    // exactly the order `classify_variables` produced them in).
    let observed_names: Vec<String> = observed_vars.iter().map(|(n, _)| (*n).clone()).collect();
    // The externally refreshed parameters ride in `observed_vars` with
    // no defining rule (see `classify_variables`); these are the
    // forcing buffer's names.
    let mut forcing_decls: IndexMap<String, Option<Vec<usize>>> = observed_vars
        .iter()
        .filter(|(_, var)| var.var_type == VariableType::Parameter)
        .map(|(name, var)| {
            let shape = match var.shape.as_deref() {
                None => Some(Vec::new()),
                // A declared shape the registry cannot size takes the
                // extents of the parameter's inline array data, when it
                // has some (its rank was checked against the
                // declaration by `lower_inline_array_parameters`), so
                // the default is never checked against a guessed shape.
                Some(decl) => resolve_declared_shape(decl, index_sets).or_else(|| {
                    var.default
                        .as_ref()
                        .filter(|d| d.is_array())
                        .and_then(|d| d.to_dense().ok())
                        .map(|(shape, _)| shape)
                        .filter(|shape| shape.len() == decl.len())
                }),
            };
            ((*name).clone(), shape)
        })
        .collect();
    // The shapes as declared, before inference sizes the unsized
    // ones from how the equations index them: what a provider's
    // sample is checked against.
    // A data-fed parameter declared without a shape takes the shape
    // of its data (esm-spec §4.3.4), so a provider's sample of it is
    // not checked against the one-value box its read defaults to.
    let mut declared_forcing_shapes = forcing_decls.clone();
    for (name, var) in &observed_vars {
        if is_data_fed_unshaped(var)
            && let Some(decl) = declared_forcing_shapes.get_mut(*name)
        {
            *decl = None;
        }
    }
    infer_unsized_forcing_shapes(&mut forcing_decls, &model.equations);
    let forcing_defaults = forcing_default_values(&observed_vars, &forcing_decls)?;
    Ok(Classified {
        observed_names,
        forcing_decls,
        declared_forcing_shapes,
        eliminated,
        held_at_ic,
        slots,
        param_names,
        param_index,
        param_defaults,
        unvalued_shaped_params,
        forcing_defaults,
        data_fed,
    })
}

// ============================================================================
// `from_model` build stages. Each function is one numbered stage of the
// compile pipeline (its number matches the stage comment in
// [`ArrayCompiled::from_model_with_arrays`], which composes them in order); the bodies are
// extracted verbatim from the former inline implementation.
// ============================================================================

/// (0) Reject, at BUILD, every operator this runtime cannot evaluate — the
/// open rewrite-target tier (a spatial `D`, `integral`, a user op, a typo), which the canonical pipeline requires ESD discretization to have
/// rewritten before the simulator sees it (esm-i7b), AND the evaluable-core ops
/// that have no rule in this evaluator because an earlier stage was supposed to
/// eliminate them (`distinct`, `ic`, `enum`, `apply_expression_template`).
///
/// The second half is [`check_evaluable_all`]'s `is_evaluable_op` gate, and it is
/// here because [`eval_op`]'s backstop for an ungated op is `unreachable!` — a
/// PANIC, which is what an author got (exit 101, no diagnostic) from a document
/// that `esm validate` had just passed. The public `eval_expression` gated;
/// this path did not, and `hoist_static_observeds` walked straight into the
/// backstop. Gating the whole model once, at the single funnel every
/// array-runtime build passes through, closes the class rather than the one op
/// that was reported: any of them now raises `unevaluable_operator` naming
/// itself.
///
/// Ordering matters and is already right: `materialize_derived_extents` and
/// `strip_value_invention` run BEFORE the staged build, so by the time this
/// sees the model a derived-set producer has been dropped — what remains is
/// genuinely unevaluable.
fn reject_unlowered_spatial_ops(model: &Model, ops: &Instances) -> Result<(), CompileError> {
    let mut roots: Vec<&Expr> = Vec::new();
    for eq in &model.equations {
        // The `ic` exemption is for the LHS and only the LHS (esm-spec
        // §11.4.1 puts `ic` there). Applying it to the RHS as well let an
        // `ic`-headed RHS — the one shape that is NOT an initial-condition
        // statement — walk past the gate and reach the evaluator, where it is
        // an ordinary unevaluable-core op with no rule.
        evaluable_side(&eq.lhs, &mut roots);
        roots.push(&eq.rhs);
    }
    let mut carried: Vec<Expr> = Vec::new();
    for var in model.variables.values() {
        var.for_each_expression(&mut |expr| carried.push(expr.clone()));
    }
    roots.extend(carried.iter());
    // Every expression, then the body of every operator instance they reach,
    // each once (esm-spec §9.6.3 constraint 6).
    check_evaluable_all(roots, ops)
}

/// The expressions [`check_evaluable_all`] reads on the LEFT side of an equation, with the ONE
/// structural wrapper the array path consumes rather than evaluates unwrapped
/// first: an `ic` LHS (esm-spec §11.4). `ic` is evaluable-core and has no `eval_op` arm —
/// correctly, since initial-condition assembly reads the equation and the
/// evaluator never sees the node — so gating it as an ordinary expression would
/// reject every document that states an initial condition. Its OPERAND is
/// checked, so nothing inside it escapes the gate.
fn evaluable_side<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    if let Expr::Operator(node) = expr
        && node.op == "ic"
    {
        out.extend(node.args.iter());
        return;
    }
    out.push(expr);
}

/// A set of names, hashed with Fx, as the free-variable check credits them
/// from the expressions and probes them at every variable reference.
type NameSet = HashSet<String, rustc_hash::FxBuildHasher>;

/// (0b) Reject a reference to a variable that is bound in NONE of the model's
/// binding categories. Without it a typo'd or undeclared bare name falls
/// through [`lookup_variable`]'s final arm, which fails closed only at the
/// drain, instead of failing loudly at build time. The error is
/// `InterpreterBuildError` / `Unknown variable '{name}' referenced in
/// expression`.
///
/// **ONE gate, and EVERY route calls it** (CONFORMANCE_SPEC §5.23). This is not
/// a compile-path-local check: [`crate::prepare::run_prepare`] — the build
/// pipeline any ingesting document and every `esm simulate` of a relational
/// document takes — calls it too, before it evaluates a single observed. A
/// second copy is exactly how one route came to reach the check and the other
/// to skip it (finding F24, then F25), so this is a shared function rather than
/// a pattern repeated per caller. `extra_bound` carries the names the CALLER's
/// evaluation scope binds outside the model's own declarations.
///
/// The bound set MIRRORS [`lookup_variable`]'s runtime resolution scope so a
/// legitimately runtime-bound name is never rejected — a false positive here
/// would reject a valid model, which is strictly worse than the silent-NaN it
/// closes:
///
///  * `t` — the independent variable (the array path only supports `t`);
///  * every declared model variable — state / parameter / observed, the keys of
///    `model.variables` (a discrete variable is rejected earlier, but its key is
///    still credited);
///  * every equation LHS-defined target (a name defined by an equation even if
///    not carried in `variables`);
///  * `_var` (§6.4 operator placeholder) and the document `index_sets` axis
///    names;
///  * spatial-coordinate symbols — the free symbols of every `ic` RHS (§11.4
///    defines these to BE coordinate expressions) and every spatial-op `dim`;
///  * loop / index binders introduced anywhere in the equation — `faq` /
///    `makearray` `output_idx` & `ranges`, bare `index(array, i…)` subscript
///    positions, an `integral` `int_var`, and
///    `apply_expression_template` `bindings` keys. Collected over the WHOLE
///    equation (both sides unioned) so a stencil offset `index(u, i+1)` sees the
///    `i` bound as a bare position elsewhere in the same equation, and so a
///    symbol bound on the LHS is in scope on the RHS.
///
/// DELIBERATELY CONSERVATIVE SKIPS — a construct here is treated as BOUND, never
/// rejected, because a genuine typo in it is not provably distinguishable at
/// build time from a legitimate runtime-bound name:
///
///  * a DOTTED name (`A.b`) — a qualified cross-namespace reference or, on the
///    coupled/flatten path, an external *forcing* channel name (`M.src`,
///    `Box.scale`) that is UNDECLARED by design and resolved at runtime through
///    the forcing buffer (see [`lookup_variable`]'s final `forcing` arm and the
///    `segmented_refresh_solve` / `refresh_conformance` fixtures, which strip the
///    loader-fed `discrete` declarations precisely so these resolve as bare —
///    but post-flatten DOTTED — forcing names). A dotted typo is genuinely
///    indistinguishable from a dotted forcing name, so it is skipped;
///  * any name used as the HEAD of an `index(name, …)` op ANYWHERE in the model
///    — an array-valued leaf. On a single-model (`from_file`) path a loader-fed
///    forcing FIELD stays BARE and undeclared (the `observed_cadence_tier`
///    fixture's `f`), and a forcing field is always array-valued and read via
///    `index` (a SCALAR forcing goes through `params`/`set_params`, not the
///    buffer). Crediting every `index` head therefore keeps a bare forcing field
///    in scope; the residual conservative cost is that a typo appearing *only* as
///    an `index` head is not caught (reported as a deliberate skip);
///  * an `ic` equation — its RHS is a coordinate expression resolved at `u0`
///    build time by the field evaluator against grid geometry, not by the
///    per-cell RHS oracle; its free symbols are already credited as coordinates
///    above;
///  * a builtin function name spelled as a bare leaf (`exp`, `min`, …).
pub(crate) fn check_free_variables(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    extra_bound: &[String],
    operators: &crate::operator_refs::OperatorRegistry,
) -> Result<(), CompileError> {
    // ---- Build the bound set. ------------------------------------------------
    // The names the model and its caller declare, borrowed; `bound` holds what
    // the expressions themselves credit. A name is bound when either has it.
    let mut declared: HashSet<&str, rustc_hash::FxBuildHasher> = HashSet::default();
    declared.insert("t");
    declared.insert("_var");
    declared.extend(model.variables.keys().map(String::as_str));
    declared.extend(index_sets.keys().map(String::as_str));
    // Names the CALLER's evaluation scope binds that this model does not declare
    // — a build-pipeline caller's const arrays / provider slabs / member-factor
    // columns. Widening the bound set can only ever prevent a false positive,
    // which is this gate's cardinal requirement; the compiled path passes none.
    declared.extend(extra_bound.iter().map(String::as_str));
    // The components the model's own names are qualified under (`M` of a
    // flattened `M.x`, `sub` of a mounted `sub.x`). A dotted name under one of
    // them names this model's variable and must be declared; any other dotted
    // name is a reference resolved outside this check.
    let components: HashSet<&str, rustc_hash::FxBuildHasher> = model
        .variables
        .keys()
        .filter_map(|n| n.split_once('.').map(|(head, _)| head))
        .collect();
    let checked = |name: &str| {
        name.split_once('.')
            .is_none_or(|(head, _)| components.contains(head))
    };
    let mut bound: NameSet = NameSet::default();
    // Each checked equation's binders, collected in this pass over the
    // equations rather than in a second one.
    let mut eq_binders: Vec<NameSet> = Vec::with_capacity(model.equations.len());
    for eq in &model.equations {
        if let Some(v) = equation_defined_var(&eq.lhs) {
            bound.insert(v);
        }
        // §11.4: an `ic` RHS's free symbols name spatial coordinates that are
        // implicitly in scope (e.g. the ignition front `psi(x)` over the bare
        // coordinate `x`). Spatial-op `dim`s name the same axes.
        // And array-valued leaves (potential bare forcing FIELDS) — see the
        // doc note on `collect_dims_and_index_heads`.
        let mut binders = NameSet::default();
        if crate::initialization::is_initialization_equation(eq) {
            if let Some((_, rhs)) = crate::initialization::explicit_form(eq) {
                crate::binders::collect_symbols(rhs, &mut bound);
            }
            collect_dims_and_index_heads(&eq.lhs, &mut bound);
            collect_dims_and_index_heads(&eq.rhs, &mut bound);
        } else {
            collect_dims_heads_and_binders(&eq.lhs, &mut bound, &mut binders, None);
            collect_dims_heads_and_binders(&eq.rhs, &mut bound, &mut binders, Some(false));
            // A definition the right-hand side calls binds what its body binds
            // (esm-spec §9.6.4 rule 2).
            if let Some(r) = crate::operator_refs::reference(&eq.rhs) {
                binders.extend(operators.captured_symbols(r.name).iter().cloned());
            }
        }
        eq_binders.push(binders);
    }
    for var in model.variables.values() {
        var.for_each_expression(&mut |expr| collect_dims_and_index_heads(expr, &mut bound));
    }

    // ---- Check every equation (skipping `ic`) and observed expression. -------
    // Each check sees the shared bound set plus its own expression's binders,
    // added for the check and taken back out after it (see `with_binders`).
    // `flatten` qualifies a loop symbol it does not see bound where it reads
    // it (`M.k` of `index(M.u, k + 1)`), so a qualified name whose local part
    // is a loop symbol the model binds is that symbol.
    let mut loop_symbols: NameSet = NameSet::default();
    for b in &eq_binders {
        loop_symbols.extend(b.iter().cloned());
    }
    for var in model.variables.values() {
        var.for_each_expression(&mut |expr| {
            crate::binders::collect_binders(expr, Binders::ALL, &mut loop_symbols)
        });
    }
    let is_loop_symbol = |name: &str| {
        name.split_once('.')
            .is_some_and(|(_, local)| loop_symbols.contains(local))
    };
    let mut binders: NameSet = NameSet::default();
    for (eq, mut eq_binders) in model.equations.iter().zip(eq_binders) {
        if crate::initialization::is_initialization_equation(eq) {
            continue;
        }
        with_binders(&mut bound, &mut eq_binders, |scope| {
            let is_bound = |name: &str| {
                !checked(name)
                    || declared.contains(name)
                    || scope.contains(name)
                    || is_loop_symbol(name)
            };
            check_expr_free_vars(&eq.lhs, &is_bound, operators)?;
            check_expr_free_vars(&eq.rhs, &is_bound, operators)
        })?;
    }
    for var in model.variables.values() {
        let mut failure = None;
        var.for_each_expression(&mut |expr| {
            if failure.is_some() {
                return;
            }
            crate::binders::collect_binders(expr, Binders::ALL, &mut binders);
            if let Err(e) = with_binders(&mut bound, &mut binders, |scope| {
                check_expr_free_vars(
                    expr,
                    &|name: &str| {
                        !checked(name)
                            || declared.contains(name)
                            || scope.contains(name)
                            || is_loop_symbol(name)
                    },
                    operators,
                )
            }) {
                failure = Some(e);
            }
        });
        if let Some(e) = failure {
            return Err(e);
        }
    }
    Ok(())
}

/// Run `check` against `bound` widened by `binders`, then restore `bound`:
/// only the binders it did not already hold are inserted, and exactly those
/// are removed again. `binders` is left empty for the next expression. The
/// cost is the expression's own binders, not the size of the bound set, so
/// the whole check stays linear in the model.
fn with_binders<T>(
    bound: &mut NameSet,
    binders: &mut NameSet,
    check: impl FnOnce(&NameSet) -> T,
) -> T {
    let mut added: Vec<String> = Vec::new();
    for name in binders.drain() {
        if !bound.contains(&name) {
            bound.insert(name.clone());
            added.push(name);
        }
    }
    let out = check(bound);
    for name in &added {
        bound.remove(name);
    }
    out
}

/// Insert every name `node` binds as one of `kinds` into `out`.
fn insert_binders(node: &ExpressionNode, kinds: Binders, out: &mut NameSet) {
    node.for_each_binder(kinds, |n| {
        if !out.contains(n) {
            out.insert(n.to_string());
        }
    });
}

/// Collect, in one walk of the subtree:
///
/// - the `dim` axis of every node that carries one, regardless of `op`
///   (esm-spec §4.9.1 (ii), as revised): a coordinate axis is resolved
///   STRUCTURALLY by the presence of a `dim` field, not by a hardcoded
///   spatial-operator name list (no op name carries a privileged status).
///   Defensive: the array path rejects unlowered spatial ops earlier, but a
///   coordinate an `ic` RHS shares with a node's `dim` stays creditable;
/// - the name at the HEAD (first arg) of every `index(name, …)` op — an
///   array-valued leaf (a declared state/observed, or a bare, undeclared,
///   loader-fed forcing FIELD read at runtime through the forcing buffer).
///   Crediting these keeps a legitimate bare forcing field in scope.
fn collect_dims_and_index_heads(expr: &Expr, out: &mut NameSet) {
    if let Expr::Operator(node) = expr {
        if let Some(dim) = &node.dim {
            out.insert(dim.clone());
        }
        if node.op == "index"
            && let Some(Expr::Variable(name)) = node.args.first()
        {
            out.insert(name.clone());
        }
        node.for_each_child(&mut |child| collect_dims_and_index_heads(child, out));
    }
}

/// [`collect_dims_and_index_heads`] into `credited` and, in the same walk, the
/// binders into `binders`: every [`Binders::ALL`] binder for a left-hand side
/// (`rhs: None`); for a right-hand side (`rhs: Some(enclosed)`), the same less
/// one case: a bare `index(array, i)` subscript that no enclosing node binds
/// and the left-hand side does not bind either. There it is a READ of `i` with
/// nothing in scope to give it a value — `d ~ index(faq{i}(…), i)` reads the
/// `i` of no loop, since the `faq`'s own `i` is bound only inside it — so it is
/// checked rather than credited. Under any node that carries binders (`faq`,
/// `makearray`, `integral`, a template call…) every bare subscript still
/// counts as a binder.
fn collect_dims_heads_and_binders(
    expr: &Expr,
    credited: &mut NameSet,
    binders: &mut NameSet,
    rhs: Option<bool>,
) {
    let Expr::Operator(node) = expr else {
        return;
    };
    if let Some(dim) = &node.dim {
        credited.insert(dim.clone());
    }
    if node.op == "index"
        && let Some(Expr::Variable(name)) = node.args.first()
    {
        credited.insert(name.clone());
    }
    let child_rhs = match rhs {
        None => {
            insert_binders(node, Binders::ALL, binders);
            None
        }
        Some(enclosed) => {
            let carries = node.carries_binders(Binders::BODY);
            if enclosed || node.op != "index" {
                insert_binders(node, Binders::ALL, binders);
            }
            Some(enclosed || carries)
        }
    };
    node.for_each_child(&mut |child| {
        collect_dims_heads_and_binders(child, credited, binders, child_rhs)
    });
}

/// Reject the first variable reference bound in none of the categories in
/// `scope`, as `Unknown variable '{name}' referenced in
/// expression`. The full expression-bearing
/// child set is descended via [`ExpressionNode::for_each_child`] (args plus the
/// sidecar fields), so a reference hidden in an aggregate body, filter, integral
/// bound, table axis, aggregate key, or template binding is not missed. A `fn`
/// op's callee lives in `node.name` (not a child), so it is never mistaken for a
/// variable.
fn check_expr_free_vars(
    expr: &Expr,
    scope: &dyn Fn(&str) -> bool,
    operators: &crate::operator_refs::OperatorRegistry,
) -> Result<(), CompileError> {
    match expr {
        Expr::Variable(name) => {
            // Derivative markers are always valid; `scope` decides every
            // other name, dotted or not — one spelling an op name included
            // (esm-spec §4.1).
            if name.starts_with("d(") {
                return Ok(());
            }
            if scope(name) {
                return Ok(());
            }
            Err(CompileError::build_err(format!(
                "Unknown variable '{name}' referenced in expression"
            )))
        }
        Expr::Operator(node) => {
            // A reference's binding is read where the body reads its
            // parameter: a loop symbol the body binds there is in scope.
            let captured = crate::operator_refs::reference_node(node)
                .map(|r| operators.captured_symbols(r.name))
                .filter(|c| !c.is_empty());
            let widened = |name: &str| scope(name) || captured.is_some_and(|c| c.contains(name));
            let scope: &dyn Fn(&str) -> bool = if captured.is_some() { &widened } else { scope };
            // A binding of a parameter the body spells only in a literal
            // position (an axis, an index set) names that thing; it reads no
            // variable.
            if let Some(r) = crate::operator_refs::reference_node(node) {
                // A binding of a parameter the body never reads is not
                // evaluated by its expansion: it reads nothing either.
                let literal_only = |p: &str| {
                    let role = operators
                        .get(r.name)
                        .and_then(|d| d.param_roles().get(p).copied());
                    let unread = operators.get(r.name).is_some() && role.is_none();
                    unread
                        || (operators.instance_params(r.name).iter().any(|q| q == p)
                            && !role.is_some_and(|role| role.operand || role.forwarded))
                };
                let mut keys: Vec<&String> = r.bindings.keys().collect();
                keys.sort();
                for k in keys {
                    if literal_only(k) && matches!(r.bindings[k], Expr::Variable(_)) {
                        continue;
                    }
                    check_expr_free_vars(&r.bindings[k], scope, operators)?;
                }
                return Ok(());
            }
            let mut first_err: Option<CompileError> = None;
            node.for_each_child(&mut |child| {
                if first_err.is_none()
                    && let Err(e) = check_expr_free_vars(child, scope, operators)
                {
                    first_err = Some(e);
                }
            });
            match first_err {
                Some(e) => Err(e),
                None => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

/// One state-free observed in the build-time scope a field `ic` reads.
#[derive(Clone, Debug)]
pub(super) struct IcScopeDef {
    pub(super) name: String,
    pub(super) body: Expr,
    /// The other scope definitions the body reads. Each sorts before this one
    /// in [`IcScope::defs`].
    pub(super) deps: Vec<String>,
    /// Every name the body reads that must be bound before it is evaluated:
    /// the observeds it reads, in the scope or not, and the provider-served
    /// fields. An absent one is never handed to the evaluator, which could
    /// only walk the body per cell (and a strict compiler refuse it) before
    /// failing on it; the definition is left out of the scope instead.
    pub(super) needs: Vec<String>,
}

/// The STATE-FREE observeds a field `ic` right-hand side reads (esm-spec
/// §6.6.5 "Build-time evaluation scope"), captured by [`capture_ic_scope`].
#[derive(Clone, Debug, Default)]
pub(super) struct IcScope {
    /// The definitions in the dependency cone of the `ic` right-hand sides,
    /// in dependency order: one forward pass evaluates each after everything
    /// it reads.
    pub(super) defs: Vec<IcScopeDef>,
    /// The observeds in that cone left out of the scope at compile time, with
    /// the reason, for the diagnostic of an `ic` that reads one.
    pub(super) excluded: Vec<(String, String)>,
    /// Each `ic` target whose right-hand side reads a state, directly or
    /// through observeds, with the chain of reads (esm-spec §11.4.2): refused
    /// at construction with `ic_reads_state`.
    pub(super) state_reads: Vec<(String, String)>,
}

/// The names `expr` reads FREE: every variable reference not bound by an
/// enclosing node ([`Binders::BODY`]: a `faq`'s `output_idx` / `ranges` keys,
/// an `integral`'s variable, a template application's parameters). A loop
/// index is no read of the observed or state that happens to share its name.
pub(super) fn free_names(expr: &Expr) -> HashSet<String> {
    crate::binders::free_names(expr, Binders::BODY)
}

/// Memoized walk over the observed definitions marking each one that reads
/// state, directly or through another observed — linear in the definitions'
/// reads.
struct StateTaint<'a> {
    defs: &'a BTreeMap<String, (Expr, HashSet<String>)>,
    is_state: &'a dyn Fn(&str) -> bool,
    /// `None` while a definition is being visited (a cycle reads it as clean:
    /// the cycle itself keeps it out of the scope), then why it is tainted, if
    /// it is.
    marks: HashMap<&'a str, Option<Option<String>>>,
}

impl<'a> StateTaint<'a> {
    fn cause(&mut self, name: &'a str) -> Option<String> {
        match self.marks.get(name) {
            Some(Some(cause)) => return cause.clone(),
            Some(None) => return None,
            None => {}
        }
        self.marks.insert(name, None);
        let defs = self.defs;
        let reads = &defs[name].1;
        let mut cause = reads
            .iter()
            .filter(|n| (self.is_state)(n))
            .min()
            .map(|n| format!("reads '{n}', a state"));
        if cause.is_none() {
            let mut deps: Vec<&'a String> = reads
                .iter()
                .filter(|n| n.as_str() != name && defs.contains_key(n.as_str()))
                .collect();
            deps.sort();
            for dep in deps {
                if let Some(inner) = self.cause(dep) {
                    cause = Some(format!("reads '{dep}', which {inner}"));
                    break;
                }
            }
        }
        self.marks.insert(name, Some(cause.clone()));
        cause
    }
}

/// The STATE-FREE observed definitions the `ic` right-hand sides read
/// (esm-spec §11.4.2, the start-of-run scope).
///
/// A state-free observed — one whose defining expression closes over
/// parameters, inline `const` data, provider-served fields, the independent
/// variable and other state-free observeds, with no state — has a value at
/// the start of the run `t0`, where every `ic` right-hand side is evaluated
/// with `t` bound to `t0` and each data-fed field at its record there. It is
/// what lets a column test seed `u` from a `const` gather, and an air mass
/// start at a layer thickness computed from time-blended surface pressure.
///
/// State-freedom is TRANSITIVE: an observed that reads another observed
/// reading state (`Mz_conv` ← `div_h` ← `conv_x` ← `u`) is not state-free
/// either. A state is an unknown the solver advances; one an algebraic
/// equation defines and this build eliminates is an observed. Only the cone the `ic` right-hand sides actually read is
/// kept, as the Python binding's `_buildtime_observed_arrays` keeps it, so an
/// unrelated observed is never evaluated; it is ordered so one pass evaluates
/// each definition after everything it reads. A definition on a dependency
/// cycle has no such place, and is left out.
///
/// Captured HERE, before stage (6) MOVES each observed's body out of the model,
/// and evaluated lazily by [`ArrayCompiled::resolve_field_ics`] — only when the
/// document actually has a field `ic` to fold.
///
/// What each expression reads is what evaluating it reads
/// ([`initializer_reads`]): an operator call's binding only where the
/// operator's body reads it, as the evaluators do.
fn capture_ic_scope(
    model: &Model,
    flat_ics: &[(String, Expr)],
    observed_names: &[String],
    forcing_names: &IndexMap<String, Option<Vec<usize>>>,
    state_names: &IndexMap<String, VarShape>,
    eliminated: &HashSet<String>,
    ops: &Instances,
) -> IcScope {
    let reads_of = |e: &Expr| initializer_reads(e, ops);
    // The `ic` right-hand sides: the model's own `ic` equations (single-model
    // build) and the flattened system's `field_ics` (coupled build), keyed by
    // their target.
    let ics: Vec<(String, HashSet<String>)> = model
        .equations
        .iter()
        .filter_map(crate::initialization::explicit_form)
        .map(|(target, rhs)| (target.to_string(), reads_of(rhs)))
        .chain(flat_ics.iter().map(|(t, rhs)| (t.clone(), reads_of(rhs))))
        .collect();
    let mut ic_reads: HashSet<String> = ics.iter().flat_map(|(_, r)| r.iter().cloned()).collect();
    // The initialization system's triangular steps read the scope too (they
    // read states by name on purpose, so they are not checked for that).
    for eq in model.initialization_equations.iter().flatten() {
        ic_reads.extend(reads_of(&eq.rhs));
    }
    if ic_reads.is_empty() {
        return IcScope::default();
    }
    let observed: HashSet<&str> = observed_names.iter().map(String::as_str).collect();
    let mut defs: BTreeMap<String, (Expr, HashSet<String>)> = observed_bodies(model)
        .into_iter()
        .filter(|(name, _)| observed.contains(name.as_str()))
        .map(|(name, body)| {
            let reads = reads_of(&body);
            (name, (body, reads))
        })
        .collect();
    // An unknown an algebraic equation defines, with no `D` (one this build
    // eliminates to an observed rule), is an observed too (esm-spec §6.3.1),
    // not a state: its whole-array body is the defining `faq` with the
    // right-hand side's cell expression as its own, or the right-hand side
    // itself.
    for eq in &model.equations {
        let (name, body) = match (&eq.lhs, extract_algebraic_faq(&eq.lhs, &eq.rhs)) {
            (Expr::Operator(lhs), Some(a)) if eliminated.contains(&a.var) => {
                let mut node = lhs.clone();
                std::sync::Arc::make_mut(&mut node).expr = Some(Box::new(a.body));
                (a.var, Expr::Operator(node))
            }
            (Expr::Variable(name), None) if eliminated.contains(name) => {
                (name.clone(), eq.rhs.clone())
            }
            _ => continue,
        };
        defs.entry(name).or_insert_with(|| {
            let reads = reads_of(&body);
            (body, reads)
        });
    }
    let is_state = |n: &str| state_names.contains_key(n);
    let mut taint = StateTaint {
        defs: &defs,
        is_state: &is_state,
        marks: HashMap::new(),
    };

    // An `ic` that reads a state, directly or through observeds, has no value
    // at the start of the run (esm-spec §11.4.2).
    let mut state_reads: Vec<(String, String)> = Vec::new();
    for (target, reads) in &ics {
        let mut sorted: Vec<&String> = reads.iter().collect();
        sorted.sort();
        let direct = sorted
            .iter()
            .find(|n| is_state(n) && !defs.contains_key(n.as_str()));
        let why = match direct {
            Some(n) => Some(format!("reads '{n}', a state")),
            None => sorted.iter().find_map(|n| {
                defs.contains_key(n.as_str())
                    .then(|| taint.cause(n))
                    .flatten()
                    .map(|inner| format!("reads '{n}', which {inner}"))
            }),
        };
        if let Some(why) = why {
            state_reads.push((target.clone(), why));
        }
    }

    // The state-free cone of the `ic` reads.
    let mut excluded: Vec<(String, String)> = Vec::new();
    let mut roots: Vec<String> = ic_reads
        .iter()
        .filter(|n| defs.contains_key(n.as_str()))
        .cloned()
        .collect();
    roots.sort();
    let mut wanted: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut stack: Vec<&str> = roots.iter().map(String::as_str).collect();
    while let Some(name) = stack.pop() {
        if wanted.contains_key(name) || excluded.iter().any(|(n, _)| n == name) {
            continue;
        }
        if let Some(cause) = taint.cause(name) {
            excluded.push((name.to_string(), format!("is not state-free: it {cause}")));
            continue;
        }
        let deps: Vec<&str> = defs[name]
            .1
            .iter()
            .map(String::as_str)
            .filter(|n| *n != name && defs.contains_key(*n))
            .collect();
        stack.extend(&deps);
        wanted.insert(name, deps);
    }
    // A clean definition can still read a tainted one through a cycle the
    // memoized walk saw only half of; keep only reads of the cone.
    for deps in wanted.values_mut() {
        deps.retain(|d| !excluded.iter().any(|(n, _)| n == d));
    }

    // Dependency order (Kahn), ties by name so the order is deterministic.
    let mut pending: BTreeMap<&str, usize> = BTreeMap::new();
    let mut readers: HashMap<&str, Vec<&str>> = HashMap::new();
    for (name, deps) in &wanted {
        pending.insert(name, deps.len());
        for dep in deps {
            readers.entry(dep).or_default().push(name);
        }
    }
    let mut ready: std::collections::BTreeSet<&str> = pending
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(name, _)| *name)
        .collect();
    let mut order: Vec<&str> = Vec::with_capacity(wanted.len());
    while let Some(name) = ready.pop_first() {
        pending.remove(name);
        order.push(name);
        for reader in readers.get(name).into_iter().flatten() {
            if let Some(n) = pending.get_mut(reader) {
                *n -= 1;
                if *n == 0 {
                    ready.insert(reader);
                }
            }
        }
    }
    if !pending.is_empty() {
        let cycle: Vec<&str> = pending.keys().copied().collect();
        let reason = format!(
            "is on, or reads, a dependency cycle among the observeds {}, so no evaluation \
             order exists",
            cycle.join(", ")
        );
        excluded.extend(cycle.iter().map(|n| (n.to_string(), reason.clone())));
    }

    let defs = order
        .into_iter()
        .map(|name| {
            let (body, reads) = &defs[name];
            let mut deps: Vec<String> = wanted[name].iter().map(|d| d.to_string()).collect();
            deps.sort();
            let mut needs: Vec<String> = reads
                .iter()
                .filter(|n| {
                    n.as_str() != name
                        && (defs.contains_key(n.as_str()) || forcing_names.contains_key(n.as_str()))
                })
                .cloned()
                .collect();
            needs.sort();
            IcScopeDef {
                name: name.to_string(),
                body: body.clone(),
                deps,
                needs,
            }
        })
        .collect();
    excluded.sort();
    IcScope {
        defs,
        excluded,
        state_reads,
    }
}

/// Every name evaluating the initializer or scope definition `expr` reads,
/// by an expression or by a join clause: an operator call's bindings only
/// where the operator's body reads them, and the names that body reads free
/// ([`crate::dependency::Reads::of_resolved`], the analysis the observed
/// cadence and the join checks use).
pub(super) fn initializer_reads(expr: &Expr, ops: &Instances) -> HashSet<String> {
    let reads = crate::dependency::Reads::of_resolved(expr, ops);
    reads.names.into_iter().chain(reads.join_names).collect()
}

/// Lower every SHAPED parameter whose value the document itself supplies —
/// INLINE ARRAY DATA (a row-major nested JSON array on its `default`, esm-spec
/// §6.3, and the `parameter_overrides` a test resolves into it, §6.6.2) or a
/// SCALAR broadcast over the declared `shape` — into the `const` observed
/// channel this runtime already evaluates.
///
/// A parameter's value reaches the RHS through the positional scalar `params`
/// vector, which has exactly one f64 per parameter: a whole column has nowhere
/// to live there. It does have somewhere to live as a `const`-op observed —
/// the established self-contained build-time array channel ([`eval_const`],
/// [`collect_const_factor_arrays`], the `ConstArrayScope` gather policy) — so
/// the parameter is re-declared as an observed defined by its own data. That is
/// exactly the lowering a column component had to author by hand as a per-regime
/// rewrite-rule library; doing it here is what lets one shared component carry
/// its profiles inline.
///
/// A SCALAR on a shaped parameter takes the SAME channel, because esm-spec §6.3
/// gives it the same meaning — "the one value applies to every element" — and a
/// scalar `params` slot cannot express that: every per-cell read of the name
/// (`index(ramp, k)`, and the gather `index_array_leaves_by_loops` inserts for a
/// bare whole-array RHS) indexes a scalar, which [`eval_index`] resolves to
/// `NaN`. The solver then fails at `t = 0` naming no parameter at all
/// (EarthSciML/EarthSciAST#219). Broadcasting the scalar here is the shaped
/// UNKNOWN's rule — [`build_slot_tables`] already writes one scalar `default`
/// into every per-cell slot — applied to the parameter side.
///
/// A 0-D parameter is untouched, and so is one with an `update` — fed from
/// OUTSIDE the document (the loader / handler forcing seam, whose data beats a
/// declared default) or recomputed from an `expression` (which
/// `classify_variables` refuses) — and one with a caller-supplied `vi_arrays`
/// entry, which is authoritative over a declared default (the precedence the
/// Julia reference's `_register_inline_array_parameters` takes). So this is a
/// no-op for every document that does not declare a shaped parameter's value
/// inline.
///
/// # Errors
///
/// [`CompileError::InterpreterBuildError`] when an authored array is ragged, is
/// on a parameter that declares no `shape`, or has extents that do not match
/// the declared `shape` resolved against the index-set registry — the
/// load-time shape check esm-spec §6.6.2 requires. Every parameter's inline
/// array is checked, including one this pass leaves untouched.
///
/// A scalar broadcast nothing the build reads names ([`broadcast_is_read`]:
/// the model's equations, initialization equations and parameter updates,
/// `outside_reads`, and the index sets' keyed factors) is removed from
/// the model instead of being lowered, and returned as an
/// [`UnreadBroadcast`] so a solve can still report it on request. A read one
/// is lowered to a `faq` observed broadcasting the number. Its name and
/// unrounded default (absent for empty arrays) are returned for const-array
/// registration and declared join-key validation (CONFORMANCE_SPEC §5.5.5,
/// §5.5.8).
#[allow(clippy::type_complexity)]
fn lower_inline_array_parameters(
    model: &mut Model,
    index_sets: &HashMap<String, IndexSet>,
    external: Option<&HashMap<String, ArrayD<f64>>>,
    keep_at_runtime: &crate::RuntimeArrayParameters,
    outside_reads: &HashSet<String>,
) -> Result<
    (
        HashSet<String>,
        Vec<UnreadBroadcast>,
        HashMap<String, Option<f64>>,
    ),
    CompileError,
> {
    let mut lowered: Vec<(String, crate::ConstValue)> = Vec::new();
    let mut kept: HashSet<String> = HashSet::new();
    let mut unread: Vec<UnreadBroadcast> = Vec::new();
    let mut broadcast: Vec<(String, Vec<String>, f64)> = Vec::new();
    let mut broadcast_defaults = HashMap::new();
    let read = model_reads(model);
    for (name, var) in &mut model.variables {
        if var.var_type != VariableType::Parameter {
            continue;
        }
        let Some(default) = var.default.as_ref() else {
            continue;
        };
        // A parameter with an `update` takes its value from that update, never
        // from this lowering: one fed from outside the model (a data source or
        // a handler) is a forcing slot whose default the forcing buffer serves
        // when no data is supplied (`forcing_default_values`), and one that
        // recomputes itself from an `expression` is refused by
        // `classify_variables`. Lowering either to a `const` observed would
        // freeze it at its default, out of reach of both. Inline array data
        // is still checked against the declared shape first, so a malformed
        // default is reported here as it is for any other parameter.
        if var.update.is_some() {
            if default.is_array() {
                inline_array_default(name, var, default, index_sets)?;
            }
            continue;
        }
        // `runtime_array_parameters`: a shaped parameter with a value and no
        // `update` stays a parameter, read at run time from the forcing buffer
        // (its value seeds the buffer), instead of becoming build-time data.
        // A caller's array counts: `esm_problem` binds it onto `default`.
        if keep_at_runtime.keeps(name) && var.shape.as_deref().is_some_and(|s| !s.is_empty()) {
            kept.insert(name.clone());
            continue;
        }
        // A caller `vi_arrays` entry is authoritative over any declared
        // default, whatever its form.
        let caller_supplied = external.is_some_and(|a| a.contains_key(name));
        if !default.is_array() {
            // esm-spec §6.3 broadcast: one scalar over the whole declared grid.
            // Only for a parameter this document is the sole source of — a 0-D
            // one has no grid to broadcast over.
            let declared = var.shape.as_deref().unwrap_or(&[]);
            if declared.is_empty() || caller_supplied {
                continue;
            }
            // A shape that does not resolve (an unmaterialized derived set) has
            // no extent to broadcast over; leave the parameter alone so the
            // build's own extent checks report any real disagreement.
            let Some(want) = resolve_declared_shape(declared, index_sets) else {
                continue;
            };
            let Some(scalar) = default.as_scalar() else {
                continue;
            };
            // A broadcast nothing reads is dropped rather than materialized:
            // the dense array would be `product(want)` copies of one number,
            // built, interned and carried through every later stage for a
            // variable nothing the build evaluates names. A coupled model
            // mounts every component's input columns, and a document derived
            // for one operator keeps all of them while its equations read a
            // handful, so this is most of such a build's memory.
            if !broadcast_is_read(name, &read, outside_reads, index_sets) {
                unread.push(UnreadBroadcast {
                    name: name.clone(),
                    shape: want,
                    value: crate::precision::active().round(scalar),
                });
                continue;
            }
            // Read, it becomes an observed broadcasting the one number over
            // the declared grid (`p[i, j] = scalar` for every `(i, j)`), not
            // `product(want)` copies of it: the tape lowers that to a fill
            // it can keep at its natural size and read with stride 0
            // (`tape::narrow`), and the interpreter evaluates the literal.
            var.var_type = VariableType::Unknown;
            var.default = None;
            broadcast.push((name.clone(), declared.to_vec(), scalar));
            broadcast_defaults.insert(name.clone(), (!want.contains(&0)).then_some(scalar));
            continue;
        }
        let (shape, values) = inline_array_default(name, var, default, index_sets)?;
        if caller_supplied {
            continue;
        }
        var.var_type = VariableType::Unknown;
        var.default = None;
        lowered.push((name.clone(), crate::ConstValue::from_dense(&shape, values)));
    }
    // A named run-time input must be one this rule would keep: a name that
    // is not a shaped parameter with a value and no `update` is refused, so
    // a misspelled or stale name never leaves its parameter baked unnoticed.
    if let crate::RuntimeArrayParameters::Named(names) = keep_at_runtime {
        let unknown: Vec<&str> = names
            .iter()
            .filter(|n| !kept.contains(*n))
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            return Err(CompileError::InterpreterBuildError {
                details: format!(
                    "runtime_array_parameters names {}, which {} not a shaped parameter with \
                     a value and no `update` in this model (API_SPEC §5.8)",
                    unknown
                        .iter()
                        .map(|n| format!("'{n}'"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    if unknown.len() == 1 { "is" } else { "are" }
                ),
            });
        }
    }
    for u in &unread {
        model.variables.shift_remove(&u.name);
    }
    for (name, declared, scalar) in broadcast {
        let idx: Vec<String> = (0..declared.len())
            .map(|d| format!("__broadcast_{name}_{d}"))
            .collect();
        let ranges: HashMap<String, crate::types::RangeSpec> = idx
            .iter()
            .zip(&declared)
            .map(|(i, set)| {
                (
                    i.clone(),
                    crate::types::RangeSpec::IndexSetRef {
                        from: set.clone(),
                        of: None,
                    },
                )
            })
            .collect();
        model.equations.push(crate::types::Equation {
            lhs: Expr::Variable(name),
            rhs: Expr::operator(ExpressionNode {
                op: "faq".to_string(),
                output_idx: Some(idx),
                ranges: Some(ranges),
                expr: Some(Box::new(Expr::Number(scalar))),
                ..Default::default()
            }),
            comment: None,
        });
    }
    for (name, value) in lowered {
        // A bare-variable LHS makes it an OBSERVED (esm-spec §6.3.1), and a
        // `const` RHS makes it build-time data — the same pair
        // `rewrite_equation_to_const` produces for a materialized relational
        // output.
        model.equations.push(crate::types::Equation {
            lhs: Expr::Variable(name),
            rhs: Expr::operator(ExpressionNode {
                op: "const".to_string(),
                value: Some(value),
                ..Default::default()
            }),
            comment: None,
        });
    }
    Ok((kept, unread, broadcast_defaults))
}

/// A shaped parameter with a scalar default that nothing the build reads
/// names, which [`lower_inline_array_parameters`] drops instead of
/// broadcasting over its grid. Its value is one number over `shape`, so a
/// solve that is asked for it by name (`SolveOptions::output_observed`) can
/// still report it without the build ever materializing it.
#[derive(Clone, Debug)]
pub(crate) struct UnreadBroadcast {
    /// The parameter's (qualified) name.
    pub(crate) name: String,
    /// Its declared shape, resolved against the index-set registry.
    pub(crate) shape: Vec<usize>,
    /// The one value of every element, rounded to the working precision.
    pub(crate) value: f64,
}

/// Every name the expressions of a flattened system read that the model
/// [`model_from_flattened_with`] assembles from it does not carry, but that
/// the build compiles against that model all the same: each field `ic`
/// right-hand side ([`FlattenedSystem::field_ics`], read by
/// [`capture_ic_scope`] and [`classify_field_ics`]), each `guesses` entry
/// (the initialization's starting points), and every initialization equation,
/// including the implicit part a caller may take. A variable one of these
/// reads is not unread.
fn reads_beside_model(flat: &FlattenedSystem) -> HashSet<String> {
    let mut out = HashSet::new();
    for (_, rhs) in &flat.field_ics {
        note_reads(rhs, &mut out);
    }
    for guess in flat.guesses.values() {
        note_reads(guess, &mut out);
    }
    for eq in &flat.initialization_equations {
        note_reads(&eq.lhs, &mut out);
        note_reads(&eq.rhs, &mut out);
    }
    out
}

/// Every name the build evaluates out of `model` itself: the free names of
/// its equations and initialization equations, and of each expression of a
/// variable's `update`, with the join columns they carry ([`note_reads`]).
fn model_reads(model: &Model) -> HashSet<String> {
    let mut out = HashSet::new();
    for eq in model
        .equations
        .iter()
        .chain(model.initialization_equations.iter().flatten())
    {
        note_reads(&eq.lhs, &mut out);
        note_reads(&eq.rhs, &mut out);
    }
    for update in model.variables.values().filter_map(|v| v.update.as_ref()) {
        update.for_each_expression_at(&mut |e, _| note_reads(e, &mut out));
    }
    out
}

/// Add to `out` every name `expr` reads: its free variable references
/// ([`free_names`]) and the variable references its `join` clauses carry as
/// plain strings ([`crate::join::JoinClause::map_reference_names`]).
fn note_reads(expr: &Expr, out: &mut HashSet<String>) {
    crate::binders::for_each_free_name(expr, Binders::BODY, &mut |n| {
        if !out.contains(n) {
            out.insert(n.to_string());
        }
    });
    fn joins(expr: &Expr, out: &mut HashSet<String>) {
        let Expr::Operator(node) = expr else { return };
        for clause in node.join.iter().flatten() {
            let seen = RefCell::new(Vec::new());
            clause.map_reference_names(|n| {
                seen.borrow_mut().push(n.clone());
                n.clone()
            });
            out.extend(seen.into_inner());
        }
        node.for_each_child(&mut |child| joins(child, out));
    }
    joins(expr, out);
}

/// Whether the build reads the shaped parameter `name`: the model's own
/// expressions name it (`model_reads`), something compiled against the model
/// from outside it does (`outside_reads`, [`reads_beside_model`]), or an
/// index set's keyed factor — a ragged set's `offsets` / `values`, a derived
/// set's `member_factor` — may resolve to it: by exact name or as a dotted
/// suffix, the candidates [`apply_ragged_factor_scope`] and
/// [`bind_member_factors`] choose among after this pass.
fn broadcast_is_read(
    name: &str,
    model_reads: &HashSet<String>,
    outside_reads: &HashSet<String>,
    index_sets: &HashMap<String, IndexSet>,
) -> bool {
    model_reads.contains(name)
        || outside_reads.contains(name)
        || index_sets
            .values()
            .flat_map(|s| {
                [
                    s.offsets.as_deref(),
                    s.values.as_deref(),
                    s.member_factor.as_deref(),
                ]
            })
            .flatten()
            .any(|f| name == f || name.strip_suffix(f).is_some_and(|head| head.ends_with('.')))
}

/// Parameter `name`'s inline array `default` as a dense array, checked
/// against its declared `shape`: the declaration must exist (only a SHAPED
/// variable takes a nested array, esm-spec §6.3) and, where it resolves
/// against the index-set registry, match the data's extents (esm-spec §6.6.2).
///
/// # Errors
///
/// [`CompileError::InterpreterBuildError`] when the parameter declares no
/// `shape`; `inline_array_shape_mismatch` ([`inline_shape_mismatch`]) when the
/// data is ragged or its rank or extents disagree with the declaration.
fn inline_array_default(
    name: &str,
    var: &ModelVariable,
    default: &crate::types::InlineValue,
    index_sets: &HashMap<String, IndexSet>,
) -> Result<(Vec<usize>, Vec<f64>), CompileError> {
    let (shape, values) = default
        .to_dense()
        .map_err(|e| inline_shape_mismatch(format!("parameter '{name}'"), e))?;
    let declared = var.shape.as_deref().unwrap_or(&[]);
    if declared.is_empty() {
        return Err(CompileError::build_err(format!(
            "parameter '{name}' carries inline array data but declares no `shape`; only a \
             SHAPED variable takes a nested array (esm-spec §6.3)"
        )));
    }
    if declared.len() != shape.len() {
        return Err(inline_shape_mismatch(
            format!("parameter '{name}'"),
            format!(
                "inline array data has shape {shape:?}, but the declared shape {declared:?} has \
                 {} axes",
                declared.len()
            ),
        ));
    }
    if let Some(want) = resolve_declared_shape(declared, index_sets)
        && want != shape
    {
        return Err(shape_disagreement(
            &format!("parameter '{name}'"),
            &shape,
            &want,
        ));
    }
    Ok((shape, values))
}

/// The build's refusal of inline array data — a shaped variable's `default`,
/// an inline test's override, a caller's array — whose rank, extents or
/// nesting disagree with the declared `shape` after metaparameter folding:
/// `inline_array_shape_mismatch` (esm-spec §6.3, §6.6.2; CONFORMANCE_SPEC
/// §5.28.4). `validate()` reports it where every axis is sized at load; this
/// is where an axis sized only at build is caught.
fn inline_shape_mismatch(
    subject: impl std::fmt::Display,
    detail: impl std::fmt::Display,
) -> CompileError {
    CompileError::coded_build_err(
        crate::diagnostic::codes::INLINE_ARRAY_SHAPE_MISMATCH,
        inline_shape_mismatch_text(subject, detail),
    )
}

/// The text of an [`inline_shape_mismatch`], code first, for a site that
/// reports the refusal as a message rather than a [`CompileError`].
pub(crate) fn inline_shape_mismatch_text(
    subject: impl std::fmt::Display,
    detail: impl std::fmt::Display,
) -> String {
    format!(
        "{}: {subject}: {detail} (esm-spec §6.6.2 — the array MUST match the variable's \
         declared shape after metaparameter folding)",
        crate::diagnostic::codes::INLINE_ARRAY_SHAPE_MISMATCH
    )
}

/// [`inline_shape_mismatch`] for dense data of extents `shape` where the
/// declaration resolves to `want`.
fn shape_disagreement(subject: &str, shape: &[usize], want: &[usize]) -> CompileError {
    inline_shape_mismatch(
        subject,
        format!(
            "inline array data has shape {shape:?}, which does not match the declared shape {want:?}"
        ),
    )
}

/// Each parameter whose inline array `default` is shaped over a `derived`
/// index set: its name, declared shape and the data's extents. Such an axis
/// has no extent until value invention sizes it, after
/// [`lower_inline_array_parameters`] has run, so the comparison waits for
/// [`refuse_derived_axis_mismatches`]. A caller's `vi_arrays` entry is
/// authoritative over the default and is not checked against it; ragged data
/// is left to the lowering, which refuses it.
fn inline_arrays_over_derived_axes(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    caller_arrays: Option<&HashMap<String, ArrayD<f64>>>,
) -> Vec<(String, Vec<String>, Vec<usize>)> {
    if !index_sets.values().any(|s| s.kind == "derived") {
        return Vec::new();
    }
    model
        .variables
        .iter()
        .filter(|(name, var)| {
            var.var_type == VariableType::Parameter
                && !caller_arrays.is_some_and(|a| a.contains_key(*name))
        })
        .filter_map(|(name, var)| {
            let declared = var.shape.as_deref()?;
            if !declared
                .iter()
                .any(|s| index_sets.get(s).is_some_and(|is| is.kind == "derived"))
            {
                return None;
            }
            let (shape, _) = var.default_array()?.ok()?;
            Some((name.clone(), declared.to_vec(), shape))
        })
        .collect()
}

/// Refuse every [`inline_arrays_over_derived_axes`] entry whose data
/// disagrees with its declared shape once value invention has sized the
/// derived sets (`extents`, keyed by each set's `from_faq`).
fn refuse_derived_axis_mismatches(
    arrays: &[(String, Vec<String>, Vec<usize>)],
    index_sets: &HashMap<String, IndexSet>,
    extents: &HashMap<String, i64>,
) -> Result<(), CompileError> {
    for (name, declared, shape) in arrays {
        let want: Option<Vec<usize>> = declared
            .iter()
            .map(|s| {
                let is = index_sets.get(s)?;
                match is.kind.as_str() {
                    "derived" => usize::try_from(*extents.get(is.from_faq.as_deref()?)?).ok(),
                    _ => resolve_declared_shape(std::slice::from_ref(s), index_sets)?.pop(),
                }
            })
            .collect();
        if let Some(want) = want
            && want != *shape
        {
            return Err(shape_disagreement(
                &format!("parameter '{name}'"),
                shape,
                &want,
            ));
        }
    }
    Ok(())
}

/// The value of each shaped parameter the document supplies — inline array
/// data, or one scalar broadcast over its declared grid — as dense arrays,
/// without rewriting the model: the values [`lower_inline_array_parameters`]
/// lowers. The build pipeline binds these, as the compile path does, so an
/// observed it evaluates can read them. A parameter whose data does not
/// resolve to its declared shape is left out: the compile path reports it.
///
/// Unlike the compile path, this does not drop a scalar broadcast nothing
/// reads ([`UnreadBroadcast`]): every such parameter is returned, because
/// the build pipeline evaluates its observed graph against these arrays
/// before any read set of the compiled model is known.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn inline_parameter_arrays(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
) -> Vec<(String, ArrayD<f64>)> {
    let mut out = Vec::new();
    for (name, var) in &model.variables {
        if var.var_type != VariableType::Parameter {
            continue;
        }
        let Some(default) = var.default.as_ref() else {
            continue;
        };
        // A parameter with an `update` takes its value from that update, as
        // on the compile path: it is no build-time data.
        let declared = var.shape.as_deref().unwrap_or(&[]);
        if declared.is_empty() || var.update.is_some() {
            continue;
        }
        let want = resolve_declared_shape(declared, index_sets);
        let (shape, values) = if default.is_array() {
            match default.to_dense() {
                Ok((shape, values)) if want.as_ref().is_none_or(|w| *w == shape) => (shape, values),
                _ => continue,
            }
        } else {
            let (Some(want), Some(scalar)) = (want, default.as_scalar()) else {
                continue;
            };
            let n = want.iter().copied().product::<usize>();
            (want, vec![scalar; n])
        };
        let prec = crate::precision::active();
        let values: Vec<f64> = values.into_iter().map(|v| prec.round(v)).collect();
        if let Ok(a) = ArrayD::from_shape_vec(IxDyn(&shape), values) {
            out.push((name.clone(), a));
        }
    }
    out
}

/// (1) Collect state / parameter / observed variables (sorted by name for a
/// deterministic build).
///
/// Every category is DERIVED (esm-spec §6.3.1), never read off a declared type:
/// an unknown is an ODE state or an observed according to the equation that
/// defines it, and a parameter is Brownian or discrete according to its
/// `update`. A Brownian parameter is refused (`unsupported_construct`), never
/// a silent drop, and so is a discrete one this backend cannot refresh.
#[allow(clippy::type_complexity)]
fn classify_variables<'m>(
    model: &'m Model,
    runtime_params: &HashSet<String>,
) -> Result<
    (
        Vec<&'m String>,
        Vec<&'m String>,
        Vec<(&'m String, &'m ModelVariable)>,
        Vec<(String, String)>,
    ),
    CompileError,
> {
    let mut state_vars: Vec<&'m String> = Vec::new();
    let mut param_vars: Vec<&'m String> = Vec::new();
    let mut observed_vars: Vec<(&'m String, &'m ModelVariable)> = Vec::new();
    // The DATA-FED parameters this classification routes to the forcing
    // channel, each with the `data_sources` key its `update` names
    // (esm-spec §9.6.6 `data_source_unbound`). Recorded here because this is
    // the point that decides a parameter's fate, so the list carries exactly
    // the names the runtime will look up in the forcing buffer — no second
    // flatten, and no re-derivation of the document's namespacing.
    let mut data_fed: Vec<(String, String)> = Vec::new();

    let class = crate::classification::VariableRoles::of(model);

    let mut var_keys: Vec<&String> = model.variables.keys().collect();
    var_keys.sort_unstable();
    for name in var_keys {
        let var = &model.variables[name];
        match var.var_type {
            // An ALGEBRAIC unknown joins the states: it is solved for rather
            // than eliminated, exactly as it was before 1.0.0 when it was
            // declared `state` and pinned by an expression-LHS equation.
            VariableType::Unknown => {
                if class.is_observed(name) {
                    observed_vars.push((name, var));
                } else {
                    state_vars.push(name);
                }
            }
            VariableType::Parameter => {
                // A shaped parameter left as a run-time input
                // (`runtime_array_parameters`) is read from the forcing
                // buffer, as an externally refreshed one is.
                if runtime_params.contains(name) {
                    observed_vars.push((name, var));
                    continue;
                }
                if class.is_brownian(name) {
                    return Err(CompileError::UnsupportedConstruct {
                        construct: crate::compile_error::WIENER_NOISE,
                        evaluator: crate::compile_error::ARRAY_EVALUATOR,
                        detail: format!("parameter '{name}'"),
                    });
                }
                if class.is_discrete_parameter(name) {
                    // A parameter refreshed from OUTSIDE the model — a `from`
                    // binding to a data source, or a registered `handler` — IS
                    // the forcing seam: its value is written into the forcing
                    // buffer between segments (by `crate::provider`'s refresh
                    // executor, or by the host through `forcing_handle`) and
                    // read back at the RHS. That is exactly the slot an
                    // observed with no defining rule occupies, so it goes
                    // there: `build_observed_rules` lowers only observeds that
                    // HAVE a definition, and `lookup_variable`'s forcing arm
                    // resolves the name at evaluation time.
                    if externally_refreshed(var) {
                        if let Some(source) = var.update.as_ref().and_then(data_feed_source) {
                            data_fed.push((name.clone(), source.to_string()));
                        }
                        observed_vars.push((name, var));
                        continue;
                    }
                    // What is left is a parameter that recomputes itself from a
                    // symbolic `expression` at each refresh, which needs event
                    // machinery this backend does not have: esm-spec §5.4 makes
                    // `schedule` / `condition` / `crossing` updates the 1.0.0
                    // spelling of the discrete and continuous events that
                    // wrote parameters. Binning it as a state (integrated) or a
                    // plain parameter (frozen) would both be WRONG — and
                    // silently so. Fail loudly instead, naming the rule kinds;
                    // the document still VALIDATES, it just cannot be simulated
                    // by this backend yet.
                    let kinds: Vec<&str> = var
                        .update
                        .iter()
                        .flat_map(|spec| spec.rules())
                        .filter(|rule| {
                            rule.value()
                                .is_some_and(|v| v.from.is_none() && v.handler.is_none())
                        })
                        .map(|rule| rule.kind())
                        .collect();
                    return Err(CompileError::UnsupportedFeatureError {
                        feature: "discrete".to_string(),
                        message: format!(
                            "Rust array simulation backend does not yet support a discrete parameter that recomputes itself symbolically; parameter '{name}' carries an `expression` update of kind {} (esm-spec §5.4: the event-driven parameter update)",
                            kinds
                                .iter()
                                .map(|k| format!("`{k}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    });
                }
                param_vars.push(name);
            }
        }
    }
    Ok((state_vars, param_vars, observed_vars, data_fed))
}

/// A scalar supplies a broadcast value but cannot size the grid it fills.
/// Array-valued producers and parameters supplied through the forcing channel
/// have their own sizing paths and are handled by those paths.
/// Parameters without a default are handled by the missing-data checks.
fn refuse_unsized_scalar_broadcasts(
    model: &Model,
    params: &[&String],
    observed: &[(&String, &ModelVariable)],
    index_sets: &HashMap<String, IndexSet>,
    supplied: BuildTimeData<'_>,
) -> Result<(), CompileError> {
    let missing_axis = |var: &ModelVariable| {
        var.shape
            .as_ref()
            .is_some_and(|shape| shape.iter().any(|axis| !index_sets.contains_key(axis)))
    };
    let has_supplied_array = |name: &str| supplied.vi_arrays.is_some_and(|a| a.contains_key(name));
    let mut candidates: Vec<&String> = params
        .iter()
        .copied()
        .filter(|name| {
            let var = &model.variables[*name];
            missing_axis(var)
                && !has_supplied_array(name)
                && var.default.as_ref().is_some_and(|value| !value.is_array())
        })
        .collect();
    let unsized_observed: HashSet<&str> = observed
        .iter()
        .filter(|(name, var)| {
            var.var_type == VariableType::Unknown && missing_axis(var) && !has_supplied_array(name)
        })
        .map(|(name, _)| name.as_str())
        .collect();
    if !unsized_observed.is_empty() {
        for eq in &model.equations {
            let scalar_literal = match &eq.rhs {
                Expr::Integer(_) | Expr::Number(_) => true,
                Expr::Operator(node) if node.op == "const" => {
                    node.value.as_ref().is_some_and(|value| value.is_number())
                }
                _ => false,
            };
            if let Expr::Variable(name) = &eq.lhs
                && unsized_observed.contains(name.as_str())
                && scalar_literal
            {
                candidates.push(name);
            }
        }
    }
    if let Some(name) = candidates.into_iter().next() {
        let shape = model.variables[name]
            .shape
            .as_ref()
            .expect("candidate declares a shape");
        let missing: Vec<&String> = shape
            .iter()
            .filter(|axis| !index_sets.contains_key(*axis))
            .collect();
        return Err(CompileError::build_err(format!(
            "'{name}' declares shape {shape:?}, but index set(s) {missing:?} are not \
             declared in the document `index_sets` registry and no bound array \
             supplies their extents (esm-spec §6.3, §9.7.10)"
        )));
    }
    Ok(())
}

/// (2) Infer shapes for state variables from all equation usages, then (2b)
/// overwrite with each state's declared array `shape` where one is declared
/// and resolves. The declared shape (index-set names resolved to sizes via
/// the document registry) is AUTHORITATIVE over usage inference (esm-spec
/// §11), matching the Python binding: a whole-array `D(state)` never
/// index-uses the state, so inference alone collapses it to a scalar; and an
/// observed's halo gather (`index(q, clamp(i±k))` inside an extended-grid
/// aggregate, e.g. the duo grid's `duo_extend`) index-uses the state at
/// offsets past its true extent, so inference alone WIDENS it past the grid.
/// Usage inference remains the fallback for states with no (resolvable)
/// declared shape.
/// `any_index`: whether the model has an `index` node at all; without one no
/// equation indexes a state, and every state's inferred shape is empty.
fn infer_state_shapes(
    model: &Model,
    state_vars: &[&String],
    index_sets: &HashMap<String, IndexSet>,
    any_index: bool,
    ops: &Instances,
) -> Result<HashMap<String, Vec<usize>>, CompileError> {
    // An `index` may sit in an operator reference's body.
    let mut shape_map = if any_index || !ops.registry().is_empty() {
        infer_shapes(state_vars, &model.equations, ops)?
    } else {
        state_vars
            .iter()
            .map(|name| ((*name).clone(), Vec::new()))
            .collect()
    };

    // (2a) A declared shape naming an index set the registry does not hold, on a
    // state no equation indexes, has no extent from either source. Laying it out
    // as one scalar slot would integrate a field the document says is arrayed, so
    // refuse it as Julia's tree-walk does (`E_TREEWALK_UNDECLARED_INDEX_SET`). A
    // name the registry holds but cannot size yet (an unmaterialized derived set)
    // is not this case, and neither is a state its equations index.
    for name in state_vars {
        let Some(decl) = model.variables.get(*name).and_then(|v| v.shape.as_ref()) else {
            continue;
        };
        let undeclared: Vec<&str> = decl
            .iter()
            .filter(|axis| !index_sets.contains_key(axis.as_str()))
            .map(String::as_str)
            .collect();
        if undeclared.is_empty() || shape_map.get(*name).is_some_and(|s| !s.is_empty()) {
            continue;
        }
        return Err(CompileError::build_err(format!(
            "state '{name}' declares shape {decl:?}, but index set(s) {undeclared:?} are not \
             declared in the document `index_sets` registry and no equation indexes the state, \
             so it has no extent; declare them, or inject the grid that does (esm-spec §6.3, \
             §9.7.10: a name still unresolved after injection is an error at the build)"
        )));
    }

    // (2b) Declared shapes are authoritative wherever they resolve.
    for name in state_vars {
        if let Some(decl) = model.variables.get(*name).and_then(|v| v.shape.as_ref()) {
            if !decl.is_empty() {
                if let Some(resolved) = resolve_declared_shape(decl, index_sets) {
                    shape_map.insert((*name).clone(), resolved);
                }
            }
        }
    }
    Ok(shape_map)
}

/// (3) Partition state variables into `(final_states, eliminated, held_at_ic)`.
/// A state with a `D` equation is integrated; one defined by an algebraic
/// equation (but no `D`) is eliminated to an observed; one with neither (an
/// `ic`-only field) is carried at its ic with zero derivative — kept as a
/// state so its cells are enumerated and held constant.
fn partition_states(
    model: &Model,
    state_vars: &[&String],
) -> (Vec<String>, HashSet<String>, HashSet<String>) {
    // The scalar derivative targets borrow their names (one per state in a
    // scalar document); the rarer `faq` targets are owned.
    let mut scalar_targets: rustc_hash::FxHashSet<&str> = rustc_hash::FxHashSet::default();
    let mut faq_targets: HashSet<String> = HashSet::new();
    for eq in &model.equations {
        if let Some(name) = derivative_scalar_target(&eq.lhs) {
            scalar_targets.insert(name);
        }
        if let Some(DerivArrayop { var: name, .. }) = extract_derivative_faq(&eq.lhs, &eq.rhs) {
            faq_targets.insert(name);
        }
    }
    let is_derivative_target =
        |name: &str| scalar_targets.contains(name) || faq_targets.contains(name);
    let algebraic_defined = collect_algebraic_defined(&model.equations);

    let mut final_states: Vec<String> = Vec::new();
    let mut eliminated: HashSet<String> = HashSet::new();
    let mut held_at_ic: HashSet<String> = HashSet::new();
    for name in state_vars {
        if is_derivative_target(name) {
            final_states.push((*name).clone());
        } else if algebraic_defined.contains(*name) {
            // No D equation, but an algebraic equation defines it.
            eliminated.insert((*name).clone());
        } else {
            // No D and no algebraic definition: hold at ic (zero derivative).
            final_states.push((*name).clone());
            held_at_ic.insert((*name).clone());
        }
    }
    (final_states, eliminated, held_at_ic)
}

/// Flat state-vector tables built by [`build_slot_tables`] (stage 4),
/// mirroring the corresponding [`ArrayCompiled`] fields: per-variable
/// shape/offset descriptions and per-variable defaults. Per-slot names are
/// not built: they follow from the layout (see `layout::slot_name`).
struct SlotTables {
    var_shapes: IndexMap<String, VarShape>,
    state_defaults: Vec<StateDefault>,
    n_states: usize,
}

/// (4) Build the flat offset and extents per state variable (column-major
/// slot enumeration within each), with each variable's default.
///
/// # Errors
///
/// `inline_array_shape_mismatch` ([`inline_shape_mismatch`]) when a state's
/// inline array `default` (esm-spec §6.3) is ragged or does not match its
/// resolved grid shape.
fn build_slot_tables(
    model: &Model,
    final_states: &[String],
    shape_map: &HashMap<String, Vec<usize>>,
) -> Result<SlotTables, CompileError> {
    let mut var_shapes: IndexMap<String, VarShape> = IndexMap::new();
    let mut state_defaults: Vec<StateDefault> = Vec::with_capacity(final_states.len());
    let mut flat_offset: usize = 0;

    for name in final_states {
        let shape = shape_map.get(name).cloned().unwrap_or_default();
        let origin: Vec<i64> = if shape.is_empty() {
            Vec::new()
        } else {
            vec![1i64; shape.len()]
        };
        let var = model.variables.get(name);
        // A SHAPED unknown may declare its whole initial profile as INLINE
        // ARRAY DATA (esm-spec §6.3) instead of one broadcast scalar. It is
        // kept ROW-major (the authored nesting's order) and gathered into the
        // column-major slots when the initial state is built. A ragged array
        // or a shape that disagrees with the slots is a build error, never a
        // silently mis-seeded state vector.
        let default = match var.and_then(|v| v.default_array()) {
            Some(Ok((dshape, values))) => {
                if dshape != shape {
                    return Err(shape_disagreement(
                        &format!("state '{name}'"),
                        &dshape,
                        &shape,
                    ));
                }
                if shape.is_empty() {
                    StateDefault::Scalar(var.and_then(|v| v.default_scalar()))
                } else {
                    StateDefault::Field(values)
                }
            }
            Some(Err(e)) => return Err(inline_shape_mismatch(format!("state '{name}'"), e)),
            _ => StateDefault::Scalar(var.and_then(|v| v.default_scalar())),
        };
        let total = shape.iter().copied().product::<usize>();
        state_defaults.push(default);
        var_shapes.insert(
            name.clone(),
            VarShape {
                shape,
                origin,
                flat_offset,
            },
        );
        flat_offset += total;
    }

    Ok(SlotTables {
        var_shapes,
        state_defaults,
        n_states: flat_offset,
    })
}

/// (5) Build the param tables: positional names, name → position index, and
/// per-position defaults.
fn build_param_tables(
    model: &Model,
    param_vars: &[&String],
) -> (Vec<String>, HashMap<String, usize>, Vec<Option<f64>>) {
    let param_names: Vec<String> = param_vars.iter().map(|s| (*s).clone()).collect();
    let param_index: HashMap<String, usize> = param_names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.clone(), i))
        .collect();
    let param_defaults: Vec<Option<f64>> = param_vars
        .iter()
        .map(|n| model.variables.get(*n).and_then(|v| v.default_scalar()))
        .collect();
    (param_names, param_index, param_defaults)
}

// ============================================================================
// Causal self-reference (recurrence) along one index axis — esm-spec §4.3.1.1
// ============================================================================
//
// An equation defining an array-shaped unknown `V` whose RHS reads
// `index(V, …)` at a strictly earlier position along one of the defining
// aggregate's output axes is a RECURRENCE DEFINITION of `V`. Detection is
// structural and costs a document that has no such read one walk of each
// algebraic RHS at build time; everything below is skipped when
// `collect_self_reads` finds nothing, which is the overwhelmingly common case.
// The analysis itself is shared with the validator: `crate::causal_self_read`.

/// A recurrence definition, lowered to the frame + per-cell body the sweep
/// runs (see [`AlgebraicRule::Recurrence`]).
pub(super) struct RecurLowering {
    pub(super) idx_names: Vec<String>,
    pub(super) ranges: Vec<(i64, i64)>,
    pub(super) body: Expr,
    pub(super) axis: usize,
    pub(super) max_lag: i64,
    pub(super) lag_proven: bool,
}

impl RecurLowering {
    /// A recurrence with a bare LHS defines the entire declared array.
    pub(super) fn check_shape(
        &self,
        var: &str,
        declared: Option<&[usize]>,
    ) -> Result<(), CompileError> {
        if let Some(declared) = declared {
            let (shape, _) = super::rhs::recur_frame(&self.ranges);
            if shape.as_slice() != declared {
                return Err(CompileError::coded_build_err(
                    crate::diagnostic::codes::ARRAY_SHAPE_MISMATCH,
                    format!(
                        "array_shape_mismatch: '{var}' declares extents {declared:?}, but its defining faq ranges over extents {shape:?} (esm-spec §6.3.1)"
                    ),
                ));
            }
        }
        Ok(())
    }
}

fn recur_err(code: &'static str, detail: String) -> CompileError {
    CompileError::coded_build_err(code, format!("{code}: {detail}"))
}

/// The build error for a causal self-read that is not well founded.
fn recurrence_defect_error(
    var: &str,
    idx_names: &[String],
    defect: SelfReadDefect,
) -> CompileError {
    let detail = match defect {
        SelfReadDefect::Arity { supplied, axes } => format!(
            "a self-read of '{var}' supplies {supplied} indices but its frame has {axes} axes \
             ({idx_names:?}). Every causal self-read indexes every axis (esm-spec §4.3.1.1)."
        ),
        SelfReadDefect::MemberSelect { hi, .. } => format!(
            "a read of the stacked recurrence group '{var}' does not select a member with a \
             constant in 1..{hi} (esm-spec §4.3.1.2)."
        ),
        SelfReadDefect::Forward { d } => format!(
            "index {d} of a self-read of '{var}' names the cell being written, or a LATER one, \
             on axis '{}'. A causal self-reference reads strictly EARLIER positions; no sweep \
             order can satisfy a forward or same-cell read (esm-spec §4.3.1.1).",
            idx_names[d]
        ),
        SelfReadDefect::MultiAxis { .. } => format!(
            "a self-read of '{var}' is offset on more than one axis. A causal self-reference \
             folds along exactly ONE axis; every other index must be the bare frame symbol \
             (esm-spec §4.3.1.1)."
        ),
        SelfReadDefect::NotAffine { d } | SelfReadDefect::Coefficient { d, .. } => {
            let sym = &idx_names[d];
            format!(
                "index {d} of a self-read of '{var}' is not an offset of the frame symbol \
                 '{sym}'. A causal self-read names a position RELATIVE to the cell being \
                 written — `{sym} - c`, `{sym} - a`, `{sym} - a - c` — so that which axis the \
                 recurrence folds along, and in which direction, is decidable. An index that \
                 does not carry '{sym}' with coefficient 1 (a bare constant, `2*{sym}`, another \
                 axis's symbol) is rejected rather than guessed at (esm-spec §4.3.1.1). {}",
                causal_self_read::data_lag_guidance(var, sym)
            )
        }
        SelfReadDefect::SameCell => format!(
            "a self-read of '{var}' is at the SAME cell on every axis, so it defines '{var}' in \
             terms of itself rather than of an earlier position. A causal self-reference must \
             be strictly earlier along one axis (esm-spec §4.3.1.1)."
        ),
        SelfReadDefect::AxisDisagree { prev, d } => format!(
            "the self-reads of '{var}' disagree on the recurrence axis: one folds along '{}' and \
             another along '{}'. A definition folds along exactly one axis (esm-spec §4.3.1.1).",
            idx_names[prev], idx_names[d]
        ),
        SelfReadDefect::PeerUnproven { target, d } => format!(
            "the read of '{target}' in the definition of '{var}' is not provably strictly \
             earlier on axis '{}' (esm-spec §4.3.1.2).",
            idx_names[d]
        ),
    };
    recur_err("recurrence_not_wellfounded", detail)
}

/// Is `e` an `index(var, sym…)` whose indices are exactly `idx_names` in order
/// — the §4.3 indexed-`faq` LHS form?
fn lhs_identity_gather(e: &Expr, var: &str, idx_names: &[String]) -> bool {
    let Expr::Operator(node) = e else {
        return false;
    };
    if node.op != "index" || node.args.len() != idx_names.len() + 1 {
        return false;
    }
    if !matches!(node.args.first(), Some(Expr::Variable(v)) if v == var) {
        return false;
    }
    node.args[1..]
        .iter()
        .zip(idx_names)
        .all(|(a, want)| matches!(a, Expr::Variable(v) if v == want))
}

/// Cell-restrict a `faq` that produces the whole frame: move its output
/// indices out to the enclosing sweep, keeping its contraction, `filter`,
/// `reduce`, `join` and `key` intact so the body evaluates at one cell exactly
/// as §4.3.1 specifies for a non-recurrent aggregate.
///
/// When there is nothing left to contract or gate, the restriction IS the body,
/// so the wrapper is dropped — the common shape (`s[k] = f(s[k-1])`) then walks
/// one expression per cell rather than re-deriving an empty contraction.
pub(super) fn cell_restrict_aggregate(node: &ExpressionNode, idx_names: &[String]) -> Expr {
    let body = node
        .expr
        .as_deref()
        .cloned()
        .unwrap_or(Expr::Number(f64::NAN));
    let remaining: HashMap<String, crate::types::RangeSpec> = node
        .ranges
        .as_ref()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| !idx_names.iter().any(|n| n == *k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    let gated = node.filter.is_some()
        || node.join.is_some()
        || node.key.is_some()
        || node.distinct == Some(true);
    if remaining.is_empty() && !gated {
        return body;
    }
    let mut restricted = node.clone();
    restricted.output_idx = Some(Vec::new());
    restricted.ranges = Some(remaining);
    Expr::operator(restricted)
}

/// Recognize and lower a recurrence definition of `var`.
///
/// `Ok(None)` — no causal self-read, so this equation is compiled exactly as it
/// was before this feature existed. `Err(…)` — a self-read that is not a
/// well-founded causal read, reported with the esm-spec §4.3.1.1 code. Never a
/// silent fallback: the pre-feature behaviour for every rejected shape here was
/// a plausible wrong number. The caller obtains `rhs` through
/// [`causal_self_read::recurrence_rhs`] to expose a referenced frame.
pub(super) fn lower_recurrence(
    var: &str,
    lhs: &Expr,
    rhs: &Expr,
) -> Result<Option<RecurLowering>, CompileError> {
    let found = causal_self_read::collect_self_reads(rhs, &[var], &|spec| {
        spec.bounds().map(|b| (b[0], b[1]))
    });
    if found.reads.is_empty() {
        return Ok(None);
    }
    if found.bare.is_some() {
        return Err(recur_err(
            "recurrence_not_wellfounded",
            format!(
                "'{var}' is read BARE in its own defining equation as well as through `index`. \
                 A bare read names the whole array, which does not exist while the recurrence \
                 sweeps it; read every self-reference through `index` at a strictly earlier \
                 position (esm-spec §4.3.1.1)."
            ),
        ));
    }

    // ---- the cell frame ----------------------------------------------------
    // Either the indexed-`faq` LHS form (`faq{expr: V[k…]} ~ …`) or a
    // bare LHS whose RHS is an aggregate over V's axes. Anything else has no
    // frame to sweep.
    let frame_node: &ExpressionNode = match (lhs, rhs) {
        (Expr::Operator(l), _) if crate::faq::is_faq_op(&l.op) => l.as_ref(),
        (Expr::Variable(v), Expr::Operator(r)) if v == var && crate::faq::is_faq_op(&r.op) => {
            r.as_ref()
        }
        _ => {
            return Err(recur_err(
                "recurrence_unsupported_form",
                format!(
                    "the definition of '{var}' reads '{var}' at an earlier position, but its \
                     shape gives the runtime no cell frame to sweep. Write the recurrence as one \
                     `faq` over the variable's axes — either `{var} ~ aggregate{{…}}` or \
                     `aggregate{{expr: index({var}, k…)}} ~ …` — with the base case as an \
                     `ifelse` guard in the body (esm-spec §4.3.1.1)."
                ),
            ));
        }
    };
    let idx_names: Vec<String> = frame_node.output_idx.clone().unwrap_or_default();
    if idx_names.is_empty() || idx_names.iter().any(|n| n.parse::<i64>().is_ok()) {
        return Err(recur_err(
            "recurrence_unsupported_form",
            format!(
                "the recurrence definition of '{var}' has no symbolic output index to fold \
                 along (`output_idx` is {idx_names:?}). A literal singleton dimension cannot be \
                 a recurrence axis (esm-spec §4.3.1.1)."
            ),
        ));
    }
    let ranges_map = frame_node.ranges.clone().unwrap_or_default();
    let mut ranges: Vec<(i64, i64)> = Vec::with_capacity(idx_names.len());
    for n in &idx_names {
        match ranges_map.get(n) {
            // `Interval` specifically: a stepped axis was refused before its
            // range was lowered (`refuse_stepped_frames`), and a ragged /
            // derived / unresolved axis has no static total order to fold
            // along at all.
            Some(crate::types::RangeSpec::Interval([lo, hi])) => ranges.push((*lo, *hi)),
            other => {
                return Err(recur_err(
                    "recurrence_not_wellfounded",
                    format!(
                        "axis '{n}' of the recurrence definition of '{var}' is not a static \
                         unit-step ascending interval (range: {other:?}). A ragged, derived, \
                         strided or unresolved axis carries no total order to fold along \
                         (esm-spec §4.3.1.1)."
                    ),
                ));
            }
        }
    }

    // ---- the axis and the derived lag bound --------------------------------
    let frame_env: HashMap<String, (i64, i64)> = idx_names
        .iter()
        .cloned()
        .zip(ranges.iter().copied())
        .collect();
    let member_axis = idx_names
        .iter()
        .position(|n| n == super::recurrence_group::MEMBER_SYM)
        .map(|d| (d, ranges[d].1));
    let fold = causal_self_read::classify_self_reads(
        &found.reads,
        var,
        &idx_names,
        &frame_env,
        member_axis,
    )
    .map_err(|defect| recurrence_defect_error(var, &idx_names, defect))?;
    let Some(axis) = fold.axis else {
        // Every read is a stacked group's same-cell read of an earlier member,
        // which names no axis to fold along.
        return Err(recur_err(
            "recurrence_not_wellfounded",
            format!(
                "every self-read of '{var}' is at the SAME cell on every axis, so it defines \
                 '{var}' in terms of itself rather than of an earlier position. A causal \
                 self-reference must be strictly earlier along one axis (esm-spec §4.3.1.1)."
            ),
        ));
    };
    let (max_lag, lag_proven) = (fold.max_lag, fold.lag_proven);
    if ranges[axis].0 != 1 {
        return Err(recur_err(
            "recurrence_not_wellfounded",
            causal_self_read::AxisDefect::Start(ranges[axis].0).message(var, &idx_names[axis]),
        ));
    }

    // ---- the per-cell body -------------------------------------------------
    let body = match rhs {
        Expr::Operator(r)
            if crate::faq::is_faq_op(&r.op)
                && r.output_idx.as_deref() == Some(idx_names.as_slice()) =>
        {
            cell_restrict_aggregate(r, &idx_names)
        }
        // The indexed-`faq` LHS form whose RHS is already a cell body, or an
        // RHS aggregate over a DIFFERENT frame (which cannot be restricted onto
        // this one).
        other => {
            if lhs_identity_gather(
                frame_node.expr.as_deref().unwrap_or(&Expr::Integer(0)),
                var,
                &idx_names,
            ) {
                other.clone()
            } else {
                return Err(recur_err(
                    "recurrence_unsupported_form",
                    format!(
                        "the recurrence definition of '{var}' cannot be restricted to one cell: \
                         its RHS is not a `faq` over the frame {idx_names:?}, and its LHS \
                         is not the identity gather `index({var}, {})`. A self-read reached only \
                         through a `makearray` region, a `reshape`/`transpose`/`concat` operand, \
                         or an aggregate over a different frame cannot be sequenced cell by cell \
                         — the region order of a `makearray` fixes which write WINS, not the \
                         order cells are EVALUATED in (esm-spec §4.3.1.1, §4.3.2).",
                        idx_names.join(", ")
                    ),
                ));
            }
        }
    };

    Ok(Some(RecurLowering {
        idx_names,
        ranges,
        body,
        axis,
        max_lag,
        lag_proven,
    }))
}

/// (6) Build observed algebraic rules from eliminated state variables AND
/// from declared observed variables that define an expression, then (6b)
/// dependency-order them so each rule is evaluated only after the observeds it
/// reads: a chain `const` table → `w = FAQ(table)` → `area = FAQ(w)` must
/// materialize `w` before the FAQ over it. The rules are collected in sorted/equation order, which is
/// NOT dependency order; the stable Kahn sweep ([`dependency_order_observed`])
/// preserves declaration order among independent observeds (mirrors Python
/// `simulation._order_observed_equations`).
fn build_observed_rules(
    model: &mut Model,
    observed_names: &[String],
    eliminated: &HashSet<String>,
    index_sets: &HashMap<String, IndexSet>,
    shapes: &ShapeTable,
    array_axes: &HashMap<String, Vec<String>>,
    ops: &Instances,
) -> Result<Vec<AlgebraicRule>, CompileError> {
    let mut observed_rules: Vec<AlgebraicRule> = Vec::new();
    // Read only for a bare-index definition.
    let declared: std::cell::OnceCell<HashSet<String>> = std::cell::OnceCell::new();

    // Declared observed variables with an `expression` field. An array-shaped
    // observed — a discretization-agnostic PDE leaf's `psi_x`, `grad_mag`,
    // `U_n`, `S_n`, a `const`-op field, a keyed-factor alias — is evaluated
    // WHOLESALE here: `eval` looks each array-valued observed reference up in
    // the observed-array map and broadcasts the elementwise ops over it, so a
    // readable intermediate decomposition (WS4) already runs as authored. The
    // rules are dependency-ordered below, so `grad_mag` materializes before
    // `U_n`/`S_n` read it.
    //
    // The definition is the EQUATION whose LHS names the unknown — esm 1.0.0
    // states an unknown's behaviour in `equations` and nowhere else, so this
    // reads the equation rather than the removed `variables[..].expression`
    // field. `observed_names` preserves the sorted order `classify_variables`
    // produced, so the rule order — and the stable dependency ordering below —
    // is unchanged.
    //
    // WHICH rule form it lowers to is decided by the LHS, and both forms matter:
    //
    // * a `faq` LHS (`faq{expr: w[i]} ~ aggregate{…}`) is a PER-CELL
    //   definition and lowers to [`AlgebraicRule::ArrayLoop`], the form a
    //   per-cell definition takes. Lowering it as a wholesale body instead
    //   silently drops a varying array observed onto the per-cell oracle — the
    //   dominant per-step cost for a coupled behaviour stack;
    // * a bare-variable LHS lowers WHOLESALE through [`lower_algebraic_body`]:
    //   `eval` materializes the body's arrays and broadcasts the elementwise ops
    //   over them, so a readable intermediate decomposition runs as authored.
    // The variables whose shape their data-fed parameters' data decides:
    // see [`AlgebraicRule::Scalar`]'s `data_shaped`.
    let data_shaped_of = |name: &str| shapes.data_shaped(name).map(std::sync::Arc::from);
    let mut def_eqs: HashMap<&str, Vec<&crate::types::Equation>> = HashMap::new();
    for eq in &model.equations {
        if let crate::classification::LhsFormRef::Bare(name) =
            crate::classification::lhs_form_ref(&eq.lhs)
        {
            def_eqs.entry(name).or_default().push(eq);
        }
    }
    for name in observed_names {
        let Some((eq, others)) = def_eqs.get(name.as_str()).and_then(|e| e.split_first()) else {
            continue;
        };
        // A bare-index LHS (`index(V, k…) ~ rhs`, esm-spec §6.3.1) binds none of
        // its subscripts, so it runs only in the form whose range the RHS
        // supplies; see [`check_bare_index_definition`].
        let check_bare_index = |eq: &crate::types::Equation, check_extent: bool| match &eq.lhs {
            Expr::Operator(lhs) if lhs.op == "index" => {
                let declared = declared.get_or_init(|| model.variables.keys().cloned().collect());
                let array = ops.expanded_root(&eq.rhs);
                check_bare_index_definition(name, lhs, &array, array_axes, declared)?;
                if check_extent && let Expr::Operator(rhs) = array.as_ref() {
                    check_observed_frame_extent(model, name, rhs, index_sets)?;
                }
                Ok::<(), CompileError>(())
            }
            _ => Ok(()),
        };
        if !others.is_empty() && !others_are_zero_fill(model, name, eq, others, index_sets) {
            let equations = &def_eqs[name.as_str()];
            equations
                .iter()
                .try_for_each(|eq| check_bare_index(eq, false))?;
            return Err(split_definition_refusal(model, name, equations, index_sets));
        }
        check_bare_index(eq, true)?;
        // A CAUSAL SELF-REFERENCE (esm-spec §4.3.1.1) is recognized before
        // either ordinary lowering, because both of them would compile the
        // self-read as a gather on a variable that is not bound anywhere — the
        // pre-feature behaviour, which validated and then produced nothing.
        // `None` here means the RHS contains no self-read at all, so every
        // existing document takes exactly the paths below, unchanged.
        let rhs = causal_self_read::recurrence_rhs(&eq.rhs, &[name], ops);
        if let Some(r) = lower_recurrence(name, &eq.lhs, &rhs)? {
            if let Expr::Operator(lhs) = &eq.lhs {
                check_observed_frame_extent(model, name, lhs, index_sets)?;
            } else {
                let shape = model.variables[name]
                    .shape
                    .as_deref()
                    .and_then(|shape| resolve_declared_shape(shape, index_sets));
                r.check_shape(name, shape.as_deref())?;
            }
            observed_rules.push(AlgebraicRule::Recurrence {
                var: name.clone(),
                output_idx_names: r.idx_names,
                output_ranges: r.ranges,
                body: std::sync::Arc::new(r.body),
                axis: r.axis,
                max_lag: r.max_lag,
                lag_proven: r.lag_proven,
            });
            continue;
        }
        if let Some(a) = extract_algebraic_faq(&eq.lhs, &eq.rhs) {
            if let Expr::Operator(lhs) = &eq.lhs {
                check_observed_frame_extent(model, name, lhs, index_sets)?;
            }
            observed_rules.push(a.into_rule(&eq.rhs));
        } else {
            observed_rules.push(lower_algebraic_body(
                name,
                eq.rhs.clone(),
                array_axes,
                index_sets,
                data_shaped_of(name),
                ops,
            )?);
        }
    }

    // Algebraic faq equations for ELIMINATED state variables — the same two
    // forms, for a name the DAE pass removed from the state vector rather than
    // one the classification calls observed. An observed's own defining equation
    // was lowered above, so it is skipped here rather than emitted twice.
    let is_observed: HashSet<&str> = if eliminated.is_empty() {
        HashSet::new()
    } else {
        observed_names.iter().map(String::as_str).collect()
    };
    for eq in &model.equations {
        if let Some(a) = extract_algebraic_faq(&eq.lhs, &eq.rhs) {
            if eliminated.contains(&a.var) && !is_observed.contains(a.var.as_str()) {
                let rhs = causal_self_read::recurrence_rhs(&eq.rhs, &[&a.var], ops);
                if let Some(r) = lower_recurrence(&a.var, &eq.lhs, &rhs)? {
                    observed_rules.push(AlgebraicRule::Recurrence {
                        var: a.var.clone(),
                        output_idx_names: r.idx_names,
                        output_ranges: r.ranges,
                        body: std::sync::Arc::new(r.body),
                        axis: r.axis,
                        max_lag: r.max_lag,
                        lag_proven: r.lag_proven,
                    });
                    continue;
                }
                observed_rules.push(a.into_rule(&eq.rhs));
            }
            continue;
        }
        if let Expr::Variable(name) = &eq.lhs
            && eliminated.contains(name)
            && !is_observed.contains(name.as_str())
        {
            observed_rules.push(lower_algebraic_body(
                name,
                eq.rhs.clone(),
                array_axes,
                index_sets,
                data_shaped_of(name),
                ops,
            )?);
        }
    }
    dependency_order_observed(observed_rules)
}

/// Whether `eq`, the first of several definitions of `name`, gives it its
/// values on its own: every other one sets its cells to 0, and `eq`'s frame ends
/// where `name` does. The array a rule builds from such a frame holds 0 in the
/// cells before it.
fn others_are_zero_fill(
    model: &Model,
    name: &str,
    eq: &crate::types::Equation,
    others: &[&crate::types::Equation],
    index_sets: &HashMap<String, IndexSet>,
) -> bool {
    let zero = |e: &Expr| match e {
        Expr::Number(v) => *v == 0.0,
        Expr::Integer(v) => *v == 0,
        _ => false,
    };
    let declared = model
        .variables
        .get(name)
        .and_then(|v| resolve_declared_shape(v.shape.as_deref()?, index_sets));
    use crate::region_cover::{Region, check_cover, lhs_region};
    let (Some(declared), Some(rule)) = (declared, extract_algebraic_faq(&eq.lhs, &eq.rhs)) else {
        return false;
    };
    let shape: Vec<_> = declared.iter().map(|&n| n as i64).collect();
    if rule.ranges.len() != shape.len()
        || !rule
            .ranges
            .iter()
            .zip(&shape)
            .all(|(&(lo, hi), &n)| 1 <= lo && lo <= hi && hi == n)
        || !others.iter().all(|other| zero(&other.rhs))
    {
        return false;
    }
    // check_cover skips unknown regions and inconsistent ranks. Require
    // concrete boxes so success proves the zeros fill exactly the gaps.
    let regions: Vec<_> = std::iter::once(eq)
        .chain(others.iter().copied())
        .map(|e| lhs_region(&e.lhs, &|_| None))
        .collect();
    regions
        .iter()
        .all(|r| matches!(r, Region::Box(b) if b.len() == shape.len()))
        && check_cover(&regions, Some(&shape)).is_none()
}

/// The refusal of an observed unknown whose cells several equations define
/// between them. The definitions may cover it exactly once and balance
/// (esm-spec §4.9.4), but each rule built here defines the whole of its
/// unknown, so one of them would be dropped: `array_shape_mismatch`, as for any
/// definition whose frame starts at 1 and is not the declared shape
/// (CONFORMANCE_SPEC §5.36.2), and `unsupported_construct` where no frame says.
fn split_definition_refusal(
    model: &Model,
    name: &str,
    equations: &[&crate::types::Equation],
    index_sets: &HashMap<String, IndexSet>,
) -> CompileError {
    equations
        .iter()
        .filter_map(|eq| faq_node(&eq.lhs))
        .find_map(|frame| check_observed_frame_extent(model, name, frame, index_sets).err())
        .unwrap_or_else(|| CompileError::UnsupportedConstruct {
            construct: crate::compile_error::SPLIT_DEFINITION,
            evaluator: crate::compile_error::ARRAY_EVALUATOR,
            detail: format!(
                "of '{name}': {} equations each define some of its cells",
                equations.len()
            ),
        })
}

fn check_observed_frame_extent(
    model: &Model,
    name: &str,
    frame: &ExpressionNode,
    index_sets: &HashMap<String, IndexSet>,
) -> Result<(), CompileError> {
    let Some(shape) = model.variables.get(name).and_then(|v| v.shape.as_deref()) else {
        return Ok(());
    };
    let Some(declared) = resolve_declared_shape(shape, index_sets) else {
        return Ok(());
    };
    let (Some(indices), Some(ranges)) = (&frame.output_idx, &frame.ranges) else {
        return Ok(());
    };
    if indices.is_empty() || indices.len() != declared.len() {
        return Ok(());
    }
    // Static named ranges have already been resolved into one-based intervals.
    let produced: Option<Vec<usize>> = indices
        .iter()
        .map(|index| match ranges.get(index)? {
            crate::types::RangeSpec::Interval([1, end]) => usize::try_from(*end).ok(),
            _ => None,
        })
        .collect();
    if let Some(produced) = produced
        && produced != declared
    {
        return Err(extent_mismatch(name, &declared, &produced));
    }
    Ok(())
}

/// Refuse a bare-index observed definition that is not the runnable form.
///
/// `index(V, k…) ~ rhs` binds none of `k…`, so the range has to come from the
/// right-hand side: the definition runs exactly when `rhs` is a `faq` whose
/// `output_idx` names the subscripts, in order (esm-spec §6.3.1,
/// CONFORMANCE_SPEC §5.36.2). That RHS is already the whole array, which is what
/// the wholesale lowering evaluates. Any other spelling — a scalar RHS, an offset
/// or permuted subscript, a subscript count that disagrees with `V`'s declared
/// rank — would be lowered as if its RHS were the whole array, which writes the
/// wrong cells for an offset and cannot integrate for a scalar, so it is refused.
///
/// The gather must also be the DIRECT one, `index(V, k…)`: the base name is read
/// through nested `index` / `broadcast` wrappers, but `index(index(V, j), k)`
/// addresses a cell of a cell, not the whole of `V`, so it is refused rather
/// than lowered as though its RHS were all of `V`.
///
/// Flatten namespaces a free subscript (`k` becomes `Model.k`) but not a `faq`
/// binder, so a subscript matches its binder in either spelling.
///
/// Checked first: a plain-symbol subscript at any level of the gather that the
/// right-hand `faq` does not bind and that names no declared variable is an
/// index symbol nothing binds — `unbound_index_symbol` (esm-spec §6.3.1), the
/// finding `validate` reports for the same left-hand side.
fn check_bare_index_definition(
    name: &str,
    lhs: &ExpressionNode,
    rhs: &Expr,
    array_axes: &HashMap<String, Vec<String>>,
    declared: &HashSet<String>,
) -> Result<(), CompileError> {
    let head_is_the_variable = matches!(lhs.args.first(), Some(Expr::Variable(_)));
    let subs = lhs.args.get(1..).unwrap_or_default();
    let prefix = name.rfind('.').map_or("", |p| &name[..=p]);
    let names_binder = |sub: &Expr, binder: &String| match sub {
        Expr::Variable(v) => v == binder || v.strip_prefix(prefix) == Some(binder.as_str()),
        _ => false,
    };
    let frame: &[String] = match rhs {
        Expr::Operator(node) if is_faq_op(&node.op) => node.output_idx.as_deref().unwrap_or(&[]),
        _ => &[],
    };
    let mut gather = Some(lhs);
    while let Some(g) = gather {
        for sub in g.args.iter().skip(1) {
            if let Expr::Variable(v) = sub
                && !declared.contains(v)
                && !frame.iter().any(|b| names_binder(sub, b))
            {
                let sym = v.strip_prefix(prefix).unwrap_or(v);
                return Err(CompileError::coded_build_err(
                    crate::diagnostic::codes::UNBOUND_INDEX_SYMBOL,
                    format!(
                        "{}: equation defining '{name}' subscripts its left-hand side with \
                         '{sym}', which no faq binds (esm-spec §6.3.1)",
                        crate::diagnostic::codes::UNBOUND_INDEX_SYMBOL
                    ),
                ));
            }
        }
        gather = match g.args.first() {
            Some(Expr::Operator(inner)) if inner.op == "index" => Some(inner),
            _ => None,
        };
    }
    let binds_subscripts = match rhs {
        Expr::Operator(node) if is_faq_op(&node.op) => match node.output_idx.as_deref() {
            Some(frame) => {
                !subs.is_empty()
                    && frame.len() == subs.len()
                    && subs.iter().zip(frame).all(|(s, b)| names_binder(s, b))
            }
            None => false,
        },
        _ => false,
    };
    let rank_agrees = match array_axes.get(name) {
        Some(axes) => axes.len() == subs.len(),
        None => true,
    };
    if head_is_the_variable && binds_subscripts && rank_agrees {
        return Ok(());
    }
    Err(CompileError::coded_build_err(
        crate::diagnostic::codes::INDEXED_DEFINITION_UNSUPPORTED_FORM,
        format!(
            "indexed_definition_unsupported_form: '{name}' is defined by a bare-index LHS that \
             is not runnable; the RHS must be a `faq` whose `output_idx` names the LHS \
             subscripts in order (esm-spec §6.3.1)"
        ),
    ))
}

/// Wrap one algebraic body — a declared observed's `expression`, or the RHS of
/// a bare-`Variable`-LHS equation — in the rule form that evaluates it
/// correctly.
///
/// The default, and what every already-correct model keeps byte for byte, is
/// the WHOLESALE [`AlgebraicRule::Scalar`]: `eval` materializes the body's
/// arrays and broadcasts the elementwise ops over them. That broadcast is
/// POSITIONAL, so it is only right when the operands already sit on the
/// result's axes in the result's order.
///
/// When the target declares a `shape` and an operand does not carry all of it
/// (`p3: [lon,lat,lev] = w2 * z1` with `w2: [lon,lat]` and `z1: [lev]`),
/// positional broadcasting cannot express what the index-set names mean — each
/// operand must replicate along the axes it does NOT carry (esm-spec §4.3.4).
/// Such a body is lowered to the per-cell [`AlgebraicRule::ArrayLoop`] form
/// instead, which gathers each operand at its own axes exactly as the
/// equivalent `faq` spelling would. An operand carrying an index set the
/// result does not have is rejected by [`build_gather_plan`].
fn lower_algebraic_body(
    name: &str,
    body: Expr,
    array_axes: &HashMap<String, Vec<String>>,
    index_sets: &HashMap<String, IndexSet>,
    data_shaped: Option<std::sync::Arc<[String]>>,
    ops: &Instances,
) -> Result<AlgebraicRule, CompileError> {
    let declared_shape = array_axes
        .get(name)
        .and_then(|axes| resolve_declared_shape(axes, index_sets));
    let scalar_rule = |body: Expr| AlgebraicRule::Scalar {
        var: name.to_string(),
        body: std::sync::Arc::new(body),
        declared_shape: declared_shape.clone(),
        data_shaped: data_shaped.clone(),
    };
    let Some(target_axes) = array_axes.get(name) else {
        return Ok(scalar_rule(body));
    };
    let plan = build_gather_plan(&body, array_axes, name, Some(target_axes.as_slice()), false)?;
    if plan_is_identity(&plan, target_axes.len()) {
        return Ok(scalar_rule(body));
    }
    // Name alignment IS needed, but the declared axes cannot be densely sized
    // (a derived / ragged index set): keep the wholesale rule rather than
    // fabricate loop bounds.
    let Some(extents) = resolve_declared_shape(target_axes, index_sets) else {
        return Ok(scalar_rule(body));
    };
    let loops = fresh_loops(&body, ops, "_lp", &format!("_{name}"), extents.len());
    let output_ranges: Vec<(i64, i64)> = extents.iter().map(|n| (1i64, *n as i64)).collect();
    let looped = index_array_leaves_by_loops(
        &body,
        array_axes,
        Some(&plan),
        &loops,
        &mut ArrayProducerRefs::new(Instances::empty()),
    );
    Ok(AlgebraicRule::ArrayLoop {
        var: name.to_string(),
        output_idx_names: loops,
        output_ranges,
        body: std::sync::Arc::new(looped),
    })
}

/// Classify scoped-reference / array `ic` equations (esm-spec §11.4.1) out of
/// the rule builder into `field_ics`, mirroring the flatten-path
/// classification — a single-model (`from_file`) build must fold
/// coordinate-expression / broadcast-constant ics into `u0` exactly as the
/// coupled path does. The RHS collected here has already been range-resolved
/// against the document registry by [`ArrayCompiled::from_model_with_arrays`].
fn classify_field_ics(model: &Model) -> Vec<(String, Expr)> {
    model
        .equations
        .iter()
        .filter_map(crate::initialization::explicit_form)
        .map(|(target, rhs)| (target.to_string(), rhs.clone()))
        .collect()
}

/// The triangular steps of the initialization system (esm-spec §11.4.3) the
/// build evaluates, in order, each as `(target, rhs)` in the form
/// [`ArrayCompiled::seed_initialization_equations`] evaluates: those with a
/// bare-variable left-hand side.
///
/// `u ~ faq(…)` with output indices stays as written. Any other right-hand
/// side of a target with index-set axes (`array_axes`) denotes the `faq` over
/// those axes, its array operands each read at the cell by index-set NAME
/// ([`lift_by_name`]): a lower-rank operand repeats along the axes it does not
/// carry (esm-spec §4.3.4, §11.4.3 "Arrays"). A scalar target keeps its
/// right-hand side.
fn classify_initialization_equations(
    model: &Model,
    array_axes: &HashMap<String, Vec<String>>,
    ops: &Instances,
) -> Result<Vec<(String, Expr)>, CompileError> {
    let mut out = Vec::new();
    for eq in model.initialization_equations.iter().flatten() {
        let Expr::Variable(target) = &eq.lhs else {
            continue;
        };
        let rhs = match array_axes.get(target) {
            Some(axes) if !is_cell_assigning_faq(&eq.rhs) => {
                lift_by_name(target, &eq.rhs, axes, array_axes, ops)?
            }
            _ => eq.rhs.clone(),
        };
        out.push((target.clone(), rhs));
    }
    Ok(out)
}

/// Whether `rhs` is a `faq` with an output index over a range other than the
/// target's whole extent: one that assigns some cells of its target, not a
/// whole field.
fn assigns_some_cells(rhs: &Expr, target: Option<&VarShape>) -> bool {
    let Expr::Operator(node) = rhs else {
        return false;
    };
    let (Some(vs), true) = (target, is_cell_assigning_faq(rhs)) else {
        return false;
    };
    let out: Vec<&String> = node.output_idx.iter().flatten().collect();
    if out.len() != vs.shape.len() {
        return false;
    }
    out.iter().enumerate().any(|(d, i)| {
        match node
            .ranges
            .as_ref()
            .and_then(|r| r.get(*i))
            .and_then(|r| r.bounds())
        {
            Some([lo, hi]) => lo != vs.origin[d] || hi != vs.origin[d] + vs.shape[d] as i64 - 1,
            None => false,
        }
    })
}

/// Whether `rhs` is a `faq` with output indices: one that assigns the cells
/// of its ranges.
pub(crate) fn is_cell_assigning_faq(rhs: &Expr) -> bool {
    matches!(rhs, Expr::Operator(node)
        if crate::faq::is_faq_op(&node.op)
            && node.output_idx.as_ref().is_some_and(|o| !o.is_empty()))
}

/// The explicit initial conditions, each array one whose whole-array
/// right-hand side reads an operand of other axes than its target's —
/// MOSAIC Kelvin's `ic(aw) ~ aw0`, `aw` over `[lev, bin]` and `aw0` over
/// `[lev]` — written as the `faq` over the target's axes that aligns the
/// operands by index-set name (esm-spec §4.3.4 rule 1, §11.4.3 "Arrays").
/// Every other initial condition is kept as written. One that cannot align
/// is left for the field-`ic` path to refuse.
fn align_field_ics(
    field_ics: Vec<(String, Expr)>,
    array_axes: &HashMap<String, Vec<String>>,
    ops: &Instances,
) -> Vec<(String, Expr)> {
    field_ics
        .into_iter()
        .map(|(target, rhs)| {
            let Some(axes) = array_axes.get(&target) else {
                return (target, rhs);
            };
            if is_cell_assigning_faq(&rhs) {
                return (target, rhs);
            }
            let mut leaves: Vec<&Vec<String>> = Vec::new();
            let mut unknown_leaf = false;
            fn walk<'a>(
                e: &Expr,
                array_axes: &'a HashMap<String, Vec<String>>,
                leaves: &mut Vec<&'a Vec<String>>,
                unknown: &mut bool,
            ) {
                match e {
                    Expr::Variable(n) => {
                        if let Some(a) = array_axes.get(n) {
                            leaves.push(a);
                        }
                    }
                    Expr::Operator(n)
                        if n.op == "faq" || n.op == "index" || n.op == "makearray" =>
                    {
                        *unknown = true;
                    }
                    Expr::Operator(n) => {
                        n.for_each_child(&mut |c| walk(c, array_axes, leaves, unknown))
                    }
                    _ => {}
                }
            }
            walk(&rhs, array_axes, &mut leaves, &mut unknown_leaf);
            let misaligned = leaves.iter().any(|a| *a != axes);
            let fits = leaves.iter().all(|a| a.iter().all(|s| axes.contains(s)));
            if unknown_leaf || !misaligned || !fits {
                return (target, rhs);
            }
            match lift_by_name(&target, &rhs, axes, array_axes, ops) {
                Ok(lifted) => (target, lifted),
                Err(_) => (target, rhs),
            }
        })
        .collect()
}

/// The whole-array right-hand side `rhs` of the initial value of `target`,
/// over `axes`, as the `faq` it denotes (esm-spec §4.3.4): one output index
/// per axis, ranging over that axis's index set, and `rhs` read at the cell,
/// each array operand gathered by index-set name.
fn lift_by_name(
    target: &str,
    rhs: &Expr,
    axes: &[String],
    array_axes: &HashMap<String, Vec<String>>,
    ops: &Instances,
) -> Result<Expr, CompileError> {
    let plan = build_gather_plan(rhs, array_axes, target, Some(axes), false)?;
    let loops = fresh_loops(rhs, ops, "_init", "", axes.len());
    let body = index_array_leaves_by_loops(
        rhs,
        array_axes,
        Some(&plan),
        &loops,
        &mut ArrayProducerRefs::new(ops),
    );
    let ranges = loops
        .iter()
        .zip(axes)
        .map(|(l, axis)| {
            (
                l.clone(),
                crate::types::RangeSpec::IndexSetRef {
                    from: axis.clone(),
                    of: None,
                },
            )
        })
        .collect();
    Ok(Expr::operator(ExpressionNode {
        op: "faq".to_string(),
        args: Vec::new(),
        output_idx: Some(loops),
        ranges: Some(ranges),
        expr: Some(Box::new(body)),
        ..Default::default()
    }))
}

/// (7) Build the RHS rules. Each equation with a derivative LHS produces
/// either a scalar slot write, an indexed scalar slot write, or an array
/// loop — one lowering function per form below. Then (7b) held-at-ic states
/// (no `D`, no algebraic definition) carry every cell at its ic with zero
/// derivative — their slots are marked covered without emitting a rule (the
/// RHS zero-initializes `dy` each call and never writes them) — and (8) every
/// state slot must end up with a defining equation.
fn build_rhs_rules(
    model: &Model,
    slots: &SlotTables,
    held_at_ic: &HashSet<String>,
    ops: &Instances,
    array_axes: &HashMap<String, Vec<String>>,
) -> Result<(Vec<RhsRule>, Vec<String>), CompileError> {
    let var_shapes = &slots.var_shapes;
    let mut rhs_rules: Vec<RhsRule> = Vec::new();
    let mut same_row_key_columns = indexmap::IndexSet::new();
    let mut covered_slots = SlotCoverage::new(slots.n_states);

    for eq in &model.equations {
        if let Some(d) = extract_derivative_faq(&eq.lhs, &eq.rhs) {
            for gate in d.joins.iter().filter_map(|c| c.on_gate.as_ref()) {
                if gate.sym_l == gate.sym_r {
                    same_row_key_columns.extend(gate.data_column_names().cloned());
                }
            }
            lower_faq_derivative(d, var_shapes, &mut covered_slots, &mut rhs_rules)?;
            continue;
        }
        // Scalar D(var, t) = rhs.
        if let Some((var, idx_opt)) = extract_derivative_scalar(&eq.lhs) {
            match idx_opt {
                Some(indices) => lower_indexed_derivative(
                    var,
                    &indices,
                    &eq.rhs,
                    var_shapes,
                    &mut covered_slots,
                    &mut rhs_rules,
                )?,
                None => lower_bare_derivative(
                    var,
                    &eq.rhs,
                    model,
                    array_axes,
                    var_shapes,
                    &mut covered_slots,
                    &mut rhs_rules,
                    ops,
                )?,
            }
            continue;
        }
        // A derivative in neither form has no rule, and its state would hold
        // its initial value without a word.
        if matches!(
            crate::classification::lhs_form_ref(&eq.lhs),
            crate::classification::LhsFormRef::Derivative(_)
        ) {
            return Err(
                crate::compile_error::unbound_subscript_refusal(eq, model, None).unwrap_or_else(
                    || CompileError::UnsupportedConstruct {
                        construct: "derivative equation",
                        evaluator: crate::compile_error::ARRAY_EVALUATOR,
                        detail: format!("`{eq}`"),
                    },
                ),
            );
        }
        // Otherwise: an algebraic equation, consumed above.
    }

    cover_held_at_ic_slots(held_at_ic, var_shapes, &mut covered_slots);
    check_state_slots_covered(slots, &covered_slots)?;

    Ok((rhs_rules, same_row_key_columns.into_iter().collect()))
}

/// Lower an array-op derivative over `(idx_names, ranges)` to one
/// [`RhsRule::ArrayLoop`], marking the covered slots.
fn lower_faq_derivative(
    d: DerivArrayop<'_>,
    var_shapes: &IndexMap<String, VarShape>,
    covered_slots: &mut SlotCoverage,
    rhs_rules: &mut Vec<RhsRule>,
) -> Result<(), CompileError> {
    let DerivArrayop {
        var,
        idx_names,
        ranges,
        lhs_idx_exprs,
        body,
        contract_names,
        contract_dims,
        reduce,
        filter,
        joins,
    } = d;
    if !var_shapes.contains_key(&var) {
        return Err(CompileError::build_err(format!(
            "Array-op derivative targets unknown state variable '{var}'"
        )));
    }
    // Mark the covered slots.
    mark_faq_lhs_coverage(
        &var_shapes[&var],
        &idx_names,
        &ranges,
        &lhs_idx_exprs,
        covered_slots,
    )?;
    rhs_rules.push(RhsRule::ArrayLoop {
        var_name: var,
        output_idx_names: idx_names,
        output_ranges: ranges,
        lhs_idx_exprs,
        body: Box::new(body),
        contract_names,
        contract_dims,
        reduce,
        filter,
        overlap: joins
            .iter()
            .filter(|clause| clause.overlap.is_some())
            .cloned()
            .collect(),
    });
    Ok(())
}

/// Lower an indexed scalar derivative `D(var[i,…], t) = rhs` to one
/// [`RhsRule::IndexedScalar`] at the resolved slot.
fn lower_indexed_derivative(
    var: String,
    indices: &[i64],
    rhs: &Expr,
    var_shapes: &IndexMap<String, VarShape>,
    covered_slots: &mut SlotCoverage,
    rhs_rules: &mut Vec<RhsRule>,
) -> Result<(), CompileError> {
    // Indexed: find slot.
    let shape = var_shapes.get(&var).ok_or_else(|| {
        CompileError::build_err(format!(
            "Scalar derivative targets unknown state variable '{var}'"
        ))
    })?;
    let flat = multi_to_flat_col_major(indices, &shape.shape, &shape.origin);
    let slot = shape.flat_offset + flat;
    covered_slots.insert(slot);
    rhs_rules.push(RhsRule::IndexedScalar {
        slot,
        body: Box::new(rhs.clone()),
    });
    Ok(())
}

/// Lower a bare-variable derivative `D(var, t) = rhs`: a plain scalar slot
/// write when the state is 0-D, otherwise one of the two whole-array lifts
/// ([`lower_wholearray_producer_lift`] / [`lower_wholearray_percell`]).
#[allow(clippy::too_many_arguments)]
fn lower_bare_derivative(
    var: String,
    rhs: &Expr,
    model: &Model,
    array_axes: &HashMap<String, Vec<String>>,
    var_shapes: &IndexMap<String, VarShape>,
    covered_slots: &mut SlotCoverage,
    rhs_rules: &mut Vec<RhsRule>,
    ops: &Instances,
) -> Result<(), CompileError> {
    let shape = var_shapes
        .get(&var)
        .ok_or_else(|| {
            CompileError::build_err(format!(
                "Scalar derivative targets unknown state variable '{var}'"
            ))
        })?
        .clone();
    // The result's declared index-set axis names, when they line up
    // with the shape actually compiled for it. This is what makes
    // the bare RHS's operands alignable BY NAME below; a state
    // whose shape was inferred from index usage rather than
    // declared (or declared at a different rank) has no usable
    // names and keeps the positional lowering.
    let target_axes: Option<&[String]> = model
        .variables
        .get(&var)
        .and_then(|v| v.shape.as_deref())
        .filter(|d| d.len() == shape.shape.len());
    let mut producers = ArrayProducerRefs::new(ops);
    if shape.shape.is_empty() {
        // Plain scalar D(var, t) = rhs.
        let slot = shape.flat_offset;
        covered_slots.insert(slot);
        rhs_rules.push(RhsRule::Scalar {
            slot,
            body: Box::new(rhs.clone()),
        });
    } else if producers.rhs_has_array_producer(rhs) {
        lower_wholearray_producer_lift(
            var,
            rhs,
            &shape,
            target_axes,
            array_axes,
            covered_slots,
            rhs_rules,
            &mut producers,
        )?;
    } else {
        lower_wholearray_percell(
            var,
            rhs,
            &shape,
            target_axes,
            array_axes,
            var_shapes,
            covered_slots,
            rhs_rules,
            ops,
        )?;
    }
    Ok(())
}

/// Whole-array `D(var) = <rhs containing a lowered stencil>`
/// (an array-PRODUCING `makearray`/`faq` in elementwise
/// position, the form a §9.6.3 discretization rewrite emits):
/// lift to the per-cell `faq` (ArrayLoop) form the derivative partition
/// consumes. An aligned top-level `faq` supplies the output loop. Other
/// expressions loop over the declared shape and gather each array leaf and
/// producer per cell via `index(node, loops…)`. This is the loop-form
/// analog of the Julia `_lift_wholearray_deriv_equations`
/// (shape_promotion.jl) and keeps the rule eligible for the
/// vectorized whole-array fast path (ess-bdm).
#[allow(clippy::too_many_arguments)]
fn lower_wholearray_producer_lift(
    var: String,
    rhs: &Expr,
    shape: &VarShape,
    target_axes: Option<&[String]>,
    array_axes: &HashMap<String, Vec<String>>,
    covered_slots: &mut SlotCoverage,
    rhs_rules: &mut Vec<RhsRule>,
    producers: &mut ArrayProducerRefs<'_>,
) -> Result<(), CompileError> {
    // A top-level FAQ already supplies the derivative's output loop when its
    // positional array matches the destination. Keep its contraction in that
    // loop so each output cell is evaluated once.
    if let Expr::Operator(node) = rhs
        && is_faq_op(&node.op)
        && let Some(spec) = super::eval::faq_spec(node)
        && spec.ranges.len() == shape.shape.len()
        && spec
            .idx_names
            .iter()
            .enumerate()
            .all(|(axis, name)| !spec.idx_names[..axis].contains(name))
        && spec.ranges.iter().zip(&shape.origin).zip(&shape.shape).all(
            |((&(lo, hi), &origin), &extent)| {
                lo == 1 && origin == 1 && usize::try_from(hi) == Ok(extent)
            },
        )
    {
        let total = shape.shape.iter().copied().product::<usize>().max(1);
        covered_slots.insert_range(shape.flat_offset, total);
        rhs_rules.push(RhsRule::ArrayLoop {
            var_name: var,
            output_idx_names: spec.idx_names.to_vec(),
            output_ranges: spec.ranges.into_vec(),
            lhs_idx_exprs: spec.idx_names.iter().cloned().map(Expr::Variable).collect(),
            body: Box::new(spec.body.clone()),
            contract_names: spec.contract_names,
            contract_dims: spec.contract_dims,
            reduce: spec.reduce,
            filter: spec.filter.cloned().map(Box::new),
            overlap: spec.join.unwrap_or_default().to_vec(),
        });
        return Ok(());
    }
    let ndim = shape.shape.len();
    let loops = fresh_loops(rhs, producers.ops, "_lp", &format!("_{var}"), ndim);
    let output_ranges: Vec<(i64, i64)> = shape
        .shape
        .iter()
        .zip(shape.origin.iter())
        .map(|(sz, o)| (*o, *o + *sz as i64 - 1))
        .collect();
    let lhs_idx_exprs: Vec<Expr> = loops.iter().map(|l| Expr::Variable(l.clone())).collect();
    let plan = build_gather_plan(rhs, array_axes, &var, target_axes, false)?;
    let body = index_array_leaves_by_loops(rhs, array_axes, Some(&plan), &loops, producers);
    let total = shape.shape.iter().copied().product::<usize>();
    covered_slots.insert_range(shape.flat_offset, total);
    rhs_rules.push(RhsRule::ArrayLoop {
        var_name: var.clone(),
        output_idx_names: loops,
        output_ranges,
        lhs_idx_exprs,
        body: Box::new(body),
        contract_names: Vec::new(),
        contract_dims: Vec::new(),
        // No contracted index, so ⊕ never folds anything; carry the schema's
        // stated default. (This used to be spelled `effective_reduce_kind(None,
        // None)`, which only obscured that there is no node to read it off.)
        reduce: ReduceKind::Sum,
        filter: None,
        overlap: Vec::new(),
    });
    Ok(())
}

/// Whole-array `D(var) = <array-valued rhs>` over a declared
/// array shape, with elementwise semantics: each array-shaped
/// RHS leaf is indexed by the output cell. This is the
/// array-runtime analog of the Julia
/// `_lift_wholearray_deriv_equations` lift.
///
/// The rule is ONE [`RhsRule::ArrayLoop`] over the whole shape, its body
/// gathering every leaf by the loop symbols ([`CellCoords::Loops`]) — the
/// same rewrite the per-cell form applies with integer coordinates, so each
/// cell evaluates the identical scalar expression. Only a body
/// [`wholearray_body_loops_as_percell`] rejects keeps the per-cell form, one
/// [`RhsRule::IndexedScalar`] per cell.
#[allow(clippy::too_many_arguments)]
fn lower_wholearray_percell(
    var: String,
    rhs: &Expr,
    shape: &VarShape,
    target_axes: Option<&[String]>,
    array_axes: &HashMap<String, Vec<String>>,
    var_shapes: &IndexMap<String, VarShape>,
    covered_slots: &mut SlotCoverage,
    rhs_rules: &mut Vec<RhsRule>,
    ops: &Instances,
) -> Result<(), CompileError> {
    let plan = build_gather_plan(rhs, array_axes, &var, target_axes, true)?;
    let total = shape.shape.iter().copied().product::<usize>();
    if wholearray_body_loops_as_percell(rhs, array_axes, var_shapes) {
        let ndim = shape.shape.len();
        let loops = fresh_loops(rhs, ops, "_lp", &format!("_{var}"), ndim);
        let output_ranges: Vec<(i64, i64)> = shape
            .shape
            .iter()
            .zip(shape.origin.iter())
            .map(|(sz, o)| (*o, *o + *sz as i64 - 1))
            .collect();
        let lhs_idx_exprs: Vec<Expr> = loops.iter().map(|l| Expr::Variable(l.clone())).collect();
        let body = index_array_leaves(rhs, array_axes, Some(&plan), CellCoords::Loops(&loops));
        covered_slots.insert_range(shape.flat_offset, total);
        rhs_rules.push(RhsRule::ArrayLoop {
            var_name: var,
            output_idx_names: loops,
            output_ranges,
            lhs_idx_exprs,
            body: Box::new(body),
            contract_names: Vec::new(),
            contract_dims: Vec::new(),
            reduce: ReduceKind::Sum,
            filter: None,
            overlap: Vec::new(),
        });
        return Ok(());
    }
    for flat in 0..total {
        let multi0 = flat_to_multi_col_major(flat, &shape.shape);
        let cell: Vec<i64> = multi0
            .iter()
            .zip(shape.origin.iter())
            .map(|(m, o)| *m as i64 + *o)
            .collect();
        let body = index_array_leaves(rhs, array_axes, Some(&plan), CellCoords::Ints(&cell));
        let slot = shape.flat_offset + flat;
        covered_slots.insert(slot);
        rhs_rules.push(RhsRule::IndexedScalar {
            slot,
            body: Box::new(body),
        });
    }
    Ok(())
}

/// (7b) Held-at-ic states (no `D`, no algebraic definition) carry every
///      cell at its ic with zero derivative: mark their slots covered
///      without emitting a rule. The RHS zero-initializes `dy` each call
///      and never writes these slots, so they stay constant (a state that
///      feeds an observed — e.g. `phi` into `heat_release` — must not
///      drift).
fn cover_held_at_ic_slots(
    held_at_ic: &HashSet<String>,
    var_shapes: &IndexMap<String, VarShape>,
    covered_slots: &mut SlotCoverage,
) {
    for name in held_at_ic {
        if let Some(vs) = var_shapes.get(name) {
            let total = vs.shape.iter().copied().product::<usize>();
            covered_slots.insert_range(vs.flat_offset, total);
        }
    }
}

/// (8) Every state slot must have a defining equation.
fn check_state_slots_covered(
    slots: &SlotTables,
    covered_slots: &SlotCoverage,
) -> Result<(), CompileError> {
    match covered_slots.first_uncovered() {
        Some(slot) => {
            let name = slot_name(&slots.var_shapes, slot).unwrap_or_default();
            Err(CompileError::build_err(format!(
                "State slot '{name}' has no defining derivative equation."
            )))
        }
        None => Ok(()),
    }
}

/// Evaluate a state-free build-time expression (grid geometry, strip and
/// expose's starting values, a value-invention factor) over whole arrays
/// where it can be: the reference evaluator, and a standalone tape for a
/// `faq` it would walk per cell
/// ([`super::eval::StandaloneScope::eval_routed`], non-strict). A field `ic`,
/// an initialization equation and an inline test's analytic `reference` take
/// [`super::eval::eval_buildtime_field_routed`] with their own route.
/// Array-producing `faq`/`makearray` nodes
/// yield arrays; elementwise ops broadcast over them. Any `{ "from": <set> }`
/// range references are resolved against `index_sets` first, so a raw
/// (pre-compile) expression evaluates exactly as an equation expression does
/// after [`crate::faq::resolve_aggregate_ranges`].
///
/// STATE references are not in scope — the context carries no states. Model
/// PARAMETERS (load-time constants) ARE in scope when supplied via `params`
/// (name → value): a parameter-dependent coordinate expression / reference then
/// resolves (esm-spec §6.6.5). Mirrors the Python `_eval_buildtime_field` /
/// Julia `_eval_cellwise` machinery.
pub(crate) fn eval_buildtime_field(
    expr: &Expr,
    index_sets: &HashMap<String, IndexSet>,
    params: &HashMap<String, f64>,
) -> Result<Value, CompileError> {
    eval_buildtime_field_in_scope(
        expr,
        index_sets,
        params,
        &HashMap::new(),
        crate::operator_refs::Instances::empty(),
    )
}

/// [`eval_buildtime_field`] with a build-time ARRAY scope bound by name — a
/// provider-served forcing field, a shaped parameter's inline column, and the
/// STATE-FREE array observeds an `ic` RHS may read (esm-spec §6.6.5). The arrays
/// bind exactly where state arrays would, so a bare read yields the whole field
/// and `index(name, k)` gathers a cell.
pub(crate) fn eval_buildtime_field_in_scope(
    expr: &Expr,
    index_sets: &HashMap<String, IndexSet>,
    params: &HashMap<String, f64>,
    scope: &HashMap<String, ArrayD<f64>>,
    ops: &crate::operator_refs::Instances,
) -> Result<Value, CompileError> {
    super::eval::eval_buildtime_field_routed(
        None,
        expr,
        index_sets,
        params,
        scope,
        super::eval::BuildEval::Fast {
            strict: false,
            passes: crate::passes::PassSwitches::DEFAULT,
        },
        ops,
    )
    .map(super::eval::Routed::into_value)
}

/// One `ic` target's evaluation across its cells
/// ([`resolve_field_ic_cell`]).
pub(super) struct IcTargetMemo {
    /// How a case-(3) expression is evaluated.
    pub(super) mode: super::eval::BuildEval,
    /// The case-(2) constant or the case-(3) whole-field evaluation (both
    /// cell-independent), so the expression is evaluated once per target
    /// rather than once per cell. `None` until the first cell fills it.
    pub(super) field: Option<Value>,
    /// The evaluator that served the case-(3) evaluation, or the tape's
    /// refusal under a strict `mode` (the cell's value is then meaningless).
    pub(super) route: Option<Result<super::eval::BuildRoute, String>>,
}

/// Resolve one grid cell's initial value for a scoped-reference / array `ic`
/// equation (esm-spec §11.4.1). `cell` is the 0-based multi-index of the element
/// within the target's grid shape. Supported RHS forms, in order:
///
/// 1. A LOADED FIELD — a bare reference to a provider-served forcing entry that
///    supplies the initial field over the lifted grid. The cell is read directly
///    when the field's rank matches the target grid; a single-element field is
///    broadcast.
/// 2. A BROADCAST CONSTANT — an RHS that const-folds to a finite scalar.
/// 3. A COORDINATE EXPRESSION — an elementwise expression over array-producing
///    `faq`/`makearray` nodes (e.g. `cos(pi * x_coord)` where `x_coord`
///    is a grid-geometry aggregate expanded from a §9.7 template import),
///    evaluated through the official array evaluator
///    ([`super::eval::eval_buildtime_field_routed`]) in a state-free context, with the
///    build-time array scope (`forcing`) bound by name, and indexed at this
///    cell. A per-cell `faq` over the target's index sets, the form flatten
///    writes for an elementwise template application (esm-spec §9.6.11), is
///    one.
///
/// Anything else is a hard error, so a scoped-reference ic that cannot be resolved
/// is never silently dropped. Mirrors tree_walk.jl `_resolve_field_ic` and the
/// Python `_resolve_field_ic`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_field_ic_cell(
    target: &str,
    rhs: &Expr,
    cell: &[usize],
    forcing: &HashMap<String, ArrayD<f64>>,
    index_sets: &HashMap<String, IndexSet>,
    params: &HashMap<String, f64>,
    memo: &mut IcTargetMemo,
    ops: &crate::operator_refs::Instances,
) -> Result<f64, SimulateError> {
    let IcTargetMemo {
        mode,
        field: cached_field,
        route,
    } = memo;
    let mode = *mode;
    // (1) Loaded field served through the provider forcing buffer.
    if let Expr::Variable(name) = rhs
        && let Some(arr) = forcing.get(name)
    {
        if arr.ndim() == cell.len() {
            return Ok(arr[IxDyn(cell)]);
        } else if arr.len() == 1 {
            return Ok(arr.iter().copied().next().unwrap());
        }
        return Err(SimulateError::InvalidFieldInitialCondition {
            name: target.to_string(),
            details: format!(
                "loaded field '{name}' has ndim={} which does not match the {}-D lifted target grid",
                arr.ndim(),
                cell.len()
            ),
        });
    }
    // (2) Broadcast constant. Finite-only, and `Ok`-only: an op with no scalar
    // value (a `faq` grid-geometry node) must fall through to the
    // coordinate-expression path below — never silently seed the state vector.
    // `evaluate` refuses one by name, which the `if let Ok(..)` catches; the
    // `is_finite()` guard rejects a genuine `1.0/0.0`.
    //
    // Evaluated ONCE per target and memoized with the case-(3) field: the
    // value does not depend on the cell, so walking the expression again for
    // each cell would be a per-cell tree walk producing one number.
    if let Some(Value::Scalar(c)) = cached_field.as_ref()
        && c.is_finite()
    {
        return Ok(*c);
    }
    if cached_field.is_none()
        && let Ok(c) = crate::expression::evaluate(rhs, params)
        && c.is_finite()
    {
        *cached_field = Some(Value::Scalar(c));
        return Ok(c);
    }
    // (3) Coordinate expression over grid-geometry aggregates (model
    // parameters — e.g. a free-name geometry `x0`/`dx` — bind via `params`).
    // The whole-field evaluation is memoized in `cached_field` (see caller): it
    // is cell-independent, so it runs once per target instead of once per cell.
    if let Expr::Operator(_) = rhs {
        if cached_field.is_none() {
            // On a `CompileError` the memo stays empty and we fall through to
            // the case-(4) hard error below (byte-identical to the old
            // `match … { _ => {} }` arm, which likewise dropped the error).
            match super::eval::eval_buildtime_field_routed(
                None, rhs, index_sets, params, forcing, mode, ops,
            ) {
                Ok(super::eval::Routed::Value(v, r)) => {
                    *cached_field = Some(v);
                    *route = Some(Ok(r));
                }
                Ok(super::eval::Routed::Refused(why)) => {
                    *route = Some(Err(why));
                    return Ok(f64::NAN);
                }
                Err(_) => {}
            }
        }
        match cached_field.as_ref() {
            Some(Value::Scalar(s)) if s.is_finite() => return Ok(*s),
            Some(Value::Array(arr)) => {
                if arr.ndim() != cell.len() {
                    return Err(SimulateError::InvalidFieldInitialCondition {
                        name: target.to_string(),
                        details: format!(
                            "coordinate expression evaluates to ndim={}, which does not match the {}-D lifted target grid",
                            arr.ndim(),
                            cell.len()
                        ),
                    });
                }
                let v = arr[IxDyn(cell)];
                if v.is_finite() {
                    return Ok(v);
                }
            }
            _ => {}
        }
    }
    // (4) Unsupported RHS — a clear error, never a silent drop.
    let hint = match rhs {
        Expr::Variable(name) => format!(" (no provider field named '{name}')"),
        _ => String::new(),
    };
    Err(SimulateError::InvalidFieldInitialCondition {
        name: target.to_string(),
        details: format!(
            "RHS is neither a provider-served loaded field, a constant, nor a per-cell coordinate expression{hint}"
        ),
    })
}

// ============================================================================
// Shape inference + LHS parsing helpers.
// ============================================================================

/// The variable a top-level equation defines, if any: `v = …`, `index(v, …) = …`,
/// `D(v) = …` / `D(index(v, …)) = …`, `ic(v) = …`, or a `faq`
/// whose body is `D(index(v, …))` / `index(v, …)`. Used to prune value-invention
/// equations and to classify algebraic definitions.
pub(super) fn equation_defined_var(lhs: &Expr) -> Option<String> {
    match lhs {
        Expr::Variable(v) => Some(v.clone()),
        Expr::Operator(node) => match node.op.as_str() {
            "index" => match node.args.first() {
                Some(Expr::Variable(v)) => Some(v.clone()),
                _ => None,
            },
            "D" | "ic" => match node.args.first() {
                Some(Expr::Variable(v)) => Some(v.clone()),
                Some(inner) => equation_defined_var(inner),
                None => None,
            },
            op if is_faq_op(op) => node.expr.as_ref().and_then(|b| equation_defined_var(b)),
            _ => None,
        },
        _ => None,
    }
}

/// The state variable an *algebraic* (non-`D`, non-`ic`) equation defines, if any.
/// A state so-defined is eliminated to an observed rather than integrated.
pub(super) fn algebraic_defined_var(lhs: &Expr) -> Option<String> {
    match lhs {
        Expr::Variable(v) => Some(v.clone()),
        Expr::Operator(node) => match node.op.as_str() {
            "index" => match node.args.first() {
                Some(Expr::Variable(v)) => Some(v.clone()),
                _ => None,
            },
            op if is_faq_op(op) => {
                // `faq(expr = index(v, …))` — but NOT `expr = D(index(v, …))`,
                // which is a derivative, not an algebraic definition.
                let body = node.expr.as_ref()?;
                if let Expr::Operator(b) = body.as_ref() {
                    if b.op == "D" {
                        return None;
                    }
                }
                equation_defined_var(body)
            }
            _ => None,
        },
        _ => None,
    }
}

/// Every state variable defined by an algebraic equation (see
/// [`algebraic_defined_var`]).
pub(super) fn collect_algebraic_defined(equations: &[crate::types::Equation]) -> HashSet<String> {
    let mut out = HashSet::new();
    for eq in equations {
        if let Some(v) = algebraic_defined_var(&eq.lhs) {
            out.insert(v);
        }
    }
    out
}

/// Strip every `join.on` key-pair that references a dropped value-invention
/// variable, dropping a clause whose pairs all vanish and clearing an empty
/// `join`. A gate keyed on such a column cannot be evaluated by the dense array
/// runtime (the column is not materialized); eliding it degrades the aggregate
/// to the dense contraction over all index combinations.
pub(super) fn strip_vi_joins(expr: &mut Expr, vi_cols: &HashSet<String>) {
    // Sharing-aware gate: after load-time interning (`crate::intern`)
    // operator payloads are shared `Arc`s, and a mutable descent
    // copy-on-write splits every node it touches. Only branches actually
    // carrying a `join` clause are descended; a join-free subtree (every
    // subtree of a §9.7-expanded discretization) is left fully shared.
    fn contains_join(e: &Expr) -> bool {
        match e {
            Expr::Operator(node) => node.join.is_some() || node.any_child(&mut contains_join),
            _ => false,
        }
    }
    if !contains_join(expr) {
        return;
    }
    let Some(node) = expr.node_mut() else {
        return;
    };
    if let Some(joins) = &mut node.join {
        for clause in joins.iter_mut() {
            clause
                .on
                .retain(|pair| !pair.iter().any(|c| vi_cols.contains(c)));
        }
        // An OVERLAP clause carries no `on` pairs at all and is kept: it names
        // const-array envelope FACTORS, not value-invention id columns, and it
        // DRIVES the dense enumeration (CONFORMANCE_SPEC §5.5.6). Only a
        // bin-equality clause whose every pair referenced a dropped column is
        // now empty and inert.
        joins.retain(|clause| !clause.on.is_empty() || clause.overlap.is_some());
        if joins.is_empty() {
            node.join = None;
        }
        // A `faq`'s `args` is the declarative operand list (esm-spec §4.3.1);
        // the key columns the gate read leave it with the gate.
        if is_faq_op(&node.op) {
            node.args
                .retain(|a| !matches!(a, Expr::Variable(v) if vi_cols.contains(v)));
        }
    }
    node.for_each_child_mut(&mut |child| strip_vi_joins(child, vi_cols));
}

/// Drop value-invention (relational) variables and their defining equations, and
/// strip broad-phase `join.on` gates that reference them, BEFORE join / range
/// resolution and shape inference.
///
/// The dense Rust array runtime evaluates FAQ aggregates, but does NOT
/// materialize a membership set over a `kind: "derived"` (FAQ-produced) index
/// set. [`materialize_derived_extents`] has already counted each such set's
/// members, so a range over it is sized; its per-element values are not
/// available beyond the fed-back `member_factor`. A variable that is one of
/// these, and the `join.on` gate keyed on it, are relational scaffolding.
/// Genuine (loop-symbol) joins and non-VI models stay byte-identical: the pass
/// is a no-op unless a `distinct` producer or a derived-set-shaped variable is
/// present.
pub(super) fn strip_value_invention(
    model: &mut Model,
    index_sets: &HashMap<String, IndexSet>,
    operators: &crate::operator_refs::OperatorRegistry,
) -> Result<(), CompileError> {
    let mut vi_vars: HashSet<String> = HashSet::new();
    // (a) A variable shaped over a `kind: "derived"` index set — a relational
    //     membership / candidate set the dense runtime does not enumerate. Build-time DATA over such a
    //     set (a parameter, or an unknown defined by a `const` node, e.g. a
    //     per-edge length over invented edges) is an ordinary array sized by the
    //     set's extent, and is kept.
    let const_defined: HashSet<String> = model
        .equations
        .iter()
        .filter(|eq| operators.const_operand(&eq.rhs).is_some())
        .filter_map(|eq| equation_defined_var(&eq.lhs))
        .collect();
    for (name, var) in &model.variables {
        if var.var_type == VariableType::Parameter || const_defined.contains(name) {
            continue;
        }
        if let Some(shape) = &var.shape {
            if shape
                .iter()
                .any(|s| index_sets.get(s).is_some_and(|is| is.kind == "derived"))
            {
                vi_vars.insert(name.clone());
            }
        }
    }
    // (b) A variable defined by a `distinct` producer (whatever its key): a
    //     build-time relational output, dropped as the other bindings drop it.
    for eq in &model.equations {
        if matches!(&eq.rhs, Expr::Operator(n) if n.distinct == Some(true)) {
            if let Some(v) = equation_defined_var(&eq.lhs) {
                vi_vars.insert(v);
            }
        }
    }
    if vi_vars.is_empty() {
        return Ok(());
    }
    // Kept for the diagnostic at the end: which op defined each stripped
    // variable.
    let stripped_bodies: HashMap<String, Expr> = model
        .equations
        .iter()
        .filter_map(|eq| {
            let v = equation_defined_var(&eq.lhs)?;
            vi_vars.contains(&v).then(|| (v, eq.rhs.clone()))
        })
        .collect();
    model.variables.retain(|k, _| !vi_vars.contains(k));
    model.equations.retain(|eq| {
        equation_defined_var(&eq.lhs)
            .map(|v| !vi_vars.contains(&v))
            .unwrap_or(true)
    });
    // `join.on` columns are NOT namespaced by flatten (they are bare strings, not
    // expressions), while the dropped variable keys ARE model-prefixed. Match a
    // join column against both the qualified VI name and its unqualified suffix so
    // a coupled `join.on [[rg_src_bin, rg_tgt_bin]]` gate is stripped even though
    // its columns stayed unqualified.
    let mut vi_cols: HashSet<String> = vi_vars.clone();
    for v in &vi_vars {
        if let Some(pos) = v.rfind('.') {
            vi_cols.insert(v[pos + 1..].to_string());
        }
    }
    for eq in &mut model.equations {
        strip_vi_joins(&mut eq.lhs, &vi_cols);
        strip_vi_joins(&mut eq.rhs, &vi_cols);
    }
    for var in model.variables.values_mut() {
        var.for_each_expression_mut(&mut |expr| strip_vi_joins(expr, &vi_cols));
    }
    // A stripped producer that something SURVIVING still reads was never a
    // legitimate strip: its only definition was an evaluable-core op with no
    // evaluation rule, and an earlier stage was supposed to have eliminated
    // it. Report THAT — `unevaluable_operator`, naming the op — rather than
    // letting the free-variable gate below report the dangling name, which
    // sends an author looking for a typo in a variable they declared.
    //
    // Both outcomes are refusals, so nothing that built before stops building;
    // only the wording changes, and only for a document that was already dead.
    for eq in &model.equations {
        let mut hit: Option<String> = None;
        let mut find = |expr: &Expr| {
            if hit.is_none() {
                hit = first_variable_reference_in(expr, &vi_vars);
            }
        };
        find(&eq.lhs);
        find(&eq.rhs);
        if let Some(name) = hit {
            let op = stripped_producer_op(&name, &stripped_bodies)
                .unwrap_or_else(|| "distinct".to_string());
            return Err(CompileError::UnevaluableOperatorError { op });
        }
    }
    Ok(())
}

/// The first name in `expr` that `stripped` contains, if any.
fn first_variable_reference_in(expr: &Expr, stripped: &HashSet<String>) -> Option<String> {
    match expr {
        Expr::Variable(v) if stripped.contains(v) => Some(v.clone()),
        Expr::Operator(node) => {
            let mut out = None;
            node.any_child(&mut |child| {
                out = first_variable_reference_in(child, stripped);
                out.is_some()
            });
            out
        }
        _ => None,
    }
}

/// The evaluable-core op at the head of the body that defined the stripped
/// variable `name`, for the diagnostic above.
fn stripped_producer_op(name: &str, bodies: &HashMap<String, Expr>) -> Option<String> {
    fn head(expr: &Expr) -> Option<String> {
        match expr {
            Expr::Operator(node) if !crate::simulate_array::is_evaluable_op(&node.op) => {
                Some(node.op.clone())
            }
            Expr::Operator(node) => {
                let mut out = None;
                node.any_child(&mut |child| {
                    out = head(child);
                    out.is_some()
                });
                out
            }
            _ => None,
        }
    }
    head(bodies.get(name)?)
}

/// The declared `default` of every parameter the forcing buffer serves that
/// declares one, as the dense field it denotes over the parameter's resolved
/// shape: a scalar broadcast over the whole grid (esm-spec §6.3), or its inline
/// array data. `None` for a parameter whose shape does not resolve yet (an
/// unmaterialized derived set), which has no field to fill.
///
/// This is the parameter's value when the caller supplies no data for it:
/// construction writes it into the buffer ([`crate::problem::esm_problem`]).
///
/// # Errors
///
/// [`CompileError::InterpreterBuildError`] when inline array data does not
/// match the declared shape (esm-spec §6.6.2).
#[allow(clippy::type_complexity)]
fn forcing_default_values(
    observed_vars: &[(&String, &ModelVariable)],
    forcing_decls: &IndexMap<String, Option<Vec<usize>>>,
) -> Result<HashMap<String, Option<(Vec<usize>, Vec<f64>)>>, CompileError> {
    let mut out = HashMap::new();
    for (name, var) in observed_vars {
        let (Some(default), Some(decl)) = (var.default.as_ref(), forcing_decls.get(name.as_str()))
        else {
            continue;
        };
        let Some(want) = decl else {
            out.insert((*name).clone(), None);
            continue;
        };
        let values = if let Some(scalar) = default.as_scalar() {
            vec![scalar; want.iter().product::<usize>()]
        } else {
            let (shape, values) = default
                .to_dense()
                .map_err(|e| inline_shape_mismatch(format!("parameter '{name}'"), e))?;
            if &shape != want {
                return Err(shape_disagreement(
                    &format!("parameter '{name}'"),
                    &shape,
                    want,
                ));
            }
            values
        };
        out.insert((*name).clone(), Some((want.clone(), values)));
    }
    Ok(out)
}

/// The `data_sources` key of the first data feed in `spec` — a rule of
/// `kind: "data"` carrying a `from` binding (esm-spec §5.4). Lives here rather
/// than in `data_fed` because that module is not built for wasm32, while the
/// classifier is.
/// A parameter declared with NO `shape` (`shape: []` declares a scalar) that a
/// data source feeds: its shape is its data's (esm-spec §4.3.4).
pub(crate) fn is_data_fed_unshaped(var: &crate::types::ModelVariable) -> bool {
    var.var_type == VariableType::Parameter
        && var.shape.is_none()
        && var.update.as_ref().and_then(data_feed_source).is_some()
}

pub(crate) fn data_feed_source(spec: &crate::types::ParameterUpdateSpec) -> Option<&str> {
    spec.rules().iter().find_map(|r| {
        r.data_source()
            .filter(|_| r.value().is_some_and(|v| v.from.is_some()))
    })
}

/// Is this parameter refreshed from OUTSIDE the model — every update rule
/// reading either a data source (`from`) or a registered handler?
///
/// Both are the FORCING seam: the value arrives from the runtime between
/// segments rather than being computed by the model, which is what lets this
/// backend serve it out of the forcing buffer with no event machinery of its
/// own (CONFORMANCE_SPEC §5.10.1, §5.13.2). A rule with an `expression` value
/// form is the opposite case — the model computes it, and something has to run
/// that computation on each refresh.
fn externally_refreshed(var: &ModelVariable) -> bool {
    let Some(spec) = &var.update else {
        return false;
    };
    spec.rules().iter().all(|rule| {
        rule.value()
            .is_some_and(|v| v.from.is_some() || v.handler.is_some())
    })
}

/// name → defining RHS for every OBSERVED unknown of `model`
/// (esm-spec §6.3.1).
///
/// The one place this pipeline asks "what defines this observed?" — from esm
/// 1.0.0 the answer is the equation whose LHS is the bare variable, never a
/// `variables[v].expression` field. Sorted by name (a `BTreeMap`), so every
/// consumer iterates deterministically.
fn observed_bodies(model: &Model) -> std::collections::BTreeMap<String, Expr> {
    crate::classification::observed_definitions_of_parts(&model.variables, &model.equations)
}

/// Gather the build-time-CONSTANT factor arrays the value-invention engine reads
/// (`index(gx, g)` etc.): every variable whose `expression` is a `const` op (the
/// established self-contained build-time array channel — see the geometry
/// `src_poly`/`tgt_poly` fixtures). Each is evaluated once, with no state /
/// params / `t` (a `const` literal needs none), into its dense `ArrayD`. This is
/// the Rust analogue of the Julia reference's `const_arrays` registry and the
/// Python interpreter's join-free const-observed pre-materialization.
fn collect_const_factor_arrays(
    model: &Model,
    operators: &crate::operator_refs::OperatorRegistry,
) -> HashMap<String, ArrayD<f64>> {
    observed_bodies(model)
        .into_iter()
        .filter_map(|(name, body)| {
            let node = operators.const_operand(&body)?;
            let value = super::eval::eval_const(&node);
            let array = match value {
                Value::Array(a) => *a,
                Value::Scalar(s) => ArrayD::from_elem(IxDyn(&[]), s),
            };
            Some((name, array))
        })
        .collect()
}

/// The value-invention engine's factor arrays for `model`: the `const`-literal
/// variables [`collect_const_factor_arrays`] finds, OVERLAID with the caller's
/// arrays (caller wins on a name collision).
///
/// The overlay exists because a real model's factors do not live in the
/// document. In ISRM the overlap gate's envelope factors — `X`/`Y` (emission
/// points) and `W`/`S`/`E`/`N` (cell rectangles) — are declared
/// `type: "parameter"` and filled by data loaders through `coupling`
/// `param_to_var` edges. They carry no `const` expression, so the scan finds
/// nothing for them, the gate cannot build an envelope, and the producer
/// invents no members. Only the caller holds those arrays, and before this
/// there was no way to hand them over on the in-tree build path.
///
/// Caller-wins (rather than const-wins) is the deliberate direction: a caller
/// that supplies an array is asserting the value it loaded, and a document
/// `const` — typically a small placeholder or a default — must not silently
/// override real data. It also makes the channel usable for OVERRIDES, matching
/// the Julia reference's `const_arrays=` kwarg.
fn vi_factor_arrays<S: std::hash::BuildHasher>(
    model: &Model,
    operators: &crate::operator_refs::OperatorRegistry,
    caller_arrays: Option<&HashMap<String, ArrayD<f64>, S>>,
) -> HashMap<String, ArrayD<f64>> {
    let mut arrays = collect_const_factor_arrays(model, operators);
    if let Some(extra) = caller_arrays {
        for (name, arr) in extra {
            arrays.insert(name.clone(), arr.clone());
        }
    }
    arrays
}

/// The value-invention engine's scalar `params` map (e.g. the bin width of a
/// broad-phase key quantization): each 0-D parameter's caller override —
/// keyed by its name or its model-local tail — else its `default`. An array
/// parameter carries no scalar and is supplied (if at all) through
/// [`collect_const_factor_arrays`].
fn collect_scalar_params(model: &Model, overrides: &HashMap<String, f64>) -> HashMap<String, f64> {
    let mut out: HashMap<String, f64> = HashMap::new();
    for (name, var) in &model.variables {
        if var.var_type != VariableType::Parameter
            || !var.shape.as_ref().map(|s| s.is_empty()).unwrap_or(true)
        {
            continue;
        }
        let tail = name.rsplit('.').next().unwrap_or(name);
        let value = overrides
            .get(name)
            .or_else(|| overrides.get(tail))
            .copied()
            .or_else(|| var.default_scalar());
        if let Some(v) = value {
            out.insert(name.clone(), v);
        }
    }
    out
}

/// Rewrite the equation (or observed `expression`) that DEFINES `name` into a
/// whole-array `const` literal carrying the materialized dense `buf` — the
/// "materialize to data" step. The relational producer that defined `name` is
/// thereby replaced by data the existing oracle
/// evaluates, so it never reaches the run path as an
/// [`CompileError::UnevaluableOperatorError`]. The LHS collapses to the bare
/// variable (a whole-array assignment); the eliminated-state machinery then
/// materializes it as an ordinary constant observed.
fn rewrite_equation_to_const(model: &mut Model, name: &str, buf: &[f64]) {
    let value = crate::ConstValue::from_dense(&[buf.len()], buf.to_vec());
    let const_node = Expr::operator(ExpressionNode {
        op: "const".to_string(),
        value: Some(value),
        ..Default::default()
    });
    let mut replaced = false;
    for eq in &mut model.equations {
        if equation_defined_var(&eq.lhs).as_deref() == Some(name) {
            eq.lhs = Expr::Variable(name.to_string());
            eq.rhs = const_node.clone();
            replaced = true;
        }
    }
    // No equation defines `name` yet: esm 1.0.0 states an unknown's behaviour
    // in `equations`, so the folded const becomes a new bare-LHS equation
    // rather than a `variables[name].expression` field.
    if !replaced && model.variables.contains_key(name) {
        model.equations.push(crate::types::Equation {
            lhs: Expr::Variable(name.to_string()),
            rhs: const_node,
            comment: None,
        });
    }
}

/// Run the build-time value-invention engine over a TYPED [`Model`] plus the
/// document-scoped `index_sets` registry, with a caller-supplied factor-array
/// channel — the front door a Rust runner needs, and the one the in-tree build
/// path (`materialize_derived_extents`) uses internally.
///
/// It is what turns an ISRM document plus loaded `X`/`Y`/`W`/`S`/`E`/`N` into
/// [`ValueInventionResult::extents`](crate::ValueInventionResult::extents) — the
/// map that then sizes every `emis_src_cells` axis through
/// [`crate::faq::resolve_aggregate_ranges_with_extents`] and
/// [`crate::simulate_array::eval_expression_with_extents`].
///
/// `caller_arrays` overlays the document's `const` factors (caller wins; see
/// `vi_factor_arrays`). Scalar `params` come from the model's own 0-D
/// parameter defaults.
///
/// A model with no `distinct` producer yields an empty result
/// rather than an error — the engine's own no-op contract.
///
/// # Errors
///
/// [`CompileError::InterpreterBuildError`] if the engine rejects the document
/// (e.g. a producer that classifies CONTINUOUS, §5.7 guard 2), or
/// [`CompileError::ValueInventionRefused`] for a NaN key.
pub fn run_value_invention<S: std::hash::BuildHasher>(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    caller_arrays: Option<&HashMap<String, ArrayD<f64>, S>>,
) -> Result<ValueInventionResult, CompileError> {
    run_value_invention_with_params(model, index_sets, caller_arrays, &HashMap::new())
}

/// [`run_value_invention`] with the caller's scalar parameter overrides (the
/// SciML `p`), which a producer reads in place of the declared defaults: a
/// bin width is build-time data, so a `p` entry for it sizes the invented set.
pub fn run_value_invention_with_params<S: std::hash::BuildHasher>(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    caller_arrays: Option<&HashMap<String, ArrayD<f64>, S>>,
    overrides: &HashMap<String, f64>,
) -> Result<ValueInventionResult, CompileError> {
    let params = collect_scalar_params(model, overrides);
    run_value_invention_in_scope(
        model,
        index_sets,
        caller_arrays,
        &params,
        &HashMap::new(),
        crate::operator_refs::Instances::empty(),
    )
}

/// [`run_value_invention`] with the scalar `params` already decided: the
/// build pipeline's own scalar scope, so its value invention reads each
/// parameter as its observeds do.
pub(crate) fn run_value_invention_in_scope<S: std::hash::BuildHasher>(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    caller_arrays: Option<&HashMap<String, ArrayD<f64>, S>>,
    params: &HashMap<String, f64>,
    boundaries: &HashMap<String, Vec<BoundaryKind>>,
    ops: &crate::operator_refs::Instances,
) -> Result<ValueInventionResult, CompileError> {
    let own = collect_const_factor_arrays(model, ops.registry());
    let factors = match caller_arrays {
        Some(caller) => Factors::overlaid(&own, caller),
        None => Factors::of(&own),
    };
    invent_values(model, index_sets, &factors, params, boundaries, ops).map_err(|e| {
        // A NaN key or join column already names its column (esm-spec §9.6.6).
        match e.code {
            Some(code) => CompileError::ValueInventionRefused {
                code,
                reason: e.message,
            },
            None => CompileError::build_err(format!(
                "value-invention materialize failed: {}",
                e.message
            )),
        }
    })
}

/// A build's value-invention products, handed to the compile by a build that
/// ran value invention over the same system (the build pipeline), so the
/// compile sizes its derived index sets from them instead of running value
/// invention, its build-time coordinates and its scalar scope again. Both are
/// keyed by producer id (`from_faq`), which no build renames.
#[derive(Clone, Copy)]
pub(crate) struct InventedSets<'a> {
    /// Producer id → member count.
    pub(crate) extents: &'a HashMap<String, i64>,
    /// Producer id → member ids ([`ValueInventionResult::member_ids`]).
    pub(crate) members: &'a HashMap<String, Vec<i64>>,
}

/// What a build supplies to the compile beyond the system it compiles.
#[derive(Clone, Copy, Default)]
pub(crate) struct BuildTimeData<'a> {
    /// Caller factor arrays ([`ArrayCompiled::from_model_with_arrays`]).
    pub(crate) vi_arrays: Option<&'a HashMap<String, ArrayD<f64>>>,
    /// Value invention the build already ran.
    pub(crate) invented: Option<InventedSets<'a>>,
}

/// The build-time extents of a model's derived index sets, and why value
/// invention failed when it did.
pub(super) struct DerivedMaterialization {
    /// `from_faq` producer id → member count, as [`run_value_invention`] reports.
    pub(super) extents: HashMap<String, i64>,
    /// The engine's error, if it could not run.
    failure: Option<CompileError>,
    /// Each derived set's `member_factor` column ([`member_factor_columns`]),
    /// so a read of the factor over the set sees the same values as on the
    /// build pipeline's route.
    member_factors: Vec<MemberFactorColumn>,
}

/// Size the derived index sets when the model has one: from
/// `supplied.invented` when the build ran value invention already, else by
/// running it here. A model without one pays only the scan.
fn materialize_derived_extents(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    supplied: BuildTimeData<'_>,
    ops: &crate::operator_refs::Instances,
) -> DerivedMaterialization {
    let mut out = DerivedMaterialization {
        extents: HashMap::new(),
        failure: None,
        member_factors: Vec::new(),
    };
    let needs_value_invention = index_sets
        .values()
        .any(|is| is.kind == "derived" && is.from_faq.is_some());
    if !needs_value_invention {
        return out;
    }
    let caller_arrays = supplied.vi_arrays;
    match supplied.invented {
        Some(invented) => {
            out.member_factors = member_factor_columns(index_sets, invented.members, caller_arrays);
            out.extents = invented.extents.clone();
        }
        None => {
            let factors = value_invention_factors(model, index_sets, caller_arrays, ops.registry());
            let params = collect_scalar_params(model, &HashMap::new());
            match run_value_invention_in_scope(
                model,
                index_sets,
                Some(&factors),
                &params,
                &HashMap::new(),
                ops,
            ) {
                Ok(result) => {
                    out.member_factors =
                        member_factor_columns(index_sets, &result.member_ids(), caller_arrays);
                    out.extents = result.extents;
                }
                Err(e) => out.failure = Some(e),
            }
        }
    }
    out
}

/// One derived set's `member_factor` column: the member ids value invention
/// gave the set, in member order.
pub(crate) struct MemberFactorColumn {
    /// The derived index set (the build pipeline's narration names it).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) set: String,
    /// Its `member_factor`, as the registry spells it.
    pub(crate) factor: String,
    pub(crate) ids: Vec<f64>,
}

/// The member ids each derived set with a `member_factor` feeds back, sorted
/// by set name, from `members` (producer id → ids). A factor in
/// `caller_arrays` stays the caller's. The build pipeline publishes each
/// column in its evaluation scope; the compile binds it onto the parameter
/// ([`bind_member_factors`]).
pub(crate) fn member_factor_columns(
    index_sets: &HashMap<String, IndexSet>,
    members: &HashMap<String, Vec<i64>>,
    caller_arrays: Option<&HashMap<String, ArrayD<f64>>>,
) -> Vec<MemberFactorColumn> {
    let mut sets: Vec<(&String, &IndexSet)> = index_sets
        .iter()
        .filter(|(_, is)| is.kind == "derived")
        .collect();
    sets.sort_by(|a, b| a.0.cmp(b.0));
    sets.into_iter()
        .filter_map(|(set, is)| {
            let (mf, faq) = (is.member_factor.as_ref()?, is.from_faq.as_ref()?);
            if caller_arrays.is_some_and(|a| a.contains_key(mf)) {
                return None;
            }
            Some(MemberFactorColumn {
                set: set.clone(),
                factor: mf.clone(),
                ids: members.get(faq)?.iter().map(|&i| i as f64).collect(),
            })
        })
        .collect()
}

/// Bind each fed-back `member_factor` column onto its parameter as `const`
/// data (an observed over the derived set, which [`strip_value_invention`]
/// keeps). The parameter is found under its declared name, else under the one
/// mounted name that ends in it; a factor no parameter declares is left alone.
fn bind_member_factors(model: &mut Model, columns: &[MemberFactorColumn]) {
    for MemberFactorColumn {
        factor: mf,
        ids: values,
        ..
    } in columns
    {
        let Some(name) = member_factor_name(mf, &model.variables).cloned() else {
            continue;
        };
        let var = model.variables.get_mut(&name).expect("found above");
        if var.var_type != VariableType::Parameter || var.update.is_some() {
            continue;
        }
        var.var_type = VariableType::Unknown;
        var.default = None;
        rewrite_equation_to_const(model, &name, values);
    }
}

/// The declaration that can receive a generated member column.
pub(super) fn member_factor_name<'a, V>(
    factor: &str,
    variables: &'a IndexMap<String, V>,
) -> Option<&'a String> {
    if let Some((name, _)) = variables.get_key_value(factor) {
        return Some(name);
    }
    let suffix = format!(".{factor}");
    let mut hits = variables.keys().filter(|k| k.ends_with(&suffix));
    match (hits.next(), hits.next()) {
        (Some(name), None) => Some(name),
        _ => None,
    }
}

/// The factor arrays value invention reads: the `const`-literal variables and
/// the caller's arrays ([`vi_factor_arrays`]), plus the build-time coordinates
/// a `join.on` key column gathers from (`src_lon` in `floor(index(src_lon, i)
/// / dx)`) when they are observeds of that data alone, so the engine can read
/// them as factors. The analogue of Julia's `_derive_binning_coords`.
/// A coordinate that reads a parameter, a state or anything else stays out
/// (the engine then reports it as before).
fn value_invention_factors(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    caller_arrays: Option<&HashMap<String, ArrayD<f64>>>,
    operators: &crate::operator_refs::OperatorRegistry,
) -> HashMap<String, ArrayD<f64>> {
    fn index_targets(e: &Expr, out: &mut BTreeSet<String>) {
        let Expr::Operator(node) = e else {
            return;
        };
        if node.op == "index"
            && let Some(Expr::Variable(v)) = node.args.first()
        {
            out.insert(v.clone());
        }
        node.for_each_child(&mut |c| index_targets(c, out));
    }
    struct Cx<'a> {
        defs: BTreeMap<String, Expr>,
        index_sets: &'a HashMap<String, IndexSet>,
        scope: HashMap<String, ArrayD<f64>>,
    }
    fn derive(cx: &mut Cx<'_>, name: &str, depth: usize) -> bool {
        if cx.scope.contains_key(name) {
            return true;
        }
        if depth > 16 {
            return false;
        }
        let Some(body) = cx.defs.get(name).cloned() else {
            return false;
        };
        let mut free = BTreeSet::new();
        crate::binders::for_each_free_name(&body, Binders::LOOP, &mut |n| {
            free.insert(n.to_string());
        });
        for v in &free {
            if !cx.index_sets.contains_key(v) && !derive(cx, v, depth + 1) {
                return false;
            }
        }
        match eval_buildtime_field_in_scope(
            &body,
            cx.index_sets,
            &HashMap::new(),
            &cx.scope,
            crate::operator_refs::Instances::empty(),
        ) {
            Ok(Value::Array(a)) => {
                cx.scope.insert(name.to_string(), *a);
                true
            }
            _ => false,
        }
    }

    /// The `join.on` column names of every `distinct` producer.
    fn vi_join_columns(e: &Expr, out: &mut BTreeSet<String>) {
        let Expr::Operator(node) = e else {
            return;
        };
        if node.distinct == Some(true) {
            for clause in node.join.iter().flatten() {
                out.extend(clause.on.iter().flatten().cloned());
            }
        }
        node.for_each_child(&mut |c| vi_join_columns(c, out));
    }
    let mut columns = BTreeSet::new();
    for eq in &model.equations {
        vi_join_columns(&eq.rhs, &mut columns);
    }
    // The coordinates a plain join column (a per-component bin column) reads.
    let mut targets = BTreeSet::new();
    for eq in &model.equations {
        if equation_defined_var(&eq.lhs).is_some_and(|v| columns.contains(&v)) {
            index_targets(&eq.rhs, &mut targets);
        }
    }
    let mut cx = Cx {
        defs: observed_bodies(model),
        index_sets,
        scope: vi_factor_arrays(model, operators, caller_arrays),
    };
    for t in &targets {
        derive(&mut cx, t, 0);
    }
    cx.scope
}

/// The `from_faq` of the first range in `expr` over a derived set that
/// `extents` does not size.
pub(super) fn first_unmaterialized_derived_range(
    expr: &Expr,
    extents: &HashMap<String, i64>,
) -> Option<String> {
    let Expr::Operator(node) = expr else {
        return None;
    };
    if let Some(ranges) = &node.ranges {
        let mut unmaterialized: Vec<&str> = ranges
            .values()
            .filter_map(|spec| spec.derived())
            .filter(|f| !extents.contains_key(*f))
            .collect();
        unmaterialized.sort_unstable();
        if let Some(f) = unmaterialized.first() {
            return Some((*f).to_string());
        }
    }
    let mut found = None;
    node.any_child(&mut |child| {
        found = first_unmaterialized_derived_range(child, extents);
        found.is_some()
    });
    found
}

/// The refusal for a range over the derived set produced by `from_faq`. A
/// producer refused by the cadence guard keeps that guard's code.
pub(super) fn unmaterialized_derived_error(
    from_faq: &str,
    index_sets: &HashMap<String, IndexSet>,
    failure: Option<&CompileError>,
) -> CompileError {
    let mut names: Vec<&str> = index_sets
        .iter()
        .filter(|(_, is)| is.from_faq.as_deref() == Some(from_faq))
        .map(|(name, _)| name.as_str())
        .collect();
    names.sort_unstable();
    // The standalone evaluator entry has no index-set registry to name the set from.
    let subject = match names.first() {
        Some(set) => format!("derived index set '{set}' (from_faq '{from_faq}')"),
        None => format!("the derived index set produced by '{from_faq}'"),
    };
    let reason = failure.map(|e| e.to_string());
    match (failure, reason.as_deref()) {
        // The producer ran and its key, not the data, is wrong: that code wins
        // over `derived_index_set_unmaterialized` (esm-spec §9.6.6).
        (Some(CompileError::ValueInventionRefused { code, .. }), Some(reason))
            if *code == crate::diagnostic::codes::VALUE_INVENTION_KEY_OUT_OF_RANGE =>
        {
            CompileError::ValueInventionRefused {
                code: crate::diagnostic::codes::VALUE_INVENTION_KEY_OUT_OF_RANGE,
                reason: format!("{subject}: {reason}"),
            }
        }
        (_, Some(reason))
            if reason.contains(crate::diagnostic::codes::RELATIONAL_NODE_IN_CONTINUOUS) =>
        {
            CompileError::ValueInventionRefused {
                code: crate::diagnostic::codes::RELATIONAL_NODE_IN_CONTINUOUS,
                reason: format!("{subject}: {reason}"),
            }
        }
        _ => CompileError::ValueInventionRefused {
            code: crate::diagnostic::codes::DERIVED_INDEX_SET_UNMATERIALIZED,
            reason: format!(
                "{subject} is not materialized: {}",
                reason
                    .as_deref()
                    .unwrap_or("no value-invention producer supplied its extent")
            ),
        },
    }
}

impl DerivedMaterialization {
    /// The refusal for the first (by set name) derived set, when value
    /// invention failed.
    fn refuse_on_failure(
        &self,
        index_sets: &HashMap<String, IndexSet>,
    ) -> Result<(), CompileError> {
        let Some(failure) = self.failure.as_ref() else {
            return Ok(());
        };
        let mut sets: Vec<(&String, &str)> = index_sets
            .iter()
            .filter(|(_, is)| is.kind == "derived")
            .filter_map(|(n, is)| Some((n, is.from_faq.as_deref()?)))
            .collect();
        sets.sort();
        match sets.first() {
            Some((_, from_faq)) => Err(unmaterialized_derived_error(
                from_faq,
                index_sets,
                Some(failure),
            )),
            None => Ok(()),
        }
    }
}

/// Whether any expression of a model has a node carrying `ranges`, a `faq`
/// node, or an `index` node: the equations (both sides), the initialization
/// equations, and the variables' own expressions.
struct OpCensus {
    ranges: bool,
    faq: bool,
    index: bool,
}

impl OpCensus {
    fn of(model: &Model) -> Self {
        fn walk(expr: &Expr, c: &mut OpCensus) {
            let Expr::Operator(node) = expr else {
                return;
            };
            c.ranges |= node.ranges.is_some();
            c.faq |= crate::faq::is_faq_op(&node.op);
            c.index |= node.op == "index";
            if !(c.ranges && c.faq && c.index) {
                node.for_each_child(&mut |child| walk(child, c));
            }
        }
        let mut c = OpCensus {
            ranges: false,
            faq: false,
            index: false,
        };
        for eq in model
            .equations
            .iter()
            .chain(model.initialization_equations.iter().flatten())
        {
            walk(&eq.lhs, &mut c);
            walk(&eq.rhs, &mut c);
        }
        for var in model.variables.values() {
            var.for_each_expression(&mut |expr| walk(expr, &mut c));
        }
        c
    }
}

fn refuse_unmaterialized_derived_ranges(
    model: &Model,
    index_sets: &HashMap<String, IndexSet>,
    derived: &DerivedMaterialization,
) -> Result<(), CompileError> {
    let mut found: Option<String> = None;
    let mut visit = |expr: &Expr| {
        if found.is_none() {
            found = first_unmaterialized_derived_range(expr, &derived.extents);
        }
    };
    for eq in &model.equations {
        visit(&eq.lhs);
        visit(&eq.rhs);
    }
    for eq in model.initialization_equations.iter().flatten() {
        visit(&eq.lhs);
        visit(&eq.rhs);
    }
    for var in model.variables.values() {
        var.for_each_expression(&mut |expr| visit(expr));
    }
    match found {
        Some(from_faq) => Err(unmaterialized_derived_error(
            &from_faq,
            index_sets,
            derived.failure.as_ref(),
        )),
        None => Ok(()),
    }
}

/// Resolve a declared `shape` (index-set names) to concrete dense sizes against
/// the document registry: an `interval` set contributes its `size`, a
/// `categorical` set its member count. Returns `None` if any entry is a set the
/// registry cannot densely size (derived / ragged / unknown).
pub(crate) fn resolve_declared_shape(
    decl: &[String],
    index_sets: &HashMap<String, IndexSet>,
) -> Option<Vec<usize>> {
    let mut out = Vec::with_capacity(decl.len());
    for s in decl {
        let is = index_sets.get(s)?;
        let sz = match is.kind.as_str() {
            "interval" => is.size? as usize,
            "categorical" => is.members.as_ref()?.len(),
            _ => return None,
        };
        out.push(sz);
    }
    Some(out)
}

/// True iff `expr` is an array-PRODUCING node: a `makearray`, or an
/// `faq` with a non-empty `output_idx` (a scalar reduction has
/// an empty `output_idx` and produces a scalar). Mirrors the Julia
/// `_is_array_producer` (shape_promotion.jl).
pub(super) fn is_array_producer(node: &ExpressionNode) -> bool {
    if node.op == "makearray" {
        return true;
    }
    is_faq_op(&node.op)
        && node
            .output_idx
            .as_ref()
            .map(|v| !v.is_empty())
            .unwrap_or(false)
}

/// Determine which referenced instances produce an array. Memoize both results
/// so that shared scalar and array subgraphs are visited once per analysis.
struct ArrayProducerRefs<'a> {
    ops: &'a Instances,
    memo: HashMap<*const crate::operator_refs::CallInstance, bool>,
}

impl<'a> ArrayProducerRefs<'a> {
    fn new(ops: &'a Instances) -> Self {
        Self {
            ops,
            memo: HashMap::new(),
        }
    }

    /// Does the RHS contain a producer that the per-cell rewrite needs to
    /// gather? An inline conditional can gather each branch separately.
    fn rhs_has_array_producer(&mut self, expr: &Expr) -> bool {
        let Expr::Operator(node) = expr else {
            return false;
        };
        is_array_producer(node)
            || self.reference_is_array_producer(node)
            || (node.op != "index"
                && !is_faq_op(&node.op)
                && node.args.iter().any(|arg| self.rhs_has_array_producer(arg)))
    }

    fn reference_is_array_producer(&mut self, node: &ExpressionNode) -> bool {
        let Some(instance) =
            crate::operator_refs::reference_node(node).and_then(|r| self.ops.instance(&r).ok())
        else {
            return false;
        };
        let key = Arc::as_ptr(&instance);
        if let Some(&result) = self.memo.get(&key) {
            return result;
        }
        // Definition references are acyclic (esm-spec §9.7.3).
        let result = self.denotes_array_producer(&instance.body);
        self.memo.insert(key, result);
        result
    }

    /// Is the body guaranteed to return an array from a producer? A reference
    /// is gathered as a whole, so a scalar arm of a lazy conditional must not
    /// become the target of an index merely because the other arm is an array.
    fn denotes_array_producer(&mut self, expr: &Expr) -> bool {
        let Expr::Operator(node) = expr else {
            return false;
        };
        if is_array_producer(node) || self.reference_is_array_producer(node) {
            return true;
        }
        match crate::op_registry::elementwise_op(node) {
            Some("ifelse") => {
                let [condition, yes, no] = node.args.as_slice() else {
                    return false;
                };
                let taken = match condition {
                    Expr::Integer(n) => Some(*n != 0),
                    // A nonzero literal can narrow to zero in Float32.
                    Expr::Number(n) if *n == 0.0 || *n as f32 != 0.0 => Some(*n != 0.0),
                    Expr::Operator(c) if c.op == "false" => Some(false),
                    Expr::Operator(c) if c.op == "true" => Some(true),
                    _ => None,
                };
                if let Some(taken) = taken {
                    self.denotes_array_producer(if taken { yes } else { no })
                } else {
                    self.denotes_array_producer(condition)
                        || (self.denotes_array_producer(yes) && self.denotes_array_producer(no))
                }
            }
            Some(_) => node.args.iter().any(|arg| self.denotes_array_producer(arg)),
            None if matches!(node.op.as_str(), "Pre" | crate::precision_infer::MARKER_OP) => node
                .args
                .first()
                .is_some_and(|arg| self.denotes_array_producer(arg)),
            None => false,
        }
    }
}

/// Whether this reference denotes an array producer through its instance body.
pub(super) fn reference_is_array_producer(node: &ExpressionNode, ops: &Instances) -> bool {
    ArrayProducerRefs::new(ops).reference_is_array_producer(node)
}

/// Inline a `makearray`'s ARRAY-VALUED aggregate region values into the
/// enclosing loop symbols: a region value that is a pointwise
/// `faq` whose output ranges equal the region bounds exactly
/// (no contraction, no filter) is replaced by its body with each output
/// symbol renamed to the enclosing loop symbol. This turns the discretized
/// `makearray([interior], [aggregate_i(stencil)])` form a §9.6.3 rewrite rule
/// emits into the scalar-region-value form the tape lowers directly (the build-time `index(faq, …)` collapse the Julia
/// reference performs). Values that do not match are left untouched.
pub(super) fn inline_region_aggregates(node: &ExpressionNode, loops: &[String]) -> ExpressionNode {
    let (Some(regions), Some(values)) = (&node.regions, &node.values) else {
        return node.clone();
    };
    if regions.len() != values.len() {
        return node.clone();
    }
    let mut out = node.clone();
    out.values = Some(
        regions
            .iter()
            .zip(values.iter())
            .map(|(region, value)| {
                let Expr::Operator(v) = value else {
                    return value.clone();
                };
                if !is_faq_op(&v.op) || v.filter.is_some() {
                    return value.clone();
                }
                let (Some(idx), Some(ranges), Some(body)) = (&v.output_idx, &v.ranges, &v.expr)
                else {
                    return value.clone();
                };
                if idx.len() != region.len()
                    || ranges.len() != idx.len()
                    || loops.len() != idx.len()
                {
                    return value.clone();
                }
                for (d, sym) in idx.iter().enumerate() {
                    let want = crate::types::region_bounds(&region[d]);
                    match (ranges.get(sym).and_then(|r| r.bounds()), want) {
                        (Some(b), Some(w)) if b == w => {}
                        _ => return value.clone(),
                    }
                }
                // One pass, so an output symbol renamed onto a name another
                // output symbol carries (`[i, j]` onto `[j, i]`) is not renamed
                // again.
                let renames: HashMap<&str, &str> = idx
                    .iter()
                    .zip(loops.iter())
                    .map(|(sym, loop_name)| (sym.as_str(), loop_name.as_str()))
                    .collect();
                crate::binders::rename_free_names(body, Binders::LOOP, &|n| {
                    renames.get(n).map(|l| (*l).to_string())
                })
            })
            .collect(),
    );
    out
}

/// Put each `faq` an equation reads in elementwise position, or that is its
/// whole right-hand side, over named index sets the target's do not match in
/// order, in the target's frame: one output index per target index set, in the
/// target's order, the producer's own where it ranges over that set and a fresh
/// one otherwise. `k * faq_i(q[i])` with `i` over `lat`, in a `[lat, lon]`
/// target, becomes `k * faq_{i,j}(q[i])` with `j` over `lon`: the same value
/// replicated along `lon` (esm-spec §4.3.4, a producer over index sets aligns
/// by their names), which reads positionally once range resolution has made
/// every range an interval. A producer that names an index set the target lacks
/// is [`CompileError::UnalignableArrayShape`], as a declared operand is; one
/// that names an index set twice keeps its own frame. A singleton output index
/// repeats along the target's axis ([`crate::shape_cover::place_in_frame`]).
///
/// The right-hand `faq` of an equation with an indexed left-hand side
/// (`faq(D(index(w, i, j)))`) is placed the same way, in that side's frame.
fn place_named_producers(
    model: &mut Model,
    shapes: &ShapeTable,
    operators: &Instances,
) -> Result<(), CompileError> {
    use crate::shape_cover::Literals;
    for eq in &mut model.equations {
        let indexed_frame = faq_node(&eq.lhs).filter(|_| faq_node(&eq.rhs).is_some());
        let (target, literals) = match &eq.lhs {
            Expr::Variable(name) => (name, Literals::AsWritten),
            Expr::Operator(d) if d.op == "D" && d.args.len() == 1 => match &d.args[0] {
                Expr::Variable(name) => (name, Literals::ThroughIndex),
                _ => continue,
            },
            _ => match indexed_frame.and_then(indexed_target) {
                Some((name, _, _)) => (name, Literals::AsWritten),
                None => continue,
            },
        };
        let shape = shapes.axes(target).filter(|a| !a.is_empty());
        let axes = match indexed_frame {
            Some(l) => indexed_frame_sets(l, shape),
            None => shape.map(<[String]>::to_vec),
        };
        let Some(axes) = axes else {
            continue;
        };
        if indexed_frame.is_some() && (1..axes.len()).any(|d| axes[..d].contains(&axes[d])) {
            continue;
        }
        // Index sets an indexed left-hand side's frame lacks leave the two
        // sides to `match_indexed_frames`.
        if indexed_frame.is_some()
            && faq_node(&eq.rhs)
                .and_then(crate::structural::producer_index_sets)
                .is_none_or(|sets| sets.is_empty() || sets.iter().any(|s| !axes.contains(s)))
        {
            continue;
        }
        // Extents that do not fit are refused when the document is flattened.
        let size = |_: &str| None;
        let scalar = |name: &str| shapes.axes(name).is_none();
        let unnamed = crate::shape_cover::place_unnamed_references(
            &eq.rhs, &axes, &size, &scalar, literals, operators,
        );
        if let Some(rhs) = unnamed {
            eq.rhs = rhs;
        }
        let placed = crate::shape_cover::place_in_frame(&eq.rhs, &axes, &size, literals).map_err(
            |foreign| CompileError::UnalignableArrayShape {
                operand: format!("faq over [{}]", foreign.sets.join(", ")),
                axis: foreign.set,
                result: target.to_string(),
                result_axes: axes.to_vec(),
            },
        )?;
        if let Some(rhs) = placed {
            eq.rhs = rhs;
        }
    }
    Ok(())
}

/// The index set each output axis of an indexed left-hand side is over: the one
/// its range names, or the one declared for the axis its symbol subscripts.
fn indexed_frame_sets(l: &ExpressionNode, shape: Option<&[String]>) -> Option<Vec<String>> {
    let (_, subscripts, _) = indexed_target(l)?;
    let set = |sym: &String| match l.ranges.as_ref()?.get(sym)? {
        crate::types::RangeSpec::IndexSetRef { from, .. } => Some(from.clone()),
        _ => {
            let d = subscripts
                .iter()
                .position(|e| matches!(e, Expr::Variable(v) if v == sym))?;
            shape?.get(d).cloned()
        }
    };
    output_symbols(l).iter().map(set).collect()
}

/// `n` loop symbols `<prefix><d><suffix>`, each underscored until it is no name
/// `expr` reads or binds. A read inside the definition of an operator `expr`
/// references counts: the definition is evaluated under the loop.
fn fresh_loops(expr: &Expr, ops: &Instances, prefix: &str, suffix: &str, n: usize) -> Vec<String> {
    let mut used = initializer_reads(expr, ops);
    match expr {
        Expr::Operator(node) => crate::shape_cover::names_bound_or_read(node, &mut used),
        Expr::Variable(name) => {
            used.insert(name.clone());
        }
        _ => {}
    }
    (0..n)
        .map(|d| {
            let mut name = format!("{prefix}{d}{suffix}");
            while used.contains(&name) {
                name.insert(0, '_');
            }
            name
        })
        .collect()
}

/// Declared index-set axis NAMES of every array-shaped variable — the ordered
/// `shape` list (esm-spec §6.3), which names the index set each axis ranges
/// over. [`resolve_declared_shape`] throws these names away in favour of
/// extents; the whole-array lowering below needs them, because a BARE
/// array-level expression aligns its operands by index-set NAME, not by
/// position (esm-spec §4.3.4).
pub(super) fn declared_axis_names(model: &Model) -> HashMap<String, Vec<String>> {
    model
        .variables
        .iter()
        .filter_map(|(k, v)| {
            v.shape
                .as_ref()
                .filter(|s| !s.is_empty())
                .map(|s| (k.clone(), s.clone()))
        })
        .collect()
}

/// Every variable's index-set axis names as the build has them: declared
/// ([`declared_axis_names`]), or inferred from its bare definition (esm-spec
/// §4.3.4, "An undeclared result takes the union"). An operand declared
/// without a `shape` then aligns by the index sets its definition spans, and a
/// result declared without one is looped over the union of its operands'. An
/// inferred shape with an axis that is no index set of the document (a `faq`
/// over inline intervals has anonymous axes) names nothing to align by, so the
/// variable is left out and read positionally (esm-spec §4.3.4 rule 2).
fn array_axis_names(
    model: &Model,
    shapes: &ShapeTable,
    index_sets: &HashMap<String, IndexSet>,
) -> HashMap<String, Vec<String>> {
    let mut array_axes = declared_axis_names(model);
    for name in model.variables.keys() {
        if !array_axes.contains_key(name)
            && let Some(axes) = shapes.axes(name)
            && axes.iter().all(|a| index_sets.contains_key(a))
        {
            array_axes.insert(name.clone(), axes.to_vec());
        }
    }
    array_axes
}

/// Where each array-shaped operand's axes sit in the RESULT's axis list.
///
/// A bare array-level expression is lowered by enumerating the result's cells
/// and gathering every operand at that cell. WHICH of the cell's coordinates an
/// operand is gathered by is decided by index-set NAME (esm-spec §4.3.4): axis
/// `d` of an operand declared over `["lat"]` is the result's `lat` axis
/// wherever that sits, and every result axis the operand does not declare is
/// one it BROADCASTS along. A name-keyed plan makes `D(dp) = w1` (with
/// `dp: [lon,lat,lev]`, `w1: [lat]`) compute exactly what the `faq`
/// spelling `sum_{i,j,k} w1[j]` computes, and makes axis ORDER immaterial — a
/// `[lat,lon]` operand transposes rather than being reinterpreted.
///
/// An entry is present only for a leaf that aligns by name. A leaf ABSENT from
/// the plan keeps the legacy POSITIONAL lowering (leading axes) — the fallback
/// for an operand, or a result, that carries no declared index-set names.
type GatherPlan = HashMap<String, Vec<usize>>;

/// Collect the array-shaped `Variable` leaves that a whole-array lowering will
/// wrap in a NAME-ALIGNED `index(…)` gather: the ones standing in genuinely
/// ELEMENTWISE position (see [`crate::op_registry::is_elementwise_node`]),
/// which is the only place element alignment is defined. That includes a
/// `broadcast` node, whose `fn` IS the scalar operator, so the `broadcast` and
/// bare spellings of one expression align identically. A leaf reached through
/// an op that consumes its operands whole — a `faq`, a `makearray`, an
/// `index` target, a shape op, a relational or geometry kernel — is left to
/// that op's own operand contract and keeps the legacy positional lowering.
///
/// The descent otherwise follows the lowering it serves, so the plan covers
/// exactly the leaves that get rewritten: [`index_array_leaves`] rewrites
/// every child (`into_binders = true`), while [`index_array_leaves_by_loops`]
/// stops at an `index` gather, an aggregate node, or an array producer
/// (`into_binders = false`).
fn collect_wrapped_array_leaves(
    expr: &Expr,
    array_axes: &HashMap<String, Vec<String>>,
    into_binders: bool,
    out: &mut Vec<String>,
) {
    match expr {
        Expr::Variable(v) if array_axes.contains_key(v) => {
            out.push(v.clone());
        }
        Expr::Operator(node) => {
            if !crate::op_registry::is_elementwise_node(node) {
                return;
            }
            if !into_binders
                && (is_array_producer(node) || node.op == "index" || is_faq_op(&node.op))
            {
                return;
            }
            node.for_each_child(&mut |c| {
                collect_wrapped_array_leaves(c, array_axes, into_binders, out)
            });
        }
        _ => {}
    }
}

/// Build the [`GatherPlan`] for lowering `rhs` onto a result declared over
/// `target_axes`, and REJECT an operand that cannot be aligned.
///
/// An operand whose declared index sets are a SUBSET of the result's aligns by
/// name and broadcasts along the axes it does not carry. An operand carrying an
/// index set the result does NOT have has no axis to align to and no defensible
/// value to take, so it is a hard build error rather than a positional
/// reinterpretation (esm-spec §4.3.4; issue #100). The shapes are fully known
/// statically, so `validate()` reports the same defect as an
/// `array_shape_mismatch` structural error before a build is ever attempted.
///
/// `target_axes` is `None` — and the plan consequently empty, keeping the
/// legacy positional lowering everywhere — when the result carries no usable
/// declared names.
fn build_gather_plan(
    rhs: &Expr,
    array_axes: &HashMap<String, Vec<String>>,
    target: &str,
    target_axes: Option<&[String]>,
    into_binders: bool,
) -> Result<GatherPlan, CompileError> {
    let Some(target_axes) = target_axes else {
        return Ok(GatherPlan::new());
    };
    // A repeated axis name offers no unambiguous position to align to; keep the
    // positional lowering rather than guess which occurrence was meant.
    if (1..target_axes.len()).any(|d| target_axes[..d].contains(&target_axes[d])) {
        return Ok(GatherPlan::new());
    }
    let mut leaves: Vec<String> = Vec::new();
    collect_wrapped_array_leaves(rhs, array_axes, into_binders, &mut leaves);
    let mut plan = GatherPlan::new();
    for leaf in leaves {
        let Some(leaf_axes) = array_axes.get(&leaf) else {
            continue;
        };
        let mut positions = Vec::with_capacity(leaf_axes.len());
        for axis in leaf_axes {
            match target_axes.iter().position(|t| t == axis) {
                Some(p) => positions.push(p),
                None => {
                    return Err(CompileError::UnalignableArrayShape {
                        operand: leaf.clone(),
                        axis: axis.clone(),
                        result: target.to_string(),
                        result_axes: target_axes.to_vec(),
                    });
                }
            }
        }
        plan.insert(leaf, positions);
    }
    Ok(plan)
}

/// True iff every planned operand already sits on exactly the result's axes in
/// the result's order, so the name-aligned lowering and the legacy positional
/// one agree cell for cell and no rewrite is needed.
fn plan_is_identity(plan: &GatherPlan, target_rank: usize) -> bool {
    plan.values()
        .all(|pos| pos.len() == target_rank && pos.iter().enumerate().all(|(d, &p)| d == p))
}

/// Rewrite a whole-array `D(state)` RHS into its per-cell body over the given
/// LOOP SYMBOLS (the loop-name dual of [`index_array_leaves`], mirroring the
/// Julia `_index_array_leaves` in shape_promotion.jl): each bare array-shaped
/// `Variable` leaf and each array-PRODUCING node (a `makearray` — whose
/// aggregate region values are first inlined via [`inline_region_aggregates`]
/// — or a `faq` with output axes) is wrapped in
/// `index(node, loops…)`; `index` gathers and scalar reductions stay
/// untouched; other operators recurse elementwise.
///
/// A declared leaf listed in `plan` is gathered by the loop symbols of ITS OWN
/// axes (esm-spec §4.3.4), so a rank-1 `[lat]` operand under a rank-3
/// `[lon,lat,lev]` result reads `index(w1, <lat loop>)` and replicates along
/// the other two. Handing it all three loops — what this did before — indexed
/// axes it does not have, which `index_into` reads as out of bounds and
/// resolves to the ghost value 0.0 everywhere. An ANONYMOUS operand (no
/// declared names) and every array PRODUCER keep the positional lowering.
fn index_array_leaves_by_loops(
    expr: &Expr,
    array_axes: &HashMap<String, Vec<String>>,
    plan: Option<&GatherPlan>,
    loops: &[String],
    producers: &mut ArrayProducerRefs<'_>,
) -> Expr {
    let wrap = |target: Expr, ix: Vec<&String>| {
        let mut args = vec![target];
        for l in ix {
            args.push(Expr::Variable(l.clone()));
        }
        Expr::operator(ExpressionNode {
            op: "index".to_string(),
            args,
            ..Default::default()
        })
    };
    match expr {
        Expr::Variable(v) if array_axes.contains_key(v) => {
            let ix: Vec<&String> = match plan.and_then(|p| p.get(v)) {
                // `positions` is built against this same result, so every entry
                // indexes `loops`.
                Some(positions) => positions.iter().map(|&p| &loops[p]).collect(),
                None => {
                    let rank = array_axes[v].len().min(loops.len());
                    loops[..rank].iter().collect()
                }
            };
            wrap(expr.clone(), ix)
        }
        Expr::Operator(node) => {
            // A reference to an array producer is gathered whole; the
            // evaluator reads the cell through its body.
            if producers.reference_is_array_producer(node) {
                return wrap(expr.clone(), loops.iter().collect());
            }
            if is_array_producer(node) {
                let target = if node.op == "makearray" {
                    Expr::operator(inline_region_aggregates(node, loops))
                } else {
                    expr.clone()
                };
                return wrap(target, loops.iter().collect());
            }
            if node.op == "index" || is_faq_op(&node.op) {
                return expr.clone();
            }
            // Element alignment is defined only under elementwise nodes (a
            // `broadcast` included — its `fn` IS the scalar op); below anything
            // else the operand contract is that op's own.
            let child_plan = plan.filter(|_| crate::op_registry::is_elementwise_node(node));
            let mut out = ExpressionNode::clone(node);
            out.args = node
                .args
                .iter()
                .map(|a| index_array_leaves_by_loops(a, array_axes, child_plan, loops, producers))
                .collect();
            Expr::operator(out)
        }
        _ => expr.clone(),
    }
}

/// The coordinates [`index_array_leaves`] gathers each leaf at: one concrete
/// 1-based cell, or the loop symbols of an [`RhsRule::ArrayLoop`] over the
/// whole shape (which bind, cell by cell, to exactly those integers).
#[derive(Clone, Copy)]
pub(super) enum CellCoords<'a> {
    Ints(&'a [i64]),
    Loops(&'a [String]),
}

impl CellCoords<'_> {
    fn len(&self) -> usize {
        match self {
            CellCoords::Ints(c) => c.len(),
            CellCoords::Loops(l) => l.len(),
        }
    }

    fn coord(&self, d: usize) -> Expr {
        match self {
            CellCoords::Ints(c) => Expr::Integer(c[d]),
            CellCoords::Loops(l) => Expr::Variable(l[d].clone()),
        }
    }
}

/// Rewrite each bare array-shaped `Variable` leaf of a whole-array `D(state)` RHS
/// into an `index(var, cell…)` gather at the given cell, so the elementwise
/// array equation compiles to a scalar body per cell. The array target of an
/// existing `index` node is left untouched (it is already a gather).
///
/// A declared leaf listed in `plan` is gathered at the cell coordinates of ITS
/// OWN axes (esm-spec §4.3.4) — a `[lat]` operand under a `[lon,lat,lev]`
/// result takes the cell's `lat` coordinate and replicates along `lon`/`lev`,
/// and a `[lat,lon]` operand transposes. Taking the LEADING coordinates — what
/// this did before — laid the operand's elements along the wrong axes and
/// zero-filled the overhang. An ANONYMOUS operand (no declared names, or a
/// result with none) keeps the leading-axes lowering.
pub(super) fn index_array_leaves(
    expr: &Expr,
    array_axes: &HashMap<String, Vec<String>>,
    plan: Option<&GatherPlan>,
    cell: CellCoords<'_>,
) -> Expr {
    match expr {
        Expr::Variable(v) => {
            if let Some(axes) = array_axes.get(v) {
                let mut args = vec![Expr::Variable(v.clone())];
                match plan.and_then(|p| p.get(v)) {
                    // `positions` is built against this same result, so every
                    // entry indexes `cell`.
                    Some(positions) => {
                        args.extend(positions.iter().map(|&p| cell.coord(p)));
                    }
                    None => {
                        let n = axes.len().min(cell.len());
                        args.extend((0..n).map(|d| cell.coord(d)));
                    }
                }
                Expr::operator(ExpressionNode {
                    op: "index".to_string(),
                    args,
                    ..Default::default()
                })
            } else {
                expr.clone()
            }
        }
        Expr::Operator(node) => {
            // Element alignment is defined only under elementwise nodes (a
            // `broadcast` included — its `fn` IS the scalar op); below anything
            // else the operand contract is that op's own.
            let child_plan = plan.filter(|_| crate::op_registry::is_elementwise_node(node));
            let mut out =
                node.map_children(&mut |a| index_array_leaves(a, array_axes, child_plan, cell));
            if node.op == "index"
                && let Some(first) = node.args.first()
            {
                // Keep the (already array-valued) target; only the index
                // argument expressions are rewritten.
                out.args[0] = first.clone();
            }
            Expr::operator(out)
        }
        other => other.clone(),
    }
}

/// Whether a whole-array `D(state)` RHS may be lowered as one loop over the
/// state's shape ([`CellCoords::Loops`]) instead of one rule per cell.
///
/// The two forms evaluate the same scalar expression at every cell, so the
/// oracle cannot tell them apart. The loop form is refused where the TAPE
/// lowers the two differently: a leaf the rewrite would gather inside an
/// `index` argument (a data-dependent index), any aggregate (a per-cell body
/// folds a scalar reduction wholesale, while one nested in a loop's box stays
/// per-cell), and a state leaf whose shape was inferred rather than declared,
/// which the rewrite leaves whole.
fn wholearray_body_loops_as_percell(
    expr: &Expr,
    array_axes: &HashMap<String, Vec<String>>,
    var_shapes: &IndexMap<String, VarShape>,
) -> bool {
    fn rewrites_a_leaf(e: &Expr, array_axes: &HashMap<String, Vec<String>>) -> bool {
        match e {
            Expr::Variable(v) => array_axes.contains_key(v),
            Expr::Operator(node) if node.op == "index" => node
                .args
                .iter()
                .skip(1)
                .any(|a| rewrites_a_leaf(a, array_axes)),
            Expr::Operator(node) => node.any_child(&mut |c| rewrites_a_leaf(c, array_axes)),
            _ => false,
        }
    }
    match expr {
        Expr::Variable(v) => {
            array_axes.contains_key(v) || var_shapes.get(v).is_none_or(|vs| vs.shape.is_empty())
        }
        Expr::Operator(node) => {
            if node.op == "index" {
                return !node
                    .args
                    .iter()
                    .skip(1)
                    .any(|a| rewrites_a_leaf(a, array_axes));
            }
            if is_faq_op(&node.op) {
                return false;
            }
            !node.any_child(&mut |c| !wholearray_body_loops_as_percell(c, array_axes, var_shapes))
        }
        _ => true,
    }
}

/// If `lhs` is `D(var, t)` or `D(index(var, i1, ...), t)`, return
/// `(var_name, Some(indices))` for the indexed form (with all concrete
/// integer indices), `(var_name, None)` for the plain form. `None` result
/// means this LHS is neither.
/// The variable name [`extract_derivative_scalar`] returns for `lhs`, borrowed.
fn derivative_scalar_target(lhs: &Expr) -> Option<&str> {
    let Expr::Operator(node) = lhs else {
        return None;
    };
    if node.op != "D" || node.args.len() != 1 {
        return None;
    }
    match &node.args[0] {
        Expr::Variable(name) => Some(name),
        Expr::Operator(inner) if inner.op == "index" => {
            let Expr::Variable(name) = inner.args.first()? else {
                return None;
            };
            inner
                .args
                .iter()
                .skip(1)
                .all(|a| matches!(a, Expr::Number(_) | Expr::Integer(_)))
                .then_some(name.as_str())
        }
        _ => None,
    }
}

pub(super) fn extract_derivative_scalar(lhs: &Expr) -> Option<(String, Option<Vec<i64>>)> {
    let Expr::Operator(node) = lhs else {
        return None;
    };
    if node.op != "D" {
        return None;
    }
    if node.args.len() != 1 {
        return None;
    }
    match &node.args[0] {
        Expr::Variable(name) => Some((name.clone(), None)),
        Expr::Operator(inner) if inner.op == "index" => {
            let name = match inner.args.first()? {
                Expr::Variable(v) => v.clone(),
                _ => return None,
            };
            let indices: Vec<i64> = inner
                .args
                .iter()
                .skip(1)
                .map(|a| match a {
                    Expr::Number(n) => Some(*n as i64),
                    Expr::Integer(n) => Some(*n),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Some((name, Some(indices)))
        }
        _ => None,
    }
}

/// If `lhs` is `faq(expr=D(index(var, idx...)), ...)`, extract
/// `(var_name, output_idx_names, output_ranges, lhs_idx_exprs, rhs_body,
///  contract_names, contract_ranges, reduce)`.
/// `contract_names`/`contract_ranges` are indices present in the RHS ranges
/// but absent from `output_idx` (generalized-einsum contracted indices).
/// `reduce` is the semiring ⊕ resolved from the RHS node's `semiring`/`reduce`
/// (defaulting to `Sum` per the ESM spec).
/// The parsed pieces of an `aggregate(expr=D(index(var, …))) = aggregate(…)`
/// derivative equation, as extracted by [`extract_derivative_faq`]. The
/// fields mirror [`RhsRule::ArrayLoop`]'s.
pub(super) struct DerivArrayop<'a> {
    /// Target state variable name.
    var: String,
    /// Output loop index names (LHS aggregate `output_idx`).
    idx_names: Vec<String>,
    /// Concrete `(lo, hi)` bounds per output index, in `idx_names` order.
    ranges: Vec<(i64, i64)>,
    /// LHS `index(var, …)` argument expressions (may offset the loop symbols).
    lhs_idx_exprs: Vec<Expr>,
    /// Scalar RHS body evaluated per output tuple.
    body: Expr,
    /// Contracted (reduction) index names, sorted.
    contract_names: Vec<String>,
    /// Bounds of the contracted indices, parallel to `contract_names`.
    contract_dims: Vec<ContractDim>,
    /// Semiring ⊕ reducer for the contraction.
    reduce: ReduceKind,
    /// Optional §5.3 filter predicate gating the contraction.
    filter: Option<Box<Expr>>,
    joins: &'a [crate::types::JoinClause],
}

pub(super) fn extract_derivative_faq<'a>(lhs: &Expr, rhs: &'a Expr) -> Option<DerivArrayop<'a>> {
    let Expr::Operator(node) = lhs else {
        return None;
    };
    if !is_faq_op(&node.op) {
        return None;
    }
    let body = node.expr.as_ref()?.as_ref();
    let idx_names = node.output_idx.clone()?;
    let ranges_map = node.ranges.clone()?;
    // Body must be D(index(var, ...)).
    let Expr::Operator(d_node) = body else {
        return None;
    };
    if d_node.op != "D" {
        return None;
    }
    let Expr::Operator(inner) = d_node.args.first()? else {
        return None;
    };
    if inner.op != "index" {
        return None;
    }
    let var_name = match inner.args.first()? {
        Expr::Variable(v) => v.clone(),
        _ => return None,
    };
    let lhs_idx_exprs: Vec<Expr> = inner.args.iter().skip(1).cloned().collect();
    // Map idx_names → ranges in order.
    let ranges: Vec<(i64, i64)> = idx_names
        .iter()
        .map(|n| {
            let r = ranges_map.get(n).and_then(|s| s.bounds()).unwrap_or([0, 0]);
            (r[0], r[1])
        })
        .collect();
    // RHS body: assume rhs is also faq with body, or pass through as
    // scalar-valued expr that evaluates at each tuple.
    // Also extract contracted (reduction) indices and the semiring ⊕ reducer.
    let (rhs_body, contract_names, contract_dims, reduce, filter, joins) = match rhs {
        Expr::Operator(rnode) if is_faq_op(&rnode.op) => {
            let b = rnode.expr.as_ref().map(|b| b.as_ref().clone())?;
            // Declining (rather than reporting) an out-of-enum ⊕ spelling is
            // safe here only because this is a pattern matcher with no error
            // channel AND `from_model` runs `validate_oplus_spellings` over the
            // whole model first, so such a node cannot reach this point.
            let rop =
                effective_reduce_kind(rnode.semiring.as_deref(), rnode.reduce.as_deref()).ok()?;
            let mut c_names: Vec<String> = Vec::new();
            let mut c_dims: Vec<ContractDim> = Vec::new();
            if let Some(rhs_ranges) = &rnode.ranges {
                let mut sorted_keys: Vec<&String> = rhs_ranges.keys().collect();
                sorted_keys.sort();
                for n in sorted_keys {
                    if !idx_names.contains(n) {
                        // A ragged contracted index keeps its dynamic bound; all
                        // others collapse to a static interval here.
                        c_names.push(n.clone());
                        c_dims.push(ContractDim::from_range(&rhs_ranges[n]));
                    }
                }
            }
            // §5.3 filter rides on the RHS aggregate; carry it into the rule so
            // the contraction gates on it (otherwise it would be silently lost).
            (
                b,
                c_names,
                c_dims,
                rop,
                rnode.filter.clone(),
                rnode.join.as_deref().unwrap_or_default(),
            )
        }
        other => (
            other.clone(),
            Vec::new(),
            Vec::new(),
            ReduceKind::Sum,
            None,
            &[][..],
        ),
    };
    Some(DerivArrayop {
        var: var_name,
        idx_names,
        ranges,
        lhs_idx_exprs,
        body: rhs_body,
        contract_names,
        contract_dims,
        reduce,
        filter,
        joins,
    })
}

/// The parsed pieces of an algebraic `faq(expr=index(var, …)) = faq(…)`
/// definition, as extracted by [`extract_algebraic_faq`]. The counterpart
/// of [`DerivArrayop`] for equations that define a variable's value rather
/// than its derivative.
pub(super) struct AlgebraicArrayop {
    /// Defined (algebraic) variable name.
    pub(super) var: String,
    /// Output loop index names (LHS aggregate `output_idx`).
    pub(super) idx_names: Vec<String>,
    /// Concrete `(lo, hi)` bounds per output index, in `idx_names` order.
    pub(super) ranges: Vec<(i64, i64)>,
    /// Scalar RHS body evaluated per output tuple.
    pub(super) body: Expr,
}

impl AlgebraicArrayop {
    fn into_rule(self, rhs: &Expr) -> AlgebraicRule {
        if let Expr::Operator(node) = rhs
            && is_faq_op(&node.op)
            && node.output_idx.as_deref() == Some(self.idx_names.as_slice())
            && node.ranges.iter().flatten().any(|(_, range)| {
                range.ragged().is_some_and(|(_, parents)| {
                    parents.iter().any(|parent| self.idx_names.contains(parent))
                })
            })
            && self.ranges.iter().all(|&(lo, hi)| 1 <= lo && lo <= hi)
        {
            // The tuple-list lowering needs the output frame to bind each
            // ragged parent. Place the resulting array at its LHS coordinates.
            let body = if self.ranges.iter().all(|&(lo, _)| lo == 1) {
                rhs.clone()
            } else {
                use crate::types::RegionBound::Int;
                // A makearray's positions are absolute (esm-spec §4.3.2): the
                // one region sits at its coordinates over a zero fill from 1.
                let region = self
                    .ranges
                    .iter()
                    .map(|&(lo, hi)| [Int(lo), Int(hi)])
                    .collect();
                Expr::operator(ExpressionNode {
                    op: "makearray".into(),
                    regions: Some(vec![region]),
                    values: Some(vec![rhs.clone()]),
                    ..Default::default()
                })
            };
            return AlgebraicRule::Scalar {
                var: self.var,
                body: Arc::new(body),
                declared_shape: None,
                data_shaped: None,
            };
        }
        AlgebraicRule::ArrayLoop {
            var: self.var,
            output_idx_names: self.idx_names,
            output_ranges: self.ranges,
            body: Arc::new(self.body),
        }
    }
}

/// Extract an algebraic `faq(expr=index(var, idx...)) = faq(...)`
/// definition. Matches fixtures 02 and 04 where an algebraic variable is
/// defined through a faq whose body is just `index(v, i...)`.
pub(super) fn extract_algebraic_faq(lhs: &Expr, rhs: &Expr) -> Option<AlgebraicArrayop> {
    let Expr::Operator(node) = lhs else {
        return None;
    };
    if !is_faq_op(&node.op) {
        return None;
    }
    let body = node.expr.as_ref()?.as_ref();
    let idx_names = node.output_idx.clone()?;
    let ranges_map = node.ranges.clone()?;
    // Body must be index(var, idx...) with idx symbols matching idx_names in order.
    let Expr::Operator(inner) = body else {
        return None;
    };
    if inner.op != "index" {
        return None;
    }
    let var_name = match inner.args.first()? {
        Expr::Variable(v) => v.clone(),
        _ => return None,
    };
    // Indices must be exactly the output_idx names in order (v1 constraint).
    let idx_args: Vec<&Expr> = inner.args.iter().skip(1).collect();
    if idx_args.len() != idx_names.len() {
        return None;
    }
    for (a, want) in idx_args.iter().zip(idx_names.iter()) {
        match a {
            Expr::Variable(v) if v == want => {}
            _ => return None,
        }
    }
    let ranges: Vec<(i64, i64)> = idx_names
        .iter()
        .map(|n| {
            let r = ranges_map.get(n).and_then(|s| s.bounds()).unwrap_or([0, 0]);
            (r[0], r[1])
        })
        .collect();
    let rhs_body = match rhs {
        Expr::Operator(rnode) if is_faq_op(&rnode.op) => {
            if rnode.filter.is_some() || rnode.join.iter().flatten().any(|c| c.overlap.is_some()) {
                return None;
            }
            let outputs = rnode.output_idx.as_deref().unwrap_or_default();
            if let Some(rhs_ranges) = &rnode.ranges
                && rhs_ranges.keys().any(|sym| !outputs.contains(sym))
            {
                if !outputs.is_empty()
                    && (outputs != idx_names
                        || outputs
                            .iter()
                            .any(|sym| rhs_ranges.get(sym) != ranges_map.get(sym)))
                {
                    return None;
                }
                // The matched LHS frame already binds any output symbols.
                // Keep the scalar contraction at each cell the LHS assigns.
                let mut reduction = rnode.as_ref().clone();
                reduction.output_idx = Some(Vec::new());
                reduction
                    .ranges
                    .as_mut()?
                    .retain(|sym, _| !outputs.contains(sym));
                Expr::operator(reduction)
            } else {
                rnode.expr.as_ref().map(|b| b.as_ref().clone())?
            }
        }
        other => other.clone(),
    };
    Some(AlgebraicArrayop {
        var: var_name,
        idx_names,
        ranges,
        body: rhs_body,
    })
}

/// Shape inference: per state variable, infer its shape from every
/// `index(var, ...)` reference, `D(index(var, ...))` reference, and
/// `faq` over its elements. Returns a map var_name → shape (empty Vec
/// means scalar). Origins are assumed 1-based.
///
/// Two-pass design: LHS equations pin the authoritative state extent; RHS
/// index references (which may include stencil offsets like `i-1` or `i+1`)
/// are only used for variables not already shaped by the LHS. This prevents
/// neighbor references in PDE stencils from bloating the inferred shape.
pub(super) fn infer_shapes(
    state_vars: &[&String],
    equations: &[crate::types::Equation],
    ops: &Instances,
) -> Result<HashMap<String, Vec<usize>>, CompileError> {
    let mut memo = IndexBoundsMemo::new();
    let state_set: HashSet<&str> = state_vars.iter().map(|s| s.as_str()).collect();

    // Pass 1: LHS only — these are the authoritative (pinned) shapes.
    let mut per_var_min: HashMap<String, Vec<i64>> = HashMap::new();
    let mut per_var_max: HashMap<String, Vec<i64>> = HashMap::new();
    let mut seen_indexed: HashSet<String> = HashSet::new();
    let skip_none: HashSet<String> = HashSet::new();
    let no_loops: HashMap<String, (i64, i64)> = HashMap::new();
    {
        let mut walk = ShapeWalk {
            states: &state_set,
            per_var_min: &mut per_var_min,
            per_var_max: &mut per_var_max,
            seen_indexed: &mut seen_indexed,
            skip_shape_update: &skip_none,
            ops,
            memo: &mut memo,
        };
        for eq in equations {
            walk.walk(&eq.lhs, &no_loops);
        }
    }

    // Pass 2: RHS — skip variables already pinned by LHS to prevent stencil
    // offsets (e.g. index(u, i-1)) from expanding the state's extent.
    let lhs_pinned = seen_indexed.clone();
    {
        let mut walk = ShapeWalk {
            states: &state_set,
            per_var_min: &mut per_var_min,
            per_var_max: &mut per_var_max,
            seen_indexed: &mut seen_indexed,
            skip_shape_update: &lhs_pinned,
            ops,
            memo: &mut memo,
        };
        for eq in equations {
            walk.walk(&eq.rhs, &no_loops);
        }
    }

    let mut out: HashMap<String, Vec<usize>> = HashMap::new();
    for name in state_vars {
        let name_s = (*name).clone();
        if !seen_indexed.contains(&name_s) {
            out.insert(name_s, Vec::new());
            continue;
        }
        let mins = per_var_min.get(&name_s).cloned().unwrap_or_default();
        let maxes = per_var_max.get(&name_s).cloned().unwrap_or_default();
        if mins.len() != maxes.len() {
            return Err(CompileError::build_err(format!(
                "Inconsistent index rank for variable '{name_s}'"
            )));
        }
        let shape: Vec<usize> = mins
            .iter()
            .zip(maxes.iter())
            .map(|(lo, hi)| (hi - lo + 1).max(0) as usize)
            .collect();
        out.insert(name_s, shape);
    }
    Ok(out)
}

/// Size, from how the equations index it, every refreshed parameter whose
/// declared shape names an index set the registry cannot size, as
/// [`infer_state_shapes`] sizes a state from its uses when no declaration
/// does: each axis spans `[1, hi]`, `hi` the largest subscript any `index` of
/// it reaches. A parameter no equation indexes, or indexes at different
/// ranks, stays unsized.
///
/// The box is only what a compiled read is built against. The forcing load
/// checks the entry the buffer actually holds against it at run time and
/// faults on a different shape, so a wrong guess fails loudly rather than
/// reading the wrong cells.
fn infer_unsized_forcing_shapes(
    decls: &mut IndexMap<String, Option<Vec<usize>>>,
    equations: &[crate::types::Equation],
) {
    let unsized_: HashSet<&str> = decls
        .iter()
        .filter(|(_, s)| s.is_none())
        .map(|(n, _)| n.as_str())
        .collect();
    if unsized_.is_empty() {
        return;
    }
    let mut per_var_min: HashMap<String, Vec<i64>> = HashMap::new();
    let mut per_var_max: HashMap<String, Vec<i64>> = HashMap::new();
    let mut seen_indexed: HashSet<String> = HashSet::new();
    let skip_none: HashSet<String> = HashSet::new();
    let no_loops: HashMap<String, (i64, i64)> = HashMap::new();
    let mut ranks: HashMap<String, HashSet<usize>> = HashMap::new();
    {
        let mut memo = IndexBoundsMemo::new();
        let mut walk = ShapeWalk {
            states: &unsized_,
            per_var_min: &mut per_var_min,
            per_var_max: &mut per_var_max,
            seen_indexed: &mut seen_indexed,
            skip_shape_update: &skip_none,
            ops: Instances::empty(),
            memo: &mut memo,
        };
        for eq in equations {
            walk.walk(&eq.lhs, &no_loops);
            walk.walk(&eq.rhs, &no_loops);
        }
    }
    for eq in equations {
        for e in [&eq.lhs, &eq.rhs] {
            index_ranks(e, &unsized_, &mut ranks);
        }
    }
    for (name, shape) in decls.iter_mut() {
        if shape.is_some() || ranks.get(name).is_none_or(|r| r.len() != 1) {
            continue;
        }
        let Some(maxes) = per_var_max.get(name) else {
            continue;
        };
        if maxes.iter().all(|&hi| hi >= 1) {
            *shape = Some(maxes.iter().map(|&hi| hi as usize).collect());
        }
    }
}

/// The subscript counts every `index` of a name in `names` uses.
fn index_ranks(expr: &Expr, names: &HashSet<&str>, out: &mut HashMap<String, HashSet<usize>>) {
    let Expr::Operator(node) = expr else {
        return;
    };
    if node.op == "index"
        && let Some(Expr::Variable(var)) = node.args.first()
        && names.contains(var.as_str())
    {
        out.entry(var.clone())
            .or_default()
            .insert(node.args.len() - 1);
    }
    node.for_each_child(&mut |child| index_ranks(child, names, out));
}

/// Accumulator state for [`infer_shapes`]'s expression walk, so the recursion
/// threads one context reference instead of five parallel parameters.
/// `skip_shape_update` lists variables whose shapes are already pinned (by a
/// prior LHS pass); their bounds are not updated, though they are still
/// marked as seen.
pub(super) struct ShapeWalk<'a> {
    states: &'a HashSet<&'a str>,
    per_var_min: &'a mut HashMap<String, Vec<i64>>,
    per_var_max: &'a mut HashMap<String, Vec<i64>>,
    seen_indexed: &'a mut HashSet<String>,
    skip_shape_update: &'a HashSet<String>,
    /// The operator instances the references walked name.
    ops: &'a Instances,
    /// Each instance body's index bounds per parameter, by instance and the
    /// bounds its parameters take as subscripts ([`IndexBoundsMemo`]).
    memo: &'a mut IndexBoundsMemo,
}

/// What [`ShapeWalk`] learns from one instance body, analysed once per
/// instance and per the bounds its parameters take as subscripts: for each
/// parameter indexed in the body, the lowest and highest subscript of each
/// axis, and the parameters indexed at all.
type ParamIndexBounds = (
    HashMap<String, Vec<i64>>,
    HashMap<String, Vec<i64>>,
    HashSet<String>,
);

/// [`ParamIndexBounds`] per (instance address, parameter subscript bounds).
pub(super) type IndexBoundsMemo = HashMap<(usize, Vec<(i64, i64)>), Rc<ParamIndexBounds>>;

impl ShapeWalk<'_> {
    /// The index bounds an operator reference's body gives the variables its
    /// bindings name (esm-spec §9.6.4): the body is analysed once per
    /// instance and per the bounds its parameters take as subscripts, with
    /// each parameter standing for its binding, and a parameter's bounds
    /// are merged into the state its binding names.
    fn reference(&mut self, node: &ExpressionNode, loop_ranges: &HashMap<String, (i64, i64)>) {
        let Some(r) = crate::operator_refs::reference_node(node) else {
            return;
        };
        let Ok(inst) = self.ops.instance(&r) else {
            return;
        };
        let mut key = Vec::with_capacity(inst.definition.params.len());
        let mut param_ranges: HashMap<String, (i64, i64)> = HashMap::new();
        for p in &inst.definition.params {
            let rg = r
                .binding(p)
                .map(|b| evaluate_index_range(b, loop_ranges))
                .unwrap_or((0, 0));
            key.push(rg);
            param_ranges.insert(p.clone(), rg);
        }
        let key = (std::sync::Arc::as_ptr(&inst) as usize, key);
        let summary = match self.memo.get(&key) {
            Some(s) => Rc::clone(s),
            None => {
                let params: HashSet<&str> =
                    inst.definition.params.iter().map(String::as_str).collect();
                let (mut mn, mut mx, mut seen) = Default::default();
                let none = HashSet::new();
                {
                    let mut w = ShapeWalk {
                        states: &params,
                        per_var_min: &mut mn,
                        per_var_max: &mut mx,
                        seen_indexed: &mut seen,
                        skip_shape_update: &none,
                        ops: self.ops,
                        memo: &mut *self.memo,
                    };
                    w.walk(&inst.body, &param_ranges);
                }
                let s = Rc::new((mn, mx, seen));
                self.memo.insert(key, Rc::clone(&s));
                s
            }
        };
        let (mn, mx, seen) = &*summary;
        for p in seen {
            let Some(Expr::Variable(var)) = r.binding(p) else {
                continue;
            };
            if !self.states.contains(var.as_str()) {
                continue;
            }
            self.seen_indexed.insert(var.clone());
            if self.skip_shape_update.contains(var) {
                continue;
            }
            let (Some(lo), Some(hi)) = (mn.get(p), mx.get(p)) else {
                continue;
            };
            let cur_min = self.per_var_min.entry(var.clone()).or_default();
            if cur_min.len() < lo.len() {
                cur_min.resize(lo.len(), i64::MAX);
            }
            for (d, v) in lo.iter().enumerate() {
                cur_min[d] = cur_min[d].min(*v);
            }
            let cur_max = self.per_var_max.entry(var.clone()).or_default();
            if cur_max.len() < hi.len() {
                cur_max.resize(hi.len(), i64::MIN);
            }
            for (d, v) in hi.iter().enumerate() {
                cur_max[d] = cur_max[d].max(*v);
            }
        }
    }

    /// Walk an expression tree collecting per-variable index bounds for shape
    /// inference. `loop_ranges` carries the concrete bounds of the enclosing
    /// aggregate loop symbols.
    fn walk(&mut self, expr: &Expr, loop_ranges: &HashMap<String, (i64, i64)>) {
        let Expr::Operator(node) = expr else {
            return;
        };
        if node.op == crate::operator_refs::APPLY_OP {
            self.reference(node, loop_ranges);
        }
        if node.op == "index"
            && let Some(Expr::Variable(var)) = node.args.first()
            && self.states.contains(var.as_str())
        {
            self.seen_indexed.insert(var.clone());
            if !self.skip_shape_update.contains(var) {
                let mut dim_min: Vec<i64> = Vec::new();
                let mut dim_max: Vec<i64> = Vec::new();
                for idx_expr in node.args.iter().skip(1) {
                    let (lo, hi) = evaluate_index_range(idx_expr, loop_ranges);
                    dim_min.push(lo);
                    dim_max.push(hi);
                }
                let cur_min = self.per_var_min.entry(var.clone()).or_default();
                let cur_max = self.per_var_max.entry(var.clone()).or_default();
                if cur_min.len() < dim_min.len() {
                    cur_min.resize(dim_min.len(), i64::MAX);
                }
                if cur_max.len() < dim_max.len() {
                    cur_max.resize(dim_max.len(), i64::MIN);
                }
                for (d, v) in dim_min.iter().enumerate() {
                    cur_min[d] = cur_min[d].min(*v);
                }
                for (d, v) in dim_max.iter().enumerate() {
                    cur_max[d] = cur_max[d].max(*v);
                }
            }
        }
        if is_faq_op(&node.op) {
            // Build loop range map from the faq's ranges. Ranges have
            // already been resolved to concrete intervals (RFC §5.2) by
            // `resolve_aggregate_ranges` at the top of `from_model`.
            let mut inner = loop_ranges.clone();
            if let Some(ranges) = &node.ranges {
                for (k, v) in ranges {
                    if let Some(b) = v.bounds() {
                        inner.insert(k.clone(), (b[0], b[1]));
                    }
                }
            }
            node.for_each_child(&mut |child| self.walk(child, &inner));
            return;
        }
        node.for_each_child(&mut |child| self.walk(child, loop_ranges));
    }
}

#[cfg(test)]
mod subsystem_ragged_and_inspection_tests {
    //! Subsystem mounting (esm-spec §4.6), ragged keyed-factor scope
    //! resolution (RFC §5.4; the Julia tree_walk `_factor_scope` mirror), and
    //! the [`BuildInspection`] observability surface — the Rust twins of the
    //! Julia `build_inspection_test.jl` cases (exact-rational overlap weights
    //! through the inspection surface; a 2-cell ragged CSR miniature end to
    //! end; build byte-identical with/without a sink).
    use super::*;
    use crate::simulate::{Alg, SolveOptions};
    use serde_json::json;

    #[test]
    fn compile_keeps_references_to_array_literals_in_model_and_instances() {
        let file = crate::load_string(&json!({
            "esm": "2.6.0",
            "metadata": {"name": "TableReferences"},
            "index_sets": {"k": {"kind": "interval", "size": 2}},
            "models": {"M": {
                "variables": {"a": {"type": "unknown", "shape": ["k"]}},
                "operators": {
                    "table": {"params": [], "body": {"op": "const", "args": [], "value": [1, 2]}},
                    "alias": {"params": [], "body": {"op": "apply_operator", "args": [],
                        "name": "table", "bindings": {}}}
                },
                "equations": [{"lhs": "a", "rhs": {"op": "apply_operator", "args": [],
                    "name": "alias", "bindings": {}}}]
            }}
        }).to_string()).unwrap();
        let flat = crate::flatten(&file).unwrap();
        let model = model_from_flattened(&flat);
        let resolved = resolve_for_compile(
            model,
            &mut [],
            HashMap::new(),
            &ShapeTable::default(),
            &HashSet::new(),
            BuildTimeData::default(),
            crate::RuntimeArrayParameters::None,
            flat.operators(),
        )
        .unwrap();
        let bodies = observed_bodies(&resolved.model);
        let Expr::Operator(call) = &bodies["M.a"] else {
            panic!("expected a reference");
        };
        assert_eq!(call.op, "apply_operator");
        let instance = resolved.ops.instance_of_node(call).unwrap();
        let Expr::Operator(nested) = &instance.body else {
            panic!("expected a nested reference");
        };
        assert_eq!(nested.op, "apply_operator");
        let registry = resolved.ops.registry();
        let alias = registry
            .const_array_literal(call.name.as_deref().unwrap())
            .unwrap();
        let table = registry
            .const_array_literal(nested.name.as_deref().unwrap())
            .unwrap();
        assert!(Arc::ptr_eq(&alias, &table));

        let elementwise = Expr::operator(ExpressionNode {
            op: "+".into(),
            args: vec![bodies["M.a"].clone(), Expr::Integer(3)],
            ..Default::default()
        });
        let plan = super::super::index_cell::ElementwiseCell::plan(
            &elementwise,
            1,
            &|_| None,
            Some(registry),
        )
        .expect("a referenced literal has the same cell projection as an inline literal");
        assert_eq!(plan.extents(), &[2]);
        let Expr::Operator(sum) = plan.select(&[2]) else {
            panic!("expected a projected sum");
        };
        let Expr::Operator(index) = &sum.args[0] else {
            panic!("expected a gather of the reference");
        };
        assert_eq!(index.op, "index");
        assert_eq!(index.args[0], bodies["M.a"]);
        assert_eq!(index.args[1], Expr::Integer(2));
    }

    /// Typed load for inline test documents. The esm-schema pins `subsystems`
    /// entries to `{ "ref": … }` on disk (the official loader inlines the
    /// referenced file AFTER validation), so an inline-subsystem test document
    /// deserializes through serde directly — exactly the post-resolution shape
    /// the loader hands the simulator.
    fn typed(doc: serde_json::Value) -> EsmFile {
        serde_json::from_value(doc).expect("test document deserializes")
    }

    /// A EsmProblem with build observability switched on at CONSTRUCTION — the
    /// seam that replaced threading a `&mut BuildInspection` through the run.
    fn inspecting_problem(file: &EsmFile) -> crate::problem::EsmProblem {
        crate::problem::esm_problem(
            file,
            (0.0, 1.0),
            crate::problem::ProblemOptions {
                inspect: true,
                rhs: crate::problem::Rhs::Always,
                // These documents carry a RAGGED contraction bound, which the
                // tape cannot lower, so `native` refuses them by NAME (API_SPEC
                // §5.8). What they pin is the ragged/overlap arithmetic and
                // the inspection sink, which is the reference evaluator's
                // answer to give.
                compiler: Some(crate::problem::Compiler::Interpreter),
                ..Default::default()
            },
        )
        .expect("builds")
    }

    /// One `Model`, from the post-resolution JSON shape the loader hands the
    /// simulator (a `subsystems` entry already inlined).
    fn model(doc: serde_json::Value) -> Model {
        serde_json::from_value(doc).expect("test model deserializes")
    }

    /// `m` built alone as the build pipeline builds a model: flattened as the
    /// one model `M`, its names shown model-locally.
    fn mounted(m: Model) -> Model {
        let doc = crate::EsmFile {
            models: Some(indexmap::IndexMap::from([("M".to_string(), m)])),
            ..Default::default()
        };
        let flat = crate::flatten::flatten(&doc).expect("flattens");
        let mut out = model_from_flattened(&flat);
        super::normalize::unqualify(&mut out, "M");
        out
    }

    /// The aggregate RHS of the mounted equation defining `lhs`.
    fn agg_defining<'a>(m: &'a Model, lhs: &str) -> &'a ExpressionNode {
        let eq = m
            .equations
            .iter()
            .find(|e| matches!(&e.lhs, Expr::Variable(v) if v == lhs))
            .unwrap_or_else(|| panic!("no equation defines {lhs}"));
        match &eq.rhs {
            Expr::Operator(n) => n,
            other => panic!("{lhs} is not defined by an operator node: {other:?}"),
        }
    }

    /// A leaf with a `join` on two DATA COLUMNS, mounted under `Leaf`.
    /// `join_on` is the clause's `on` list, so a test can shadow a name.
    fn host_mounting_a_join_leaf(join_on: serde_json::Value) -> Model {
        model(json!({
            "variables": { "doubled": { "type": "unknown" } },
            "equations": [
                { "lhs": "doubled", "rhs": { "op": "*", "args": [2.0, "Leaf.matched"] } }
            ],
            "subsystems": { "Leaf": {
                "variables": {
                    "left_key": { "type": "unknown", "shape": ["leaf_left"] },
                    "right_key": { "type": "unknown", "shape": ["leaf_right"] },
                    "matched": { "type": "unknown" }
                },
                "equations": [
                    { "lhs": "left_key", "rhs": { "op": "const", "args": [], "value": [7, 9, 4] } },
                    { "lhs": "right_key", "rhs": { "op": "const", "args": [], "value": [7, 9] } },
                    { "lhs": "matched",
                      "rhs": { "op": "faq", "args": [], "semiring": "sum_product",
                               "output_idx": [],
                               "ranges": { "l": { "from": "leaf_left" },
                                           "r": { "from": "leaf_right" } },
                               "join": [ { "on": join_on } ],
                               "expr": 1.0 } }
                ]
            }}
        }))
    }

    /// A `join.on` key column is a variable reference encoded as a STRING on
    /// the aggregate node (CONFORMANCE_SPEC §5.5.6), not an `Expr` child, so
    /// the mount's `map_children` walker never saw it: the leaf's variables
    /// became `Leaf.left_key` / `Leaf.right_key` while the join went on naming
    /// the bare originals, and the build died with "join key column 'left_key'
    /// does not resolve to a loop index of this aggregate". The names a node
    /// spells two ways must agree after the mount.
    #[test]
    fn mounting_carries_a_leafs_join_on_key_columns() {
        let m = mounted(host_mounting_a_join_leaf(json!([[
            "left_key",
            "right_key"
        ]])));

        let node = agg_defining(&m, "Leaf.matched");
        let on = &node.join.as_ref().expect("join survives the mount")[0].on;
        assert_eq!(
            on,
            &vec![["Leaf.left_key".to_string(), "Leaf.right_key".to_string()]],
            "both key columns follow the variables they name"
        );
        assert!(
            m.variables.contains_key("Leaf.left_key"),
            "the variables the join now names are the mounted ones"
        );
    }

    /// The binder gate, per NAME. A leaf that declares a variable named like
    /// one of its own loop symbols is legal (esm-spec §4.3.1), and an `on`
    /// column naming that symbol resolves against the node's `ranges`
    /// (`join.rs::resolve_side`) — so prefixing it would make it resolve to
    /// nothing. The shadowed name stays bare while its SIBLING in the same
    /// clause is still rewritten, which is what makes this a per-name rule and
    /// not a per-node one.
    #[test]
    fn mounting_leaves_a_shadowed_loop_symbol_alone() {
        let mut m = host_mounting_a_join_leaf(json!([["l", "right_key"]]));
        let leaf = m.subsystems.as_mut().expect("subsystems")["Leaf"]
            .as_inline_mut()
            .expect("an inline leaf");
        leaf.variables.insert(
            "l".to_string(),
            serde_json::from_value(json!({ "type": "unknown", "shape": ["leaf_left"] }))
                .expect("variable"),
        );
        leaf.equations.push(
            serde_json::from_value(
                json!({ "lhs": "l", "rhs": { "op": "const", "args": [], "value": [1, 2, 3] } }),
            )
            .expect("equation"),
        );
        let m = mounted(m);

        let node = agg_defining(&m, "Leaf.matched");
        let on = &node.join.as_ref().expect("join survives the mount")[0].on;
        assert_eq!(
            on,
            &vec![["l".to_string(), "Leaf.right_key".to_string()]],
            "the shadowed loop symbol stays bare; its sibling still follows the registry"
        );
    }

    /// The same rule for the SPATIAL gate: an `overlap` clause's
    /// `src_env`/`tgt_env` name const-array envelope factors, which the
    /// broad phase resolves against the same registry the mount rewrote
    /// (`broad_phase::envelope_vectors`). Its `sym_src`/`sym_tgt` are range
    /// symbols the node binds and are left alone — they are not references.
    #[test]
    fn mounting_carries_overlap_envelope_factors() {
        let m = model(json!({
            "variables": { "out": { "type": "unknown" } },
            "equations": [ { "lhs": "out", "rhs": "Geo.hits" } ],
            "subsystems": { "Geo": {
                "variables": {
                    "X": { "type": "unknown", "shape": ["pts"] },
                    "W": { "type": "unknown", "shape": ["cells"] },
                    "hits": { "type": "unknown" }
                },
                "equations": [
                    { "lhs": "X", "rhs": { "op": "const", "args": [], "value": [1.0, 3.0] } },
                    { "lhs": "W", "rhs": { "op": "const", "args": [], "value": [0.0, 2.0] } },
                    { "lhs": "hits",
                      "rhs": { "op": "faq", "args": [], "semiring": "sum_product",
                               "output_idx": [],
                               "ranges": { "p": { "from": "pts" }, "c": { "from": "cells" } },
                               "join": [ { "overlap": { "src_env": ["X"], "tgt_env": ["W"] } } ],
                               "expr": 1.0 } }
                ]
            }}
        }));
        let m = mounted(m);

        let node = agg_defining(&m, "Geo.hits");
        let ov = node.join.as_ref().expect("join survives")[0]
            .overlap
            .as_ref()
            .expect("overlap survives");
        assert_eq!(ov.src_env, vec!["Geo.X".to_string()]);
        assert_eq!(ov.tgt_env, vec!["Geo.W".to_string()]);
    }

    /// A nested subsystem that repeats its parent's name: inside `s`, the
    /// local `b` and the nested `s.b` are two variables, and mounting `s`
    /// must prefix each exactly once. Renaming one name at a time would turn
    /// the local `b` into `s.b` and then rename it again with the nested one.
    #[test]
    fn mounting_a_nested_subsystem_that_repeats_its_parents_name() {
        let m = model(json!({
            "variables": { "out": { "type": "unknown" } },
            "equations": [ { "lhs": "out", "rhs": "s.b" } ],
            "subsystems": { "s": {
                "variables": { "b": { "type": "unknown" } },
                "equations": [ { "lhs": "b", "rhs": { "op": "*", "args": [3, "s.b"] } } ],
                "subsystems": { "s": {
                    "variables": { "b": { "type": "unknown" } },
                    "equations": [ { "lhs": "b", "rhs": 2 } ]
                }}
            }}
        }));
        let m = mounted(m);

        let eqs: Vec<serde_json::Value> =
            m.equations.iter().map(|e| json!([e.lhs, e.rhs])).collect();
        assert!(
            eqs.contains(&json!(["s.b", { "op": "*", "args": [3, "s.s.b"] }])),
            "the parent subsystem's own `b` is `s.b` and reads the nested `s.s.b`: {eqs:?}"
        );
        assert!(
            eqs.contains(&json!(["s.s.b", 2])),
            "the nested `b` is `s.s.b`: {eqs:?}"
        );
    }

    /// Inlining a region value renames all of its output symbols at once, so
    /// a symbol renamed onto a name another output symbol carries is not
    /// renamed a second time.
    #[test]
    fn inlining_a_region_value_swaps_its_output_symbols() {
        let node: ExpressionNode = serde_json::from_value(json!({
            "op": "makearray", "args": [],
            "regions": [[[1, 3], [1, 2]]],
            "values": [{ "op": "faq", "args": [], "output_idx": ["i", "j"],
                         "ranges": { "i": [1, 3], "j": [1, 2] },
                         "expr": { "op": "index", "args": ["u", "i", "j"] } }]
        }))
        .expect("node parses");
        let out = inline_region_aggregates(&node, &["j".to_string(), "i".to_string()]);
        assert_eq!(
            json!(out.values.expect("values")[0]),
            json!({ "op": "index", "args": ["u", "j", "i"] })
        );
    }

    fn erk_opts() -> SolveOptions {
        SolveOptions {
            alg: Alg::Erk,
            reltol: Some(1e-10),
            abstol: Some(1e-12),
            saveat: Some(vec![1.0]),
            ..Default::default()
        }
    }

    /// A 2-cell ragged CSR miniature: a `mesh` subsystem ships the const
    /// factors (per-cell edge counts, the padded edge-membership table, and
    /// per-edge weights), the parent re-exposes the offsets/values factors as
    /// bare-name aliases (the MPAS keyed-factor wiring contract), and an
    /// observed contracts over the ragged `edges_of_cell` set. Expected
    /// per-cell sums are exact small integers, NONZERO — so an empty ragged
    /// contraction (a silently unresolved offsets factor) cannot pass.
    fn ragged_miniature_doc() -> serde_json::Value {
        json!({
            "esm": "2.0.0",
            "metadata": {"name": "ragged_subsystem_miniature"},
            "index_sets": {
                "cells": {"kind": "interval", "size": 2},
                "edges": {"kind": "interval", "size": 3},
                "maxEdges": {"kind": "interval", "size": 3},
                "edges_of_cell": {"kind": "ragged", "of": ["cells"],
                                   "offsets": "nEdgesOnCell",
                                   "values": "edgesOnCell"}
            },
            "models": {"M": {
                "subsystems": {"mesh": {
                    "variables": {
                        "nEdgesOnCell": {"type": "unknown", "shape": ["cells"]},
                        "edgesOnCell": {"type": "unknown", "shape": ["cells", "maxEdges"]},
                        "w": {"type": "unknown", "shape": ["edges"]}
                    },
                    "equations": [
                {"lhs": "nEdgesOnCell", "rhs": {"op": "const", "value": [2, 3], "args": []}},
                {"lhs": "edgesOnCell", "rhs": {"op": "const", "value": [[1, 2, 0], [1, 2, 3]], "args": []}},
                {"lhs": "w", "rhs": {"op": "const", "value": [10.0, 20.0, 30.0], "args": []}}]
                }},
                "variables": {
                    "u": {"type": "unknown", "units": "1", "shape": ["cells"]},
                    "nEdgesOnCell": {"type": "unknown", "shape": ["cells"]},
                    "edgesOnCell": {"type": "unknown", "shape": ["cells", "maxEdges"]},
                    "s": {"type": "unknown", "shape": ["cells"]}
                },
                "equations": [
                {"lhs": "nEdgesOnCell", "rhs": "mesh.nEdgesOnCell"},
                {"lhs": "edgesOnCell", "rhs": "mesh.edgesOnCell"},
                {"lhs": "s", "rhs": {
                        "op": "faq", "args": ["edgesOnCell", "mesh.w"],
                        "output_idx": ["i"], "semiring": "sum_product",
                        "ranges": {"i": {"from": "cells"},
                                    "k": {"from": "edges_of_cell", "of": ["i"]}},
                        "expr": {"op": "index", "args": ["mesh.w",
                                 {"op": "index", "args": ["edgesOnCell", "i", "k"]}]}
                    }},
                    {"lhs": {"op": "ic", "args": ["u"]}, "rhs": 0.0},
                    {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "s"}
                ]
            }}
        })
    }

    /// End to end: subsystem consts mount under `mesh.*`, the bare-alias
    /// observeds materialize from them, the ragged offsets factor resolves in
    /// the model scope, and the CSR contraction yields the exact nonzero
    /// per-cell sums s = [10+20, 10+20+30] — both in the integrated state
    /// (u(1) = s from a zero ic) and, exactly, in the inspection's
    /// materialized setup arrays.
    #[test]
    fn ragged_csr_miniature_through_subsystem_and_aliases() {
        let file = typed(ragged_miniature_doc());
        let prob = inspecting_problem(&file);
        let sol = crate::problem::solve(&prob, &erk_opts()).expect("solves");
        let insp = prob.take_inspection();
        let ti = sol.time.len() - 1;
        let cells = crate::inline_tests::state_cells(&sol.state_variable_names, "u", "M");
        assert_eq!(cells.len(), 2);
        let u1: Vec<f64> = cells.iter().map(|(_, row)| sol.state[*row][ti]).collect();
        assert!((u1[0] - 30.0).abs() < 1e-8, "u[1](1) = {} != 30", u1[0]);
        assert!((u1[1] - 60.0).abs() < 1e-8, "u[2](1) = {} != 60", u1[1]);
        // The state-free rule output is captured EXACTLY at build.
        let s = insp.setup_arrays.get("M.s").expect("s captured");
        assert_eq!(s.shape(), [2]);
        assert_eq!(s[IxDyn(&[0])], 30.0);
        assert_eq!(s[IxDyn(&[1])], 60.0);
        // Mounted const factors and their aliases are captured too.
        for name in [
            "M.mesh.nEdgesOnCell",
            "M.mesh.edgesOnCell",
            "M.mesh.w",
            "M.nEdgesOnCell",
            "M.edgesOnCell",
        ] {
            assert!(insp.setup_arrays.contains_key(name), "missing '{name}'");
        }
        assert_eq!(
            insp.setup_arrays["M.nEdgesOnCell"],
            insp.setup_arrays["M.mesh.nEdgesOnCell"]
        );
        assert!(insp.observed_exprs.contains_key("M.s"));
    }

    /// Filling the inspection never changes the run: the trajectory is
    /// bit-identical with and without a sink.
    #[test]
    fn inspection_does_not_change_the_run() {
        let file = typed(ragged_miniature_doc());
        let plain = crate::problem::esm_problem(
            &file,
            (0.0, 1.0),
            crate::problem::ProblemOptions {
                p: HashMap::new().clone(),
                u0: HashMap::new().clone(),
                rhs: crate::problem::Rhs::Always,
                // As `inspecting_problem`: this document's contraction bound
                // is RAGGED, which the tape cannot size, so `native` refuses
                // it by NAME (API_SPEC §5.8).
                compiler: Some(crate::problem::Compiler::Interpreter),
                ..Default::default()
            },
        )
        .and_then(|prob| crate::problem::solve(&prob, &erk_opts()))
        .expect("simulates");
        let prob = inspecting_problem(&file);
        let inspected = crate::problem::solve(&prob, &erk_opts()).expect("solves");
        let insp = prob.take_inspection();
        assert_eq!(plain.time, inspected.time);
        assert_eq!(plain.state, inspected.state);
        assert_eq!(plain.state_variable_names, inspected.state_variable_names);
        assert!(!insp.setup_arrays.is_empty());
    }

    fn ragged_registry(offsets: &str, values: &str) -> HashMap<String, IndexSet> {
        HashMap::from([(
            "edges_of_cell".to_string(),
            IndexSet {
                kind: "ragged".to_string(),
                size: None,
                records: None,
                members: None,
                from_faq: None,
                member_factor: None,
                of: Some(vec!["cells".to_string()]),
                offsets: Some(offsets.to_string()),
                values: Some(values.to_string()),
            },
        )])
    }

    fn obs_var() -> ModelVariable {
        serde_json::from_value(json!({"type": "unknown"})).expect("variable parses")
    }

    /// `_factor_scope` semantics: an exact-name variable wins (registry
    /// untouched); with no exact name, the unique dot-suffix match at the
    /// SHALLOWEST namespace depth is substituted — for BOTH the offsets and
    /// values factors.
    #[test]
    fn factor_scope_exact_name_wins_and_shallowest_suffix_resolves() {
        // Exact name in scope: keep as authored.
        let mut reg = ragged_registry("nEdgesOnCell", "edgesOnCell");
        let vars: IndexMap<String, ModelVariable> = [
            ("nEdgesOnCell", obs_var()),
            ("mesh.nEdgesOnCell", obs_var()),
            ("edgesOnCell", obs_var()),
            ("mesh.edgesOnCell", obs_var()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        apply_ragged_factor_scope(&mut reg, &vars).expect("resolves");
        assert_eq!(
            reg["edges_of_cell"].offsets.as_deref(),
            Some("nEdgesOnCell")
        );
        assert_eq!(reg["edges_of_cell"].values.as_deref(), Some("edgesOnCell"));

        // No exact name: the depth-1 alias beats the depth-2 mounted const.
        let mut reg = ragged_registry("nEdgesOnCell", "edgesOnCell");
        let vars: IndexMap<String, ModelVariable> = [
            ("Div.nEdgesOnCell", obs_var()),
            ("Div.mesh.nEdgesOnCell", obs_var()),
            ("Div.edgesOnCell", obs_var()),
            ("Div.mesh.edgesOnCell", obs_var()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        apply_ragged_factor_scope(&mut reg, &vars).expect("resolves");
        assert_eq!(
            reg["edges_of_cell"].offsets.as_deref(),
            Some("Div.nEdgesOnCell")
        );
        assert_eq!(
            reg["edges_of_cell"].values.as_deref(),
            Some("Div.edgesOnCell")
        );

        // No candidate at all: left bare (the existing unbound-name behavior
        // surfaces downstream).
        let mut reg = ragged_registry("nowhere", "edgesOnCell");
        let vars: IndexMap<String, ModelVariable> = [("Div.edgesOnCell", obs_var())]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        apply_ragged_factor_scope(&mut reg, &vars).expect("resolves");
        assert_eq!(reg["edges_of_cell"].offsets.as_deref(), Some("nowhere"));
    }

    /// Two dot-suffix candidates at the same (shallowest) depth are a HARD
    /// ERROR — never a silent pick or an empty contraction.
    #[test]
    fn factor_scope_ambiguity_is_a_hard_error() {
        let mut reg = ragged_registry("nEdgesOnCell", "edgesOnCell");
        let vars: IndexMap<String, ModelVariable> = [
            ("A.nEdgesOnCell", obs_var()),
            ("B.nEdgesOnCell", obs_var()),
            ("A.edgesOnCell", obs_var()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let err = apply_ragged_factor_scope(&mut reg, &vars).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("ambiguous"), "unexpected error: {msg}");
        assert!(msg.contains("A.nEdgesOnCell") && msg.contains("B.nEdgesOnCell"));
    }

    /// The conservative-overlap exact rationals through the inspection
    /// surface: two unit source squares tiling one 2x1 target rectangle. The
    /// per-pair overlap areas (given here as data), the filtered row-sum, and
    /// the normalized weights are the library-shaped aggregates of the ESD
    /// fixture (sliver filter `> atol`), and every captured value is
    /// BIT-EXACT: A_ij = [1, 1], A_j = [2], W = [1/2, 1/2].
    #[test]
    fn exact_rational_overlap_weights_through_inspection() {
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "inspect_overlap"},
            "index_sets": {
                "src_cells": {"kind": "interval", "size": 2},
                "tgt_cells": {"kind": "interval", "size": 1}
            },
            "models": {"R": {
                "variables": {
                    "q": {"type": "unknown", "units": "1", "shape": ["tgt_cells"],
                          "default": 0.0},
                    "atol": {"type": "parameter", "units": "1", "default": 1e-12},
                    "A_ij": {"type": "unknown"},
                    "A_j": {"type": "unknown"},
                    "W_ij": {"type": "unknown"}
                },
                "equations": [
                {"lhs": "A_ij", "rhs": {"op": "const", "args": [], "value": [[1.0], [1.0]]}},
                {"lhs": "A_j", "rhs": {
                        "op": "faq", "args": ["A_ij"],
                        "output_idx": ["j"], "semiring": "sum_product",
                        "ranges": {"i": {"from": "src_cells"}, "j": {"from": "tgt_cells"}},
                        "filter": {"op": ">", "args": [
                            {"op": "index", "args": ["A_ij", "i", "j"]}, "atol"]},
                        "expr": {"op": "index", "args": ["A_ij", "i", "j"]}}},
                {"lhs": "W_ij", "rhs": {
                        "op": "faq", "args": ["A_ij", "A_j"],
                        "output_idx": ["i", "j"], "semiring": "sum_product",
                        "ranges": {"i": {"from": "src_cells"}, "j": {"from": "tgt_cells"}},
                        "filter": {"op": ">", "args": [
                            {"op": "index", "args": ["A_ij", "i", "j"]}, "atol"]},
                        "expr": {"op": "/", "args": [
                            {"op": "index", "args": ["A_ij", "i", "j"]},
                            {"op": "index", "args": ["A_j", "j"]}]}}},
                    {"lhs": {"op": "D", "args": ["q"], "wrt": "t"}, "rhs": 0.0}
                ]
            }}
        });
        let file = typed(doc);
        let prob = inspecting_problem(&file);
        crate::problem::solve(&prob, &erk_opts()).expect("solves");
        let insp = prob.take_inspection();
        let a_ij = insp.setup_arrays.get("R.A_ij").expect("A_ij captured");
        assert_eq!(a_ij.shape(), [2, 1]);
        assert_eq!(a_ij[IxDyn(&[0, 0])], 1.0);
        assert_eq!(a_ij[IxDyn(&[1, 0])], 1.0);
        let a_j = insp.setup_arrays.get("R.A_j").expect("A_j captured");
        assert_eq!(a_j.shape(), [1]);
        assert_eq!(a_j[IxDyn(&[0])], 2.0);
        let w_ij = insp.setup_arrays.get("R.W_ij").expect("W_ij captured");
        assert_eq!(w_ij.shape(), [2, 1]);
        assert_eq!(w_ij[IxDyn(&[0, 0])], 0.5);
        assert_eq!(w_ij[IxDyn(&[1, 0])], 0.5);
    }

    /// esm-spec §4.6: `M.x` inside model `M` is the fully qualified spelling of
    /// the local `x`, and the single-model array build brings it back to the
    /// local one before compiling. The rewrite is capture-aware in BOTH
    /// directions: a node that BINDS the local name as a loop symbol keeps the
    /// qualified spelling, so `M.i` under `aggregate(i from x; …)` never
    /// silently becomes the loop index.
    #[test]
    fn self_qualified_rewrite_does_not_capture_a_bound_local_name() {
        let m = model(json!({
            "variables": {
                "i": {"type": "parameter", "units": "1", "default": 3.0},
                "u": {"type": "unknown", "units": "1", "shape": ["x"]},
                "z": {"type": "unknown", "units": "1"}
            },
            "equations": [
                // Free: rewritten to the local `i`.
                {"lhs": "z", "rhs": "M.i"},
                // Bound by the enclosing aggregate's own `i`: left alone.
                {"lhs": "u", "rhs": {
                    "op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": {"from": "x"}},
                    "expr": {"op": "*", "args": ["M.i", "i"]}}}
            ]
        }));
        let out = mounted(m);
        assert!(matches!(&out.equations[0].rhs, Expr::Variable(v) if v == "i"));
        let Expr::Operator(node) = &out.equations[1].rhs else {
            panic!("expected the aggregate");
        };
        let body = node.expr.as_deref().expect("aggregate body");
        let Expr::Operator(mul) = body else {
            panic!("expected the product");
        };
        assert!(
            matches!(&mul.args[0], Expr::Variable(v) if v == "M.i"),
            "a node binding `i` must keep the qualified spelling, got {:?}",
            mul.args[0]
        );
    }

    /// esm-spec §4.6: a self-qualified reference authored INSIDE a subsystem
    /// body — `M.B.y` in `M.A`'s equation, `M.k` two levels down — names the
    /// same variable as the mounted spelling, and resolves on the single-model
    /// route like one in the parent's own equations. Each tendency reads a
    /// value no other rule supplies, so an unresolved name cannot hide.
    #[test]
    fn self_qualified_references_inside_subsystem_bodies_resolve() {
        let file = typed(json!({
            "esm": "2.0.0",
            "metadata": {"name": "nested_self_refs"},
            "models": {"M": {
                "variables": {"k": {"type": "parameter", "units": "1", "default": 2.0}},
                "equations": [],
                "subsystems": {
                    "A": {
                        "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
                        "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                                       "rhs": {"op": "*", "args": ["M.k", "M.B.C.z"]}}],
                        "subsystems": {"C": {
                            "variables": {"z": {"type": "unknown", "units": "1", "default": 3.0}},
                            "equations": [{"lhs": {"op": "D", "args": ["z"], "wrt": "t"},
                                           "rhs": {"op": "-", "args": ["M.A.x"]}}]
                        }}
                    },
                    "B": {
                        "variables": {},
                        "equations": [],
                        "subsystems": {"C": {
                            "variables": {"z": {"type": "unknown", "units": "1", "default": 5.0}},
                            "equations": [{"lhs": {"op": "D", "args": ["z"], "wrt": "t"},
                                           "rhs": {"op": "*", "args": ["M.k", "M.A.C.z"]}}]
                        }}
                    }
                }
            }}
        }));
        let compiled = ArrayCompiled::from_file(&file).expect("compiles");
        let (_, report) = compiled.build_tape(&HashSet::new());
        assert!(
            report.fallbacks.is_empty(),
            "every self-qualified read must resolve: {:?}",
            report.fallbacks
        );
        let names = compiled.state_variable_names();
        let at = |n: &str| names.iter().position(|s| s == n).expect(n);
        let mut state = vec![0.0; names.len()];
        state[at("A.x")] = 1.0;
        state[at("A.C.z")] = 3.0;
        state[at("B.C.z")] = 5.0;
        let (dy, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
        assert_eq!(dy[at("A.x")], 10.0, "D(A.x) = k * B.C.z");
        assert_eq!(dy[at("A.C.z")], -1.0, "D(A.C.z) = -A.x");
        assert_eq!(dy[at("B.C.z")], 6.0, "D(B.C.z) = k * A.C.z");
    }
}

#[cfg(test)]
mod event_driven_update_refusal_tests {
    use super::*;

    /// A parameter whose `update` recomputes it from an `expression` on a
    /// `schedule` / `condition` / `crossing` trigger (esm-spec §5.4) is
    /// refused, never frozen at its default, and the refusal names the rule
    /// kinds it cannot run. A `data` rule on another parameter is the forcing
    /// seam and is not named.
    #[test]
    fn an_expression_update_is_refused_naming_its_kinds() {
        let file = crate::parse::load_string(
            r#"{
  "esm": "2.0.0",
  "metadata": { "name": "ExprUpdates", "authors": ["test"] },
  "models": { "M": {
    "variables": {
      "x": { "type": "unknown", "default": 0.0 },
      "k": { "type": "parameter", "default": 1.0, "shape": [],
             "update": [
               { "kind": "schedule", "interval": 2.0, "expression": 2.0 },
               { "kind": "crossing", "when": { "op": "-", "args": ["x", 1.0] }, "expression": 3.0 }
             ] }
    },
    "equations": [ { "lhs": { "op": "D", "args": ["x"], "wrt": "t" }, "rhs": "k" } ]
  } }
}"#,
        )
        .expect("loads");
        let model = &file.models.as_ref().unwrap()["M"];
        let err = classify_variables(model, &HashSet::new()).expect_err("refused");
        let text = err.to_string();
        assert!(
            text.contains("parameter 'k'") && text.contains("`schedule`, `crossing`"),
            "{text}"
        );
    }
}

#[cfg(test)]
mod updated_array_default_tests {
    //! A shaped parameter whose `default` is inline array data and which has
    //! an `update`, or a caller-supplied array, takes its value from there and
    //! is never lowered to a `const` observed; its inline data is still checked
    //! against the declared shape.
    use super::*;
    use serde_json::{Value, json};

    fn model_of(vars: Value, equations: Value) -> (Model, HashMap<String, IndexSet>) {
        let file: EsmFile = serde_json::from_value(json!({
            "esm": "2.0.0",
            "metadata": {"name": "updated_array_default"},
            "index_sets": {"x": {"kind": "interval", "size": 3}},
            "data_sources": {"met": {"kind": "grid", "source": {"url_template": "file:///m.nc"}}},
            "models": {"M": {"variables": vars, "equations": equations}}
        }))
        .expect("test document deserializes");
        let index_sets = file
            .index_sets
            .clone()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let model = file.models.unwrap().shift_remove("M").unwrap();
        (model, index_sets)
    }

    /// `D(c[i]) = p[i]` over `x`, with `p` declared by `p`.
    fn reads_p(p: Value) -> (Model, HashMap<String, IndexSet>) {
        let faq = |e: Value| {
            json!({"op": "faq", "args": [], "output_idx": ["i"],
            "ranges": {"i": {"from": "x"}}, "expr": e})
        };
        model_of(
            json!({
                "c": {"type": "unknown", "shape": ["x"], "default": 0.0},
                "p": p
            }),
            json!([{
                "lhs": faq(json!({"op": "D", "args": [{"op": "index", "args": ["c", "i"]}], "wrt": "t"})),
                "rhs": faq(json!({"op": "index", "args": ["p", "i"]}))
            }]),
        )
    }

    fn data_fed() -> Value {
        json!({"kind": "data", "source": "met", "from": {"file_variable": "P"}})
    }

    fn build_err(model: &Model, index_sets: &HashMap<String, IndexSet>) -> String {
        match ArrayCompiled::from_model_with_arrays(model, index_sets, None) {
            Ok(_) => panic!("the build must fail"),
            Err(e) => format!("{e:?}"),
        }
    }

    /// An `expression` update recomputes the parameter, which this backend
    /// refuses; an array default must not turn it into a frozen constant.
    #[test]
    fn an_expression_update_on_an_array_default_is_refused() {
        let (model, sets) = reads_p(json!({
            "type": "parameter", "shape": ["x"], "default": [1.0, 2.0, 3.0],
            "update": {"kind": "schedule", "interval": 1.0, "expression": 2.0}
        }));
        let err = build_err(&model, &sets);
        assert!(
            err.contains("UnsupportedFeatureError") && err.contains("'p'"),
            "expected the refusal of the expression update on `p`, got: {err}"
        );
    }

    /// Mixed rules (one fed from outside, one recomputed) are refused too.
    #[test]
    fn a_mixed_update_on_an_array_default_is_refused() {
        let (model, sets) = reads_p(json!({
            "type": "parameter", "shape": ["x"], "default": [1.0, 2.0, 3.0],
            "update": [data_fed(), {"kind": "schedule", "interval": 1.0, "expression": 2.0}]
        }));
        let err = build_err(&model, &sets);
        assert!(err.contains("UnsupportedFeatureError"), "got: {err}");
    }

    /// A data-fed array default is a forcing slot serving that default.
    #[test]
    fn a_data_fed_array_default_is_a_forcing_default() {
        let (model, sets) = reads_p(json!({
            "type": "parameter", "shape": ["x"], "default": [1.0, 2.0, 3.0],
            "update": data_fed()
        }));
        let c = ArrayCompiled::from_model_with_arrays(&model, &sets, None).expect("builds");
        assert!(c.forcing_names().any(|n| n == "Model.p"));
        let d = c
            .forcing_default("Model.p")
            .flatten()
            .expect("a default field");
        assert_eq!(d.iter().copied().collect::<Vec<_>>(), vec![1.0, 2.0, 3.0]);
    }

    /// The build pipeline's binding agrees: a parameter with an `update` is
    /// no build-time data, whatever the form of its default.
    #[test]
    fn inline_parameter_arrays_leaves_updated_parameters_out() {
        let (model, sets) = model_of(
            json!({
                "fed": {"type": "parameter", "shape": ["x"], "default": [1.0, 2.0, 3.0],
                        "update": data_fed()},
                "recomputed": {"type": "parameter", "shape": ["x"], "default": [1.0, 2.0, 3.0],
                               "update": {"kind": "schedule", "interval": 1.0, "expression": 2.0}},
                "fed_scalar": {"type": "parameter", "shape": ["x"], "default": 2.0,
                               "update": data_fed()},
                "inline": {"type": "parameter", "shape": ["x"], "default": [1.0, 2.0, 3.0]}
            }),
            json!([]),
        );
        let names: Vec<String> = inline_parameter_arrays(&model, &sets)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, vec!["inline".to_string()]);
    }

    /// A scalar broadcast nothing reads is dropped instead of being
    /// materialized over the grid; one an equation reads is still lowered.
    #[test]
    fn an_unread_broadcast_parameter_is_dropped_not_materialized() {
        let faq = |e: Value| {
            json!({"op": "faq", "args": [], "output_idx": ["i"],
            "ranges": {"i": {"from": "x"}}, "expr": e})
        };
        let (mut model, sets) = model_of(
            json!({
                "c": {"type": "unknown", "shape": ["x"], "default": 0.0},
                "p": {"type": "parameter", "shape": ["x"], "default": 2.0},
                "unread": {"type": "parameter", "shape": ["x"], "default": 5.0}
            }),
            json!([{
                "lhs": faq(json!({"op": "D", "args": [{"op": "index", "args": ["c", "i"]}], "wrt": "t"})),
                "rhs": faq(json!({"op": "index", "args": ["p", "i"]}))
            }]),
        );
        lower_inline_array_parameters(
            &mut model,
            &sets,
            None,
            &crate::RuntimeArrayParameters::None,
            &HashSet::new(),
        )
        .unwrap();
        assert!(!model.variables.contains_key("unread"));
        assert!(
            !model
                .equations
                .iter()
                .any(|e| e.lhs == Expr::Variable("unread".into()))
        );
        let lowered = model
            .equations
            .iter()
            .find(|e| e.lhs == Expr::Variable("p".into()))
            .expect("p lowered to an observed");
        // Read, it broadcasts its one number over the grid instead of
        // holding a copy per cell.
        let Expr::Operator(node) = &lowered.rhs else {
            panic!("expected a broadcast faq, got {:?}", lowered.rhs);
        };
        assert_eq!(node.op, "faq");
        assert!(node.value.is_none(), "no dense payload");
        assert_eq!(node.output_idx.as_ref().map(Vec::len), Some(1));
        assert_eq!(node.expr.as_deref(), Some(&Expr::Number(2.0)));
        // The model still builds and integrates without it.
        ArrayCompiled::from_model_with_arrays(&model, &sets, None).expect("builds");
    }

    /// A document over `x` (size 3) whose model `M` declares `vars` and
    /// `equations`, solved through `esm_problem` and `solve` on `[0, 1]`,
    /// asking for `observed`.
    #[cfg(feature = "solve")]
    fn solved(
        vars: Value,
        equations: Value,
        observed: &[&str],
    ) -> Result<crate::Solution, crate::SimulateError> {
        let file: EsmFile = serde_json::from_value(json!({
            "esm": "2.0.0",
            "metadata": {"name": "unread_broadcast"},
            "index_sets": {"x": {"kind": "interval", "size": 3}},
            "models": {"M": {"variables": vars, "equations": equations}}
        }))
        .expect("test document deserializes");
        let prob = crate::esm_problem(&file, (0.0, 1.0), Default::default())?;
        crate::solve(
            &prob,
            &crate::SolveOptions {
                saveat: Some(vec![0.0, 1.0]),
                output_observed: observed.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            },
        )
    }

    /// `D(u[i]) = 0` over `x`.
    #[cfg(feature = "solve")]
    fn u_held() -> Value {
        json!({
            "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": {"from": "x"}},
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i"]}], "wrt": "t"}},
            "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": {"from": "x"}}, "expr": 0.0}
        })
    }

    /// A broadcast read only by a field initial condition — which `flatten`
    /// moves out of the model's equations into `field_ics` — is read: the
    /// `ic` sees its value instead of a missing name.
    #[cfg(feature = "solve")]
    #[test]
    fn a_broadcast_read_only_by_a_field_ic_is_kept() {
        let sol = solved(
            json!({
                "u": {"type": "unknown", "shape": ["x"]},
                "p": {"type": "parameter", "shape": ["x"], "default": 2.0}
            }),
            json!([{"lhs": {"op": "ic", "args": ["u"]}, "rhs": "p"}, u_held()]),
            &[],
        )
        .unwrap_or_else(|e| panic!("solves: {e}"));
        for k in 1..=3 {
            let name = format!("M.u[{k}]");
            let row = sol
                .get(&name)
                .unwrap_or_else(|| panic!("no {name} row: {:?}", sol.state_variable_names));
            assert_eq!(row, &[2.0, 2.0][..], "{name}");
        }
    }

    /// An unread broadcast asked for by name is still reported, one row per
    /// cell, though the build never materialized it; unasked, it stays out.
    #[cfg(feature = "solve")]
    #[test]
    fn a_requested_unread_broadcast_is_still_output() {
        let vars = json!({
            "u": {"type": "unknown", "shape": ["x"], "default": 1.0},
            "p": {"type": "parameter", "shape": ["x"], "default": 5.0}
        });
        for request in ["p", "M.p"] {
            let sol = solved(vars.clone(), json!([u_held()]), &[request])
                .unwrap_or_else(|e| panic!("solves: {e}"));
            for k in 1..=3 {
                let name = format!("M.p[{k}]");
                let row = sol.get(&name).unwrap_or_else(|| {
                    panic!("[{request}] no {name} row: {:?}", sol.state_variable_names)
                });
                assert_eq!(row, &[5.0, 5.0][..], "[{request}] {name}");
            }
        }
        let plain = solved(vars, json!([u_held()]), &[]).expect("solves");
        assert!(
            !plain
                .state_variable_names
                .iter()
                .any(|n| n.starts_with("M.p")),
            "{:?}",
            plain.state_variable_names
        );
    }

    /// A ragged index set's keyed factor names a broadcast the expressions
    /// never do, by exact name or as the dotted suffix
    /// `apply_ragged_factor_scope` resolves it by: it is read.
    #[test]
    fn a_ragged_keyed_factor_keeps_its_broadcast() {
        let (mut model, mut sets) = model_of(
            json!({
                "Sub.nEdges": {"type": "parameter", "shape": ["x"], "default": 2.0},
                "vals": {"type": "parameter", "shape": ["x"], "default": 1.0},
                "unread": {"type": "parameter", "shape": ["x"], "default": 3.0}
            }),
            json!([]),
        );
        sets.insert(
            "edges".to_string(),
            serde_json::from_value(json!({
                "kind": "ragged", "of": ["x"], "offsets": "nEdges", "values": "vals"
            }))
            .expect("ragged set deserializes"),
        );
        let (_, unread, _) = lower_inline_array_parameters(
            &mut model,
            &sets,
            None,
            &crate::RuntimeArrayParameters::None,
            &HashSet::new(),
        )
        .unwrap();
        let names: Vec<&str> = unread.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, vec!["unread"]);
        assert_eq!(
            (unread[0].shape.as_slice(), unread[0].value),
            (&[3][..], 3.0)
        );
        assert!(model.variables.contains_key("Sub.nEdges"));
        assert!(model.variables.contains_key("vals"));
    }

    /// A caller-supplied array of the same name leaves the parameter as it
    /// is, as it does for a scalar default.
    #[test]
    fn a_caller_array_is_not_shadowed_by_an_array_default() {
        let (mut model, sets) = reads_p(json!({
            "type": "parameter", "shape": ["x"], "default": [1.0, 2.0, 3.0]
        }));
        let external: HashMap<String, ArrayD<f64>> = [(
            "p".to_string(),
            ArrayD::from_shape_vec(IxDyn(&[3]), vec![7.0, 8.0, 9.0]).unwrap(),
        )]
        .into_iter()
        .collect();
        lower_inline_array_parameters(
            &mut model,
            &sets,
            Some(&external),
            &crate::RuntimeArrayParameters::None,
            &HashSet::new(),
        )
        .unwrap();
        assert_eq!(model.variables["p"].var_type, VariableType::Parameter);
        assert!(model.variables["p"].default.is_some());
        assert!(
            !model
                .equations
                .iter()
                .any(|e| e.lhs == Expr::Variable("p".into()))
        );

        // Without the caller's array the default is lowered, its data held
        // dense on the `const` node.
        lower_inline_array_parameters(
            &mut model,
            &sets,
            None,
            &crate::RuntimeArrayParameters::None,
            &HashSet::new(),
        )
        .unwrap();
        let lowered = model
            .equations
            .iter()
            .find(|e| e.lhs == Expr::Variable("p".into()))
            .expect("p lowered to a const observed");
        let Expr::Operator(node) = &lowered.rhs else {
            panic!("expected a const node, got {:?}", lowered.rhs);
        };
        let dense = node.value.as_ref().and_then(crate::ConstValue::as_dense);
        assert_eq!(
            dense.expect("dense payload").as_slice(),
            Some(&[1.0, 2.0, 3.0][..])
        );
    }

    /// A data-fed array default on a parameter that declares no `shape` gets
    /// the same diagnostic as any other parameter.
    #[test]
    fn a_data_fed_array_default_without_a_shape_names_the_missing_shape() {
        let (model, sets) = reads_p(json!({
            "type": "parameter", "default": [1.0, 2.0, 3.0], "update": data_fed()
        }));
        let err = build_err(&model, &sets);
        assert!(err.contains("declares no `shape`"), "got: {err}");
    }

    /// Extents that disagree with the resolved declaration are reported
    /// against that declaration.
    #[test]
    fn a_data_fed_array_default_of_the_wrong_extent_names_the_declared_shape() {
        let (model, sets) = reads_p(json!({
            "type": "parameter", "shape": ["x"], "default": [1.0, 2.0], "update": data_fed()
        }));
        let err = build_err(&model, &sets);
        assert!(
            err.contains("has shape [2]") && err.contains("declared shape [3]"),
            "got: {err}"
        );
    }

    /// A declared shape the registry cannot size is sized by the inline
    /// data, not by a guess from the equations; a rank that disagrees with
    /// the declaration is refused.
    #[test]
    fn an_unsized_declaration_takes_the_inline_extents() {
        let (mut model, sets) = reads_p(json!({
            "type": "parameter", "shape": ["z"], "default": [1.0, 2.0, 3.0, 4.0],
            "update": data_fed()
        }));
        let c = ArrayCompiled::from_model_with_arrays(&model, &sets, None).expect("builds");
        let d = c
            .forcing_default("Model.p")
            .flatten()
            .expect("a default field");
        assert_eq!(d.shape(), &[4]);

        model.variables.get_mut("p").unwrap().default =
            Some(serde_json::from_value(json!([[1.0, 2.0], [3.0, 4.0]])).unwrap());
        let err = build_err(&model, &sets);
        assert!(err.contains("has 1 axes"), "got: {err}");
    }
}

#[cfg(test)]
mod same_row_key_column_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wholearray_stepped_derivative_walks_each_output_cell_once() {
        let file: EsmFile = serde_json::from_value(json!({
            "esm": "2.0.0",
            "metadata": {"name": "stepped_derivative"},
            "models": {"M": {
                "variables": {"u": {"type": "unknown", "shape": ["cells"], "default": 0}},
                "equations": [{
                    "lhs": {"op": "D", "wrt": "t", "args": ["u"]},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, 2, 7], "j": [1, 2]},
                            "filter": {"op": ">", "args": ["i", "j"]},
                            "reduce": "*",
                            "expr": {"op": "+", "args": ["i", "j"]}}
                }]
            }}
        }))
        .unwrap();
        let sets =
            serde_json::from_value(json!({"cells": {"kind": "interval", "size": 4}})).unwrap();
        let model = &file.models.as_ref().unwrap()["M"];
        let compiled = ArrayCompiled::from_model_with_arrays(model, &sets, None).unwrap();
        let before = super::super::per_cell_cells();
        let (dy, _) = compiled.debug_eval_rhs(&[0.0; 4], 0.0, &HashMap::new());
        assert_eq!(dy, [1.0, 20.0, 42.0, 72.0]);
        assert_eq!(super::super::per_cell_cells() - before, 4);
    }

    #[test]
    fn scaled_stepped_derivative_preserves_parameter_and_walks_linearly() {
        for n in [4, 32] {
            let model: Model = serde_json::from_value(json!({
                "variables": {
                    "u": {"type": "unknown", "shape": ["cells"], "default": 0},
                    "_lp0_u": {"type": "parameter", "default": 10}
                },
                "equations": [{
                    "lhs": {"op": "D", "wrt": "t", "args": ["u"]},
                    "rhs": {"op": "*", "args": ["_lp0_u",
                        {"op": "faq", "args": [], "output_idx": ["k"],
                         "ranges": {"k": [1, 2, 2*n-1]}, "expr": "k"}]}
                }]
            }))
            .unwrap();
            let sets =
                serde_json::from_value(json!({"cells": {"kind": "interval", "size": n}})).unwrap();
            let compiled = ArrayCompiled::from_model_with_arrays(&model, &sets, None).unwrap();
            let before = super::super::per_cell_cells();
            let (dy, _) = compiled.debug_eval_rhs(&vec![0.0; n], 0.0, &HashMap::new());
            assert_eq!(
                dy,
                (0..n)
                    .map(|i| 10.0 * (2 * i + 1) as f64)
                    .collect::<Vec<_>>()
            );
            assert_eq!(super::super::per_cell_cells() - before, 2 * n as u64);
        }
    }

    /// `D(u) = f() * steps()` and `D(v) = g() * v`, where a coupling makes `f`
    /// and `g` return variables named as the generated loops would be and
    /// `steps` is a stepped `faq`: no loop shadows them, and the `faq` is
    /// evaluated once, not once per cell.
    #[test]
    fn a_derivative_reads_through_operators_as_it_reads_inline() {
        let call =
            |name: &str| json!({"op": "apply_operator", "args": [], "name": name, "bindings": {}});
        let map = |from: &str, to: &str| json!({"type": "variable_map", "from": from, "to": to, "transform": "param_to_var"});
        for n in [4, 32] {
            let doc = json!({
                "esm": "2.7.0",
                "metadata": {"name": "operator_factors"},
                "index_sets": {"cells": {"kind": "interval", "size": n}},
                "models": {
                    "_lp0_M": {
                        "variables": {
                            "u": {"type": "unknown", "default": 10},
                            "v": {"type": "unknown", "default": 10}
                        },
                        "equations": [
                            {"lhs": {"op": "D", "wrt": "t", "args": ["u"]}, "rhs": 0},
                            {"lhs": {"op": "D", "wrt": "t", "args": ["v"]}, "rhs": 0}
                        ]
                    },
                    "M": {
                        "variables": {
                            "u": {"type": "unknown", "shape": ["cells"], "default": 10},
                            "v": {"type": "unknown", "shape": ["cells"], "default": 10},
                            "p": {"type": "parameter", "default": 0},
                            "q": {"type": "parameter", "default": 0}
                        },
                        "operators": {
                            "f": {"params": [], "body": "p"},
                            "g": {"params": [], "body": "q"},
                            "steps": {"params": [], "body":
                                {"op": "faq", "args": [], "output_idx": ["k"],
                                 "ranges": {"k": [1, 2, 2*n-1]}, "expr": "k"}}
                        },
                        "equations": [
                            {"lhs": {"op": "D", "wrt": "t", "args": ["u"]},
                             "rhs": {"op": "*", "args": [call("f"), call("steps")]}},
                            {"lhs": {"op": "D", "wrt": "t", "args": ["v"]},
                             "rhs": {"op": "*", "args": [call("g"), "v"]}}
                        ]
                    }
                },
                "coupling": [map("_lp0_M.u", "M.p"), map("_lp0_M.v", "M.q")]
            });
            let flat = crate::flatten(&crate::load_string(&doc.to_string()).unwrap()).unwrap();
            let compiled = ArrayCompiled::from_flattened_with(
                &flat,
                crate::RuntimeArrayParameters::None,
                crate::Compiler::Interpreter,
            )
            .unwrap();
            let names = compiled.state_variable_names();
            let before = super::super::per_cell_cells();
            let (dy, _) = compiled.debug_eval_rhs(&vec![10.0; names.len()], 0.0, &HashMap::new());
            let walked = super::super::per_cell_cells() - before;
            let of = |var: &str| -> Vec<f64> {
                let cells = names.iter().zip(&dy);
                let cells = cells.filter(|(name, _)| name.starts_with(var));
                cells.map(|(_, v)| *v).collect()
            };
            let ramp: Vec<f64> = (0..n).map(|i| 10.0 * (2 * i + 1) as f64).collect();
            assert_eq!(of("M.u["), ramp);
            assert_eq!(of("M.v["), vec![100.0; n]);
            assert_eq!(walked, 3 * n as u64);
        }
    }

    #[test]
    fn broadcast_computed_profile_is_built_once() {
        use super::super::eval::REGION_VISITS;
        for n in [4, 32] {
            let regions: Vec<_> = (1..=n).map(|i| [[i, i]]).collect();
            let values: Vec<_> = (1..=n).collect();
            let doc = json!({
                "esm": "2.7.0", "metadata": {"name": "profile"},
                "index_sets": {"X": {"kind": "interval", "size": n}, "Y": {"kind": "interval", "size": 2}},
                "models": {"M": {
                    "variables": {"u": {"type": "unknown", "shape": ["X", "Y"], "default": 0}},
                    "operators": {"prof": {"params": [], "body": {"op": "*", "args": [2, {
                        "op": "makearray", "args": [], "regions": regions, "values": values
                    }]}}},
                    "equations": [{
                        "lhs": {"op": "D", "wrt": "t", "args": ["u"]},
                        "rhs": {"op": "apply_operator", "args": [], "name": "prof", "bindings": {}}
                    }]
                }}
            });
            let flat = crate::flatten(&crate::load_string(&doc.to_string()).unwrap()).unwrap();
            let compiled = ArrayCompiled::from_flattened_with(
                &flat,
                crate::RuntimeArrayParameters::None,
                crate::Compiler::Interpreter,
            )
            .unwrap();
            let before = REGION_VISITS.get();
            let (dy, _) = compiled.debug_eval_rhs(&vec![0.0; 2 * n], 0.0, &HashMap::new());
            assert_eq!(
                dy,
                (1..=n)
                    .map(|i| (2 * i) as f64)
                    .collect::<Vec<_>>()
                    .repeat(2)
            );
            assert_eq!(REGION_VISITS.get() - before, n);
        }
    }

    #[test]
    fn broadcast_operands_beside_and_inside_an_application() {
        let mixed = json!({"op": "faq", "args": [], "ranges": {"i": {"from": "X"}, "j": [1,1]},
            "output_idx": ["i","j"], "expr": "i"});
        let row = json!({"op": "reshape", "args": [{"op": "const", "args": [], "value": [1,2,3]}], "shape": [1,3]});
        for (operand, expected) in [
            (mixed, [3., 4., 5., 6.].repeat(3)),
            (row, [vec![3.; 4], vec![4.; 4], vec![5.; 4]].concat()),
        ] {
            let twice = json!({"op": "*", "args": [2,"x"]});
            let call =
                json!({"op": "apply_operator", "args": [], "name": "f", "bindings": {"x": "u"}});
            let add = |x: &serde_json::Value| json!({"op": "+", "args": [x, operand]});
            for (body, rhs) in [(twice.clone(), add(&call)), (add(&twice), call)] {
                let doc = json!({
                    "esm": "2.7.0", "metadata": {"name": "lift"},
                    "index_sets": {"X": {"kind": "interval", "size": 4}, "Y": {"kind": "interval", "size": 3}},
                    "models": {"M": {
                        "variables": {"u": {"type": "unknown", "shape": ["X", "Y"], "default": 1}},
                        "operators": {"f": {"params": ["x"], "body": body}},
                        "equations": [{"lhs": {"op": "D", "wrt": "t", "args": ["u"]}, "rhs": rhs}]
                    }}
                });
                let flat = crate::flatten(&crate::load_string(&doc.to_string()).unwrap()).unwrap();
                let compiled = ArrayCompiled::from_flattened_with(
                    &flat,
                    crate::RuntimeArrayParameters::None,
                    crate::Compiler::Interpreter,
                )
                .unwrap();
                let (dy, _) = compiled.debug_eval_rhs(&[1.0; 12], 0.0, &HashMap::new());
                assert_eq!(dy, expected, "{doc}");
            }
        }
    }

    #[test]
    fn cached_operator_gathers_walk_makearray_regions_linearly() {
        use super::super::eval::REGION_VISITS;

        for (n, uncovered) in [(4, 0), (32, 0), (4, 2), (32, 16)] {
            let covered = uncovered + 1..=n;
            let regions: Vec<_> = covered.clone().map(|i| [[i, i]]).collect();
            let values: Vec<_> = covered.map(|i| i as f64).collect();
            let doc = json!({
                "esm": "2.7.0",
                "metadata": {"name": "operator_regions"},
                "index_sets": {"cells": {"kind": "interval", "size": n}},
                "models": {"M": {
                    "variables": {"u": {"type": "unknown", "shape": ["cells"], "default": 0}},
                    "operators": {"steps": {"params": [], "body": {
                        "op": "makearray", "args": [], "regions": regions, "values": values
                    }}},
                    "equations": [{
                        "lhs": {"op": "D", "wrt": "t", "args": ["u"]},
                        "rhs": {"op": "apply_operator", "args": [], "name": "steps", "bindings": {}}
                    }]
                }}
            });
            let flat = crate::flatten(&crate::load_string(&doc.to_string()).unwrap()).unwrap();
            let compiled = ArrayCompiled::from_flattened_with(
                &flat,
                crate::RuntimeArrayParameters::None,
                crate::Compiler::Interpreter,
            )
            .unwrap();
            let before = REGION_VISITS.get();
            let cells = super::super::per_cell_cells();
            let (dy, _) = compiled.debug_eval_rhs(&vec![0.0; n], 0.0, &HashMap::new());
            let mut expected = vec![0.0; uncovered];
            expected.extend(values);
            assert_eq!(dy, expected);
            assert_eq!(super::super::per_cell_cells() - cells, n as u64);
            // One whole-array evaluation, including when the first cell is fill.
            assert_eq!(REGION_VISITS.get() - before, n - uncovered);
        }
    }

    #[test]
    fn guarded_stepped_join_only_walks_when_enabled() {
        for n in [4, 32] {
            let model: Model = serde_json::from_value(json!({
                "variables": {
                    "u": {"type": "unknown", "shape": ["cells"], "default": 0},
                    "enabled": {"type": "parameter", "default": 0}
                },
                "equations": [{
                    "lhs": {"op": "D", "wrt": "t", "args": ["u"]},
                    "rhs": {"op": "ifelse", "args": ["enabled",
                        {"op": "faq", "args": [], "output_idx": ["i"],
                         "ranges": {"i": [1, 2, 2*n-1], "j": [1, 2, 2*n-1]},
                         "join": [{"on": [["i", "j"]]}], "expr": "j"}, 0]}
                }]
            }))
            .unwrap();
            let sets =
                serde_json::from_value(json!({"cells": {"kind": "interval", "size": n}})).unwrap();
            let compiled = ArrayCompiled::from_model_with_arrays(&model, &sets, None).unwrap();
            for enabled in [0, 1] {
                let params = HashMap::from([("enabled".into(), enabled as f64)]);
                let before = super::super::per_cell_cells();
                let (dy, _) = compiled.debug_eval_rhs(&vec![0.0; n], 0.0, &params);
                assert_eq!(
                    dy,
                    (0..n)
                        .map(|i| (enabled * (2 * i + 1)) as f64)
                        .collect::<Vec<_>>()
                );
                assert_eq!(
                    super::super::per_cell_cells() - before,
                    ((1 + enabled) * n) as u64
                );
            }
        }
    }

    /// Scaling a `faq` does not change its cells: a stepped join, a stepped
    /// reduction and a suffix scan, which folds from the top.
    #[test]
    fn a_scaled_wholearray_derivative_keeps_the_faq_values() {
        let cases = [
            (
                json!({"op": "faq", "args": [], "output_idx": ["i"],
                       "ranges": {"i": [1, 2, 7], "j": [1, 2, 7]},
                       "join": [{"on": [["i", "j"]]}], "expr": "j"}),
                vec![0.0; 4],
                vec![2.0, 6.0, 10.0, 14.0],
            ),
            (
                json!({"op": "faq", "args": [], "output_idx": ["i"],
                       "ranges": {"i": [1, 2, 7], "j": [1, 2]},
                       "filter": {"op": ">", "args": ["i", "j"]},
                       "reduce": "*", "expr": {"op": "+", "args": ["i", "j"]}}),
                vec![0.0; 4],
                vec![2.0, 40.0, 84.0, 144.0],
            ),
            (
                json!({"op": "faq", "args": ["u"], "output_idx": ["i"],
                       "ranges": {"i": [1, 3], "j": [1, 3]},
                       "filter": {"op": ">=", "args": ["j", "i"]},
                       "expr": {"op": "index", "args": ["u", "j"]}}),
                vec![1e16, -1e16, 1.0],
                vec![0.0, -2e16, 2.0],
            ),
        ];
        for (faq, state, expected) in cases {
            let model: Model = serde_json::from_value(json!({
                "variables": {"u": {"type": "unknown", "shape": ["cells"], "default": 0}},
                "equations": [{
                    "lhs": {"op": "D", "wrt": "t", "args": ["u"]},
                    "rhs": {"op": "*", "args": [2, faq]}
                }]
            }))
            .unwrap();
            let sets =
                serde_json::from_value(json!({"cells": {"kind": "interval", "size": state.len()}}))
                    .unwrap();
            let compiled = ArrayCompiled::from_model_with_arrays(&model, &sets, None).unwrap();
            let (dy, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
            assert_eq!(dy, expected);
        }
    }

    /// A derivative's same-row joins are validated at construction by column
    /// NAME, so the compiled model keeps each data key column's name once —
    /// not the clauses, whose positional (`Const`) side is as long as the
    /// joined axis.
    #[test]
    fn derivative_same_row_joins_retain_each_data_column_name_once() {
        let file: EsmFile = serde_json::from_value(json!({
            "esm": "2.0.0",
            "metadata": {"name": "same_row_key_columns"},
            "index_sets": {
                "cells": {"kind": "interval", "size": 2},
                "rows": {"kind": "interval", "size": 3}
            },
            "models": {"M": {
                "variables": {
                    "start_id": {"type": "parameter", "shape": ["rows"], "default": [1, 2, 3]},
                    "end_id": {"type": "parameter", "shape": ["rows"], "default": [1, 1, 3]},
                    "total": {"type": "unknown", "shape": ["cells"], "default": 0.0}
                },
                "equations": [{
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": {"from": "cells"}},
                            "expr": {"op": "D", "wrt": "t",
                                     "args": [{"op": "index", "args": ["total", "i"]}]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": {"from": "cells"}, "r": {"from": "rows"}},
                            "join": [
                                {"on": [["start_id", "r"]]},
                                {"on": [["start_id", "end_id"]]},
                                {"on": [["end_id", "start_id"]]}
                            ],
                            "expr": {"op": "*", "args": ["i", "r"]}}
                }]
            }}
        }))
        .expect("test document deserializes");
        let index_sets: HashMap<String, IndexSet> = file
            .index_sets
            .clone()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let model = &file.models.as_ref().unwrap()["M"];
        let compiled = ArrayCompiled::from_model_with_arrays(model, &index_sets, None)
            .unwrap_or_else(|e| panic!("builds: {e}"));
        assert_eq!(
            compiled.rhs_same_row_key_columns,
            ["Model.start_id".to_string(), "Model.end_id".to_string()]
        );
    }
}
