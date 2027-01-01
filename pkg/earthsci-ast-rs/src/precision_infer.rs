//! Static precision inference: propagate `ModelVariable.element_type` over an
//! expression tree and mark the boundaries (esm-spec §11.3.1).
//!
//! # Why this exists
//!
//! `domain.element_type: "Float32"` is one switch for the whole document, and
//! it rounds *every* value to binary32. That is right for a model's
//! floating-point quantities and catastrophic for its keys: binary32 represents
//! every integer only to 2²⁴ = 16 777 216, and a relational model's join keys
//! are frequently far above it. A ten-digit category code is ≈2.26 × 10⁹ — 135×
//! beyond — so `2265007010` and `2265007015` both become `2265007104` and a
//! `join.on` over them merges two unrelated rows. The reference implementations
//! these models port are `real*4` in their quantities while their keys stay
//! `INTEGER`; one document-wide float precision cannot express that split.
//!
//! [`crate::types::ModelVariable::element_type`] expresses it, and this module
//! is what makes the declaration mean something beyond ingress. Exempting a key
//! column only where its data enters is **not** sufficient: the very first
//! expression over it undoes the exemption. `floor(scc/1000)*1000` is
//! `2260007000` in binary64 and `2260006912` in binary32, so the fallback
//! ladder that widens a key to its category would corrupt the key it was
//! handed intact.
//!
//! # The rule
//!
//! Precision is inferred bottom-up, once, at build time — the second of the two
//! routes (the other being a precision tag on every runtime `Value`, resolved
//! per operation). Statically, each node picks its kernel once instead of every
//! operation re-deciding, and — the deciding reason — a *static* pass can
//! **refuse** a mixed operator, which a dynamic widest-operand rule cannot: by
//! the time two operands meet at run time the only choices left are to widen or
//! to narrow, and both are silent.
//!
//! * A **numeric literal** has no precision of its own; it adopts its context,
//!   exactly as an unsuffixed constant does in C.
//! * A **variable** carries its declared `element_type`, or the document's.
//! * A name that is not a model variable — a loop symbol, `t`, a
//!   metaparameter, a relation tag — is likewise context-adopting.
//! * An **operator** evaluates at its operands' precision. Operands that
//!   disagree are [`CompileError::MixedElementType`], naming both variables.
//! * A **comparison or logical operator** returns an exact 0/1 flag, which is
//!   representable in every precision, so it is context-adopting *to its
//!   parent* while its own operands still have to agree with each other. This
//!   is what lets `sum(quant[i] * (key[i] == k))` be legal with `quant`
//!   binary32 and `key` binary64: the predicate is evaluated in binary64 and
//!   hands the arithmetic a flag, not a key.
//! * An **equation** stores at its left-hand side's precision; a right-hand
//!   side that disagrees is the same error. There is no implicit narrowing at
//!   the store either, and no conversion operator: a model that needs a
//!   binary64 quantity in its arithmetic is built at `"Float64"`, and a
//!   binary64 variable lives in a binary32 model only as a key that
//!   comparisons alone read.
//!
//! Precision is then carried in two places, at the two granularities it
//! actually varies at:
//!
//! * **Per equation** — by the rule the equation compiles to, read back at
//!   evaluation as `precision::of_variable(rule.var)`. Nothing is added to the
//!   tree, so every pass that pattern-matches an equation's right-hand side
//!   (the `faq` an `AlgebraicRule::ArrayLoop` is built from, the
//!   relational lowering, the value-invention detector) still sees what it saw.
//! * **Per subtree** — by a [`MARKER_OP`] node wrapping any subtree INSIDE an
//!   expression whose precision differs from the equation's, which is exactly
//!   the predicate case above. Every evaluator honours it by arming a
//!   [`crate::precision::PrecisionGuard`] for the subtree.
//!
//! # Two things this pass quietly guarantees
//!
//! **A shared subtree cannot span two precisions.** Load-time interning
//! ([`crate::intern`]) collapses structurally identical `Expr::Operator` nodes
//! onto one `Arc`, and the evaluator's CSE memo is keyed on that ADDRESS — so a
//! subtree shared between two rules of different precision would be memoized at
//! one and served at the other. It cannot happen twice over: a shared subtree
//! that mentions any variable carries that variable's precision, so both rules
//! carry it too (a rule that did not would be `MixedElementType`); and this
//! pass rebuilds every operator node of every equation of a model that declares
//! an `element_type`, so those equations share no `Arc` with anything. The
//! rebuild is therefore load-bearing, not incidental — do not turn it into an
//! in-place edit that preserves node identity.
//!
//! **`join.on` needs nothing from this pass.** A join clause names its key
//! COLUMNS as strings and the relational engine compares the array values
//! directly; it applies no kernel and so does no rounding. An exempt column
//! that arrives unrounded therefore joins exactly, which is the whole point.
//!
//! # Inertness
//!
//! The whole pass is skipped for a model in which no variable declares an
//! `element_type`. No marker is inserted, no check can fail, and every
//! document that exists today — Float64 or Float32 — evaluates through the
//! identical code path, bit for bit.

use crate::operator_refs::{Instances, reference_node};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::compile_error::CompileError;

use crate::precision::{Env, Precision, VarPrecisions};
use crate::types::{
    Equation, Expr, ExpressionNode, HasSubsystems, Model, TreeOrder, component_tree, subsystem_tree,
};

/// The engine-internal operator that marks a precision boundary.
///
/// `{"op": "__precision", "name": "Float64", "args": [subtree]}` means
/// "evaluate `subtree` in binary64 whatever the enclosing precision is". It is
/// inserted by [`annotate_model`] AFTER the typed parse and is never written to
/// a document, so no authored file and no `parse → emit` round trip ever
/// contains one.
pub const MARKER_OP: &str = crate::op_registry::OtherOp::Precision.name();

/// Read the precision off a [`MARKER_OP`] node.
///
/// `None` for any other operator. An unparseable `name` also yields `None` (the
/// node is then evaluated at the enclosing precision rather than at a guessed
/// one), which cannot arise from [`annotate_model`].
#[must_use]
pub fn marker_precision(node: &ExpressionNode) -> Option<Precision> {
    if node.op != MARKER_OP {
        return None;
    }
    Precision::from_element_type(node.name.as_deref()).ok()
}

/// [`marker_precision`] for the RAW-JSON form of a node.
///
/// The value-invention engine (`crate::value_invention`) evaluates the
/// document as `serde_json::Value` rather than as typed [`Expr`], so it needs
/// the same read against the untyped shape.
#[must_use]
pub fn marker_precision_json(node: &serde_json::Value) -> Option<Precision> {
    if node.get("op").and_then(serde_json::Value::as_str) != Some(MARKER_OP) {
        return None;
    }
    Precision::from_element_type(node.get("name").and_then(serde_json::Value::as_str)).ok()
}

/// Wrap `expr` so it is evaluated in binary64 — an EXACT comparison of stored
/// carriers — whatever the document's working precision is.
///
/// The one caller is `crate::join::equality_predicate`, and the reason is
/// normative. A `join.on` key is an exact-equality value (CONFORMANCE_SPEC.md
/// §5.5.8: an integer ID or a categorical member; **floats are forbidden**), so
/// the lowered `left == right` predicate is a KEY COMPARISON and not
/// arithmetic. Narrowed to binary32 it stops being one: a NONROAD `SCC` such as
/// `2265007010` and `2265007015` are 5 apart and *the same* binary32 number, so
/// the predicate reports two different keys equal.
///
/// That mattered because §5.5.8 rests the driver's safety on the predicate:
/// "declining to drive costs time, never correctness" is true only if the
/// `filter` still tests the SAME equality the gate does. The gate compares
/// exact `i64` keys; a binary32 predicate compares fewer bits, so the two
/// disagreed, and WHICH CLAUSE DROVE decided a MOVES roll-up's answer —
/// exactly the freedom §5.5.8 grants and calls result-neutral.
///
/// This pass runs before `join::resolve_aggregate_joins`, so the lowered
/// predicate is created after annotation and would otherwise inherit the
/// ambient precision with no marker of its own. Marking it here is also why the
/// rule does not depend on the pass having run: it is unconditional.
pub(crate) fn mark_exact_key_comparison(expr: Expr) -> Expr {
    mark(expr, Precision::Float64)
}

/// Wrap the integer arithmetic that spells a loop symbol's value so it is
/// carried out in binary64, where it is exact, and rounded to the working
/// precision once, as a read of the symbol itself is. The one caller is
/// [`crate::faq::lower_stepped_ranges`], for a range past `2^24`.
pub(crate) fn mark_exact_symbol_value(expr: Expr) -> Expr {
    mark(expr, Precision::Float64)
}

/// Wrap `expr` in a [`MARKER_OP`] node for precision `p`.
fn mark(expr: Expr, p: Precision) -> Expr {
    Expr::Operator(Arc::new(ExpressionNode {
        op: MARKER_OP.to_string(),
        args: vec![expr],
        name: Some(p.element_type().to_string()),
        ..Default::default()
    }))
}

/// Operators whose result is an exact 0/1 flag and so carries no precision to
/// their parent. Their own operands must still agree with each other.
fn is_predicate_op(op: &str) -> bool {
    matches!(
        op,
        "==" | "!=" | "<" | "<=" | ">" | ">=" | "and" | "or" | "not"
    )
}

/// A precision together with the variable that supplied it, so a clash can name
/// both sides rather than reporting two anonymous element types.
#[derive(Clone, Copy)]
struct Source<'a> {
    prec: Precision,
    var: &'a str,
}

/// The inferred precision of a subtree: `None` when it is context-adopting
/// (literals, loop symbols, predicates).
type Inferred<'a> = Option<Source<'a>>;

/// Annotate every equation of `model` in place.
///
/// A no-op — not even a tree walk — unless some variable of `model` declares an
/// `element_type`.
///
/// # Errors
///
/// [`CompileError::UnsupportedElementType`] for a variable whose
/// `element_type` is neither `"Float64"` nor `"Float32"`, and
/// [`CompileError::MixedElementType`] for an operator or an equation whose
/// operands carry different ones.
pub fn annotate_model(model: &mut Model, document: Precision) -> Result<(), CompileError> {
    let subs = subsystem_declarations_of(model);
    annotate_model_with(model, &subs, document, &HashMap::new())
}

/// The precision a variable carries: its declaration, or the document's.
fn variable_precision(
    var: &crate::types::ModelVariable,
    document: Precision,
) -> Result<Precision, CompileError> {
    match var.element_type.as_deref() {
        None => Ok(document),
        some => Precision::from_element_type(some),
    }
}

/// Annotate every model of a document, sharing one QUALIFIED table across them.
///
/// A scoped reference (`Other.x`, esm-spec §4.6) reaches out of the model that
/// writes it, so a per-model table would read it as an unknown name and treat
/// it as context-adopting — silently widening or narrowing whatever it names.
/// The qualified table is what keeps a cross-model reference subject to the
/// same rules as a local one.
///
/// # Errors
///
/// As [`annotate_model`].
pub fn annotate_models(
    models: &mut indexmap::IndexMap<String, Model>,
    document: Precision,
) -> Result<(), CompileError> {
    let subs: Vec<SubsystemDeclarations> = models.values().map(subsystem_declarations_of).collect();
    annotate_models_with(models, &subs, document)
}

/// [`annotate_models`] with each model's [`subsystem_declarations_of`]
/// already computed (`subs[i]` for the `i`th model), so the subsystem trees
/// are walked once per build rather than once per question asked of them.
fn annotate_models_with(
    models: &mut indexmap::IndexMap<String, Model>,
    subs: &[SubsystemDeclarations],
    document: Precision,
) -> Result<(), CompileError> {
    if !models
        .values()
        .zip(subs)
        .any(|(m, s)| declares_element_type(m, s))
    {
        return Ok(());
    }
    let mut qualified: HashMap<String, Precision> = HashMap::new();
    for ((mname, model), model_subs) in models.iter().zip(subs) {
        for (vname, var) in &model.variables {
            qualified.insert(
                format!("{mname}.{vname}"),
                variable_precision(var, document)?,
            );
        }
        // A subsystem's variables under their full `Model.Sub.var` spelling,
        // which is how a scoped reference reaches them from another model.
        for (path, et) in model_subs {
            qualified.insert(
                format!("{mname}.{path}"),
                declared_precision(et.as_deref(), document)?,
            );
        }
    }
    for (model, model_subs) in models.values_mut().zip(subs) {
        annotate_model_with(model, model_subs, document, &qualified)?;
    }
    Ok(())
}

/// `(Sub.path.var, declared element_type)` for every variable of a model's
/// subsystems, at any depth.
type SubsystemDeclarations = Vec<(String, Option<String>)>;

/// Does `model` — or any subsystem it carries, at any depth (`subs`, its
/// [`subsystem_declarations_of`]) — declare an `element_type` on some
/// variable?
fn declares_element_type(model: &Model, subs: &SubsystemDeclarations) -> bool {
    model.variables.values().any(|v| v.element_type.is_some())
        || subs.iter().any(|(_, et)| et.is_some())
}

/// Every variable of `model`'s subsystems, at any depth, as `(Sub.path.var,
/// declared element_type)`.
fn subsystem_declarations_of(model: &Model) -> SubsystemDeclarations {
    subsystem_tree(model, "", "", TreeOrder::Declared)
        .iter()
        .flat_map(|node| {
            node.component
                .variables
                .iter()
                .map(|(v, var)| (format!("{}.{v}", node.path), var.element_type.clone()))
        })
        .collect()
}

/// The precision a declaration spelled `et` carries: itself, or the document's.
fn declared_precision(et: Option<&str>, document: Precision) -> Result<Precision, CompileError> {
    match et {
        None => Ok(document),
        some => Precision::from_element_type(some),
    }
}

/// Annotate `model`, whose subsystems declare `subs`.
fn annotate_model_with(
    model: &mut Model,
    subs: &SubsystemDeclarations,
    document: Precision,
    qualified: &HashMap<String, Precision>,
) -> Result<(), CompileError> {
    if !declares_element_type(model, subs) && !qualified.values().any(|p| *p != document) {
        return Ok(());
    }
    let mut env: HashMap<String, Precision> = qualified.clone();
    env.reserve(model.variables.len() + subs.len());
    for (name, var) in &model.variables {
        env.insert(name.clone(), variable_precision(var, document)?);
    }
    // A mounted subsystem's variables are in scope here under their
    // model-local `Sub.path.var` spelling (esm-spec §4.7), so an equation of
    // this model over one carries its precision rather than adopting context.
    for (path, et) in subs {
        env.insert(path.clone(), declared_precision(et.as_deref(), document)?);
    }
    // Clone the names out of the map so the equation walk can borrow `model`
    // mutably. The map is one entry per variable, built once per model.
    let equations = std::mem::take(&mut model.equations);
    let annotated = annotate_equations(equations, &env, document);
    let init = model.initialization_equations.take();
    let annotated_init = init.map(|eqs| annotate_equations(eqs, &env, document));
    model.equations = annotated?;
    model.initialization_equations = annotated_init.transpose()?;
    for (_, sub) in model.inline_subsystems_mut() {
        annotate_subsystem(sub, document, &env)?;
    }
    Ok(())
}

/// Annotate the equations of one inline subsystem, and of its own subsystems
/// at any depth.
///
/// A build mounts a subsystem (`flatten`'s subsystem lowering) by splicing its
/// equations into the model
/// with every sibling name prefixed. The markers this pass writes are ordinary
/// operator nodes, so they survive that splice, and the mounted rule `Sub.var`
/// is armed at `precision::of_variable("Sub.var")`.
///
/// `enclosing` is the environment of the component that mounts this one. The
/// names this component's equations resolve locally are exactly the names the
/// mount renames: its own variables and, already prefixed, its nested
/// subsystems' (`Inner.x`). Anything else resolves against `enclosing`, as
/// the mount leaves it unrenamed.
///
/// # Errors
///
/// As [`annotate_model`].
fn annotate_subsystem(
    sub: &mut Model,
    document: Precision,
    enclosing: &HashMap<String, Precision>,
) -> Result<(), CompileError> {
    let mut env = enclosing.clone();
    for (v, var) in &sub.variables {
        env.insert(v.clone(), variable_precision(var, document)?);
    }
    for (p, et) in subsystem_declarations_of(sub) {
        env.insert(p, declared_precision(et.as_deref(), document)?);
    }
    let equations = std::mem::take(&mut sub.equations);
    sub.equations = annotate_equations(equations, &env, document)?;
    let init = sub.initialization_equations.take();
    sub.initialization_equations = init
        .map(|eqs| annotate_equations(eqs, &env, document))
        .transpose()?;
    for (_, inner) in sub.inline_subsystems_mut() {
        annotate_subsystem(inner, document, &env)?;
    }
    Ok(())
}

/// The precision environment `file` declares: its `domain.element_type`, and
/// every `ModelVariable.element_type` under it, keyed by both the bare and the
/// `Model.name` spelling.
///
/// # Errors
///
/// [`CompileError::UnsupportedElementType`] for any spelling that is neither
/// `"Float64"` nor `"Float32"`.
pub fn env_of_file(file: &crate::types::EsmFile) -> Result<Env, CompileError> {
    let document =
        Precision::from_element_type(file.domain.as_ref().and_then(|d| d.element_type.as_deref()))?;
    let vars = match file.models.as_ref() {
        Some(models) => {
            VarPrecisions::from_declarations(&model_declarations(models), document, None)?
        }
        None => VarPrecisions::default(),
    };
    Ok(Env {
        document,
        variables: std::sync::Arc::new(vars),
    })
}

/// The per-model variable declarations [`VarPrecisions::from_declarations`]
/// reads, off a typed document's models.
#[must_use]
pub fn model_declarations(
    models: &indexmap::IndexMap<String, crate::types::Model>,
) -> Vec<crate::precision::ModelDeclarations<'_>> {
    models
        .iter()
        .map(|(mname, model)| crate::precision::ModelDeclarations {
            model: mname,
            variables: model
                .variables
                .iter()
                .map(|(v, d)| (v.as_str(), d.element_type.as_deref()))
                .collect(),
            subsystem_variables: subsystem_declarations_of(model),
        })
        .collect()
}

/// `file` with every equation annotated, or `None` when it declares no
/// per-variable `element_type` and is therefore already what the evaluator
/// should see.
///
/// The `None` arm is what keeps the public build entries free of a
/// whole-document clone: only a document that uses the feature pays for one.
///
/// # Errors
///
/// As [`annotate_model`].
pub fn annotated(
    file: &crate::types::EsmFile,
) -> Result<Option<crate::types::EsmFile>, CompileError> {
    let Some(models) = file.models.as_ref() else {
        return Ok(None);
    };
    let subs: Vec<SubsystemDeclarations> = models.values().map(subsystem_declarations_of).collect();
    if !models
        .values()
        .zip(&subs)
        .any(|(m, s)| declares_element_type(m, s))
    {
        return Ok(None);
    }
    let document =
        Precision::from_element_type(file.domain.as_ref().and_then(|d| d.element_type.as_deref()))?;
    let mut out = file.clone();
    if let Some(models) = out.models.as_mut() {
        annotate_models_with(models, &subs, document)?;
    }
    Ok(Some(out))
}

/// An unspecified model variable in an identity comparison or equality join.
pub(crate) struct KeySite {
    pub path: String,
    pub message: String,
}

pub(crate) fn unspecified_keys(file: &crate::EsmFile) -> Vec<KeySite> {
    if !matches!(
        crate::precision_source(file, None),
        Ok(crate::PrecisionSource::Unspecified)
    ) {
        return Vec::new();
    }
    let (declarations, uses) = key_uses(file, KeyReach::Direct, None);
    uses.into_iter()
        .filter(|u| declarations.get(&u.variable).is_some_and(|d| d.unspecified))
        .map(|u| KeySite {
            message: format!(
                "{} has unspecified precision in {} at {}",
                u.variable, u.op, u.path
            ),
            path: u.path,
        })
        .collect()
}

/// The raw values a host supplies for a build's inputs, before any rounding.
pub(crate) struct HostValues<'h> {
    /// Scalar overrides (`ProblemOptions.p`), which reach scalar parameters.
    pub scalars: &'h HashMap<String, f64>,
    /// The compiled RHS also reads scalars using qualified precedence.
    pub qualified_rhs: bool,
    /// Arrays (`const_arrays`, and arrays already bound as inline defaults),
    /// which reach shaped parameters. The first entry for a key wins.
    pub arrays: Vec<(&'h str, &'h ndarray::ArrayD<f64>)>,
}

/// Refuse a binary32 key whose build-time values binary32 cannot all represent
/// (esm-spec §11.3.3 P8, `key_precision_insufficient`).
///
/// The variables checked are those whose value reaches an exact key
/// comparison ([`KeyReach::Operand`]): a `join.on` column, and every variable
/// read in an operand of `==` or `!=`, through arithmetic as well as directly,
/// so `(a + 0) == b` checks `a` as `a == b` does.
///
/// Reads the precision environment the caller armed
/// ([`crate::precision::of_variable`]). A key's build-time values here are
/// what the host supplies for it (`host`, which wins), else its declared
/// inline `default`, else the literal of a `const` equation defining it. A
/// key with none of these (a state) is outside the rule. Data a source
/// supplies later is checked where it is rounded on ingress
/// ([`crate::precision::refuse_inexact_key`]), against the binary32 key
/// variables this returns, by their fully scoped names only: a same-named
/// variable of another model is a different variable.
///
/// A host value is checked at the variable the build gives it to
/// ([`host_values_by_variable`]).
///
/// # Errors
///
/// The first key binary32 cannot represent.
pub(crate) fn insufficient_keys(
    file: &crate::EsmFile,
    model: Option<&str>,
    isolated_model: Option<&str>,
    host: &HostValues<'_>,
) -> Result<HashSet<String>, KeySite> {
    let (declarations, uses) = key_uses(file, KeyReach::Operand, isolated_model);
    let host_of = host_values_by_variable(&declarations, model, host);
    let qualified_scalars: HashMap<_, _> = if host.qualified_rhs && model.is_some() {
        route(
            &declarations,
            None,
            HostInput::Scalar,
            host.scalars.keys().map(String::as_str),
        )
        .collect()
    } else {
        HashMap::new()
    };
    let mut seen = HashSet::new();
    for u in uses {
        if !crate::precision::of_variable(&u.variable).is_f32() || seen.contains(&u.variable) {
            continue;
        }
        seen.insert(u.variable.clone());
        let Some(decl) = declarations.get(&u.variable) else {
            continue;
        };
        let inexact = |v: &f64| v.is_finite() && f64::from(*v as f32) != *v;
        let Some(bad) = (match host_of.get(&u.variable) {
            Some(HostValue::Scalar(value)) => Some(*value).filter(inexact),
            Some(HostValue::Array(array)) => array.iter().copied().find(inexact),
            None => decl.literal_values().into_iter().flatten().find(inexact),
        })
        .or_else(|| {
            qualified_scalars
                .get(&u.variable)
                .map(|key| host.scalars[*key])
                .filter(inexact)
        }) else {
            continue;
        };
        return Err(KeySite {
            message: format!(
                "key_precision_insufficient: {} is binary32 and holds {bad}, which binary32 \
                 cannot represent (it would round to {}), in {} at {}; {} (esm-spec §11.3.3 P8)",
                u.variable,
                f64::from(bad as f32),
                u.op,
                u.path,
                crate::precision::PRECISION_REMEDY
            ),
            path: u.path,
        });
    }
    Ok(seen)
}

/// Each fully scoped name of `declarations` mapped to the raw host values
/// the build gives it.
///
/// Routed as the build routes them: a scalar override among the scalar
/// parameters ([`crate::simulate::is_scalar_parameter`]), an array among the
/// shaped ones ([`crate::problem::is_shaped_parameter`]), each by the
/// resolver of the build's spelling ([`crate::simulate::Spelling::resolver`]):
/// `model`'s names when it is built alone, else the whole document's. So a
/// same-named variable that no host value can reach neither hides a key's
/// override nor takes it, and an exact key shadows a suffix key for the same
/// variable. A key set the resolver refuses is refused by the build too, and
/// is not read here.
fn host_values_by_variable<'h>(
    declarations: &HashMap<String, KeyDecl<'_>>,
    model: Option<&str>,
    host: &HostValues<'h>,
) -> HashMap<String, HostValue<'h>> {
    let mut arrays: HashMap<&str, &ndarray::ArrayD<f64>> = HashMap::new();
    for (k, a) in &host.arrays {
        arrays.entry(*k).or_insert(*a);
    }
    let scalar_keys = host.scalars.keys().map(String::as_str);
    let scalars = route(declarations, model, HostInput::Scalar, scalar_keys)
        .map(|(name, key)| (name, HostValue::Scalar(host.scalars[key])));
    let arrays = route(
        declarations,
        model,
        HostInput::Array,
        arrays.keys().copied(),
    )
    .map(|(name, key)| (name, HostValue::Array(arrays[key])));
    scalars.chain(arrays).collect()
}

enum HostValue<'h> {
    Scalar(f64),
    Array(&'h ndarray::ArrayD<f64>),
}

/// `keys` routed onto the declarations `input` can supply, as
/// [`host_values_by_variable`] routes them: each fully scoped name with the
/// key that supplies it.
fn route<'k>(
    declarations: &HashMap<String, KeyDecl<'_>>,
    model: Option<&str>,
    input: HostInput,
    keys: impl IntoIterator<Item = &'k str>,
) -> impl Iterator<Item = (String, &'k str)> {
    use crate::simulate::Spelling;
    let (spelling, prefix) = match model {
        Some(m) => (Spelling::ModelLocal(m.to_string()), format!("{m}.")),
        None => (Spelling::Qualified, String::new()),
    };
    let local = |n: &String| n.strip_prefix(prefix.as_str()).map(str::to_string);
    let scope: Vec<String> = declarations.keys().filter_map(local).collect();
    let names: Vec<String> = declarations
        .iter()
        .filter(|(_, d)| d.input == Some(input))
        .filter_map(|(n, _)| local(n))
        .collect();
    spelling
        .resolver(
            names.iter().map(String::as_str),
            scope.iter().map(String::as_str),
        )
        .canonical(keys)
        .unwrap_or_default()
        .into_iter()
        .map(move |(name, key)| (format!("{prefix}{name}"), key))
}

/// Which host input can give a declared variable its value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HostInput {
    /// A scalar override.
    Scalar,
    /// A supplied array.
    Array,
}

impl HostInput {
    fn of(var: &crate::types::ModelVariable) -> Option<Self> {
        if crate::simulate::is_scalar_parameter(var) {
            Some(HostInput::Scalar)
        } else if crate::problem::is_shaped_parameter(var) {
            Some(HostInput::Array)
        } else {
            None
        }
    }
}

/// What [`key_uses`] knows of one declared name.
struct KeyDecl<'a> {
    /// No `element_type` on the declaration.
    unspecified: bool,
    /// The host input that can supply it, if any.
    input: Option<HostInput>,
    /// The declared inline `default`, if any.
    default: Option<&'a crate::types::InlineValue>,
    /// The right-hand side of the equation defining it, if any.
    definition: Option<&'a Expr>,
}

impl KeyDecl<'_> {
    /// The document's own build-time values: the inline `default`, else a
    /// `const` definition's literal.
    fn literal_values(&self) -> Option<Vec<f64>> {
        if let Some(d) = self.default {
            return d.to_dense().ok().map(|(_, v)| v);
        }
        let Some(Expr::Operator(node)) = self.definition else {
            return None;
        };
        if node.op != "const" {
            return None;
        }
        fn walk(v: &serde_json::Value, out: &mut Vec<f64>) {
            match v {
                serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                serde_json::Value::Number(n) => out.extend(n.as_f64()),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(&node.value.as_ref()?.to_json(), &mut out);
        Some(out)
    }
}

/// One variable used directly as a key (see [`visit_keys`]).
struct KeyUse {
    variable: String,
    path: String,
    op: String,
}

/// Which variables of an equality operand count as used as a key.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyReach {
    /// The operand itself is the variable, or an indexed read of it.
    Direct,
    /// Every variable read anywhere in the operand, arithmetic included,
    /// except inside a nested comparison or logical operator (which hands the
    /// operand an exact 0/1 flag, not the variable's value; a nested `==` or
    /// `!=` is a key comparison of its own) and except a name a node in the
    /// operand binds.
    Operand,
}

/// Every declared name of `file` keyed by its full (component-path) name, and
/// every use of one as a key, as `reach` counts it. When building a model
/// alone, visit only that model and its subsystem tree.
fn key_uses<'a>(
    file: &'a crate::EsmFile,
    reach: KeyReach,
    isolated_model: Option<&str>,
) -> (HashMap<String, KeyDecl<'a>>, Vec<KeyUse>) {
    let mut declarations = HashMap::new();
    let mut expressions = Vec::new();
    for (name, model) in file.models.iter().flatten() {
        if isolated_model.is_some_and(|selected| selected != name) {
            continue;
        }
        let pointer = format!("/models/{}", crate::json_visit::pointer_token(name));
        for component in component_tree(model, name, &pointer, TreeOrder::Declared) {
            let model = component.component;
            for (name, var) in &model.variables {
                let definition = model.equations.iter().find_map(|eq| {
                    matches!(&eq.lhs, Expr::Variable(v) if v == name).then_some(&eq.rhs)
                });
                declarations.insert(
                    format!("{}.{name}", component.path),
                    KeyDecl {
                        unspecified: var.element_type.is_none(),
                        input: HostInput::of(var),
                        default: var.default.as_ref(),
                        definition,
                    },
                );
            }
            collect_equation_key_sites(
                &mut expressions,
                &component.path,
                &component.pointer,
                "equations",
                &model.equations,
            );
            if let Some(init) = &model.initialization_equations {
                collect_equation_key_sites(
                    &mut expressions,
                    &component.path,
                    &component.pointer,
                    "initialization_equations",
                    init,
                );
            }
        }
    }
    for (name, system) in file
        .reaction_systems
        .iter()
        .filter(|_| isolated_model.is_none())
        .flatten()
    {
        let pointer = format!(
            "/reaction_systems/{}",
            crate::json_visit::pointer_token(name)
        );
        for component in component_tree(system, name, &pointer, TreeOrder::Declared) {
            let system = component.component;
            for (name, input) in system.species.keys().map(|n| (n, None)).chain(
                system
                    .parameters
                    .keys()
                    .map(|n| (n, Some(HostInput::Scalar))),
            ) {
                declarations.insert(
                    format!("{}.{name}", component.path),
                    KeyDecl {
                        unspecified: true,
                        input,
                        default: None,
                        definition: None,
                    },
                );
            }
            for (i, reaction) in system.reactions.iter().enumerate() {
                expressions.push((
                    component.path.clone(),
                    format!("{}/reactions/{i}/rate", component.pointer),
                    Cow::Borrowed(&reaction.rate),
                ));
            }
            if let Some(eq) = &system.constraint_equations {
                collect_equation_key_sites(
                    &mut expressions,
                    &component.path,
                    &component.pointer,
                    "constraint_equations",
                    eq,
                );
            }
        }
    }
    let mut uses = Vec::new();
    let mut registries: HashMap<String, KeyOperators> = HashMap::new();
    for (scope, path, expr) in expressions {
        let operators =
            (reach == KeyReach::Operand && file.component_templates.is_some()).then(|| {
                let section = path.split('/').nth(1).unwrap_or_default();
                let top = scope.split('.').next().unwrap_or(&scope);
                &*registries
                    .entry(format!("{section}.{top}"))
                    .or_insert_with_key(|key| {
                        KeyOperators::new(Instances::new(file.component_operators(key)))
                    })
            });
        let mut record = |key: &str, op: &str, _: &[&str]| {
            let local = format!("{scope}.{key}");
            let variable = if declarations.contains_key(&local) {
                local
            } else if declarations.contains_key(key) {
                key.to_string()
            } else {
                return;
            };
            uses.push(KeyUse {
                variable,
                path: path.clone(),
                op: op.to_string(),
            });
        };
        visit_keys(&expr, reach, operators, &mut Vec::new(), &mut record);
    }
    (declarations, uses)
}

fn collect_equation_key_sites<'a>(
    expressions: &mut Vec<(String, String, Cow<'a, Expr>)>,
    scope: &str,
    pointer: &str,
    block: &str,
    equations: &'a [Equation],
) {
    for (i, eq) in equations.iter().enumerate() {
        let rhs = crate::binders::in_left_hand_frame(&eq.lhs, &eq.rhs);
        for (side, expr) in [("lhs", Cow::Borrowed(&eq.lhs)), ("rhs", rhs)] {
            expressions.push((
                scope.to_owned(),
                format!("{pointer}/{block}/{i}/{side}"),
                expr,
            ));
        }
    }
}

/// A component's operator instances, with what each instance body does with
/// keys summarized once ([`KeySummary`]).
///
/// A reference is followed through its summary and its bindings, each binding
/// walked once however often the body reads its parameter. Walking the body
/// with the bindings substituted instead re-walks a binding at every read,
/// which compounds through nested references: an interpolation whose query
/// is itself an interpolation multiplies the reads of every level.
struct KeyOperators {
    instances: Instances,
    summaries: std::cell::RefCell<HashMap<usize, Arc<KeySummary>>>,
}

/// What one instance body does with keys, its parameters left unbound: the
/// names it uses as keys, each with the operator using it, and the names its
/// value reads ([`operand_reads`]). A parameter among them stands for what
/// its binding reads at the reference.
struct KeySummary {
    /// Kept so the address the summary is cached under is never reused.
    _instance: Arc<crate::operator_refs::CallInstance>,
    keys: BTreeMap<(String, String), BTreeSet<String>>,
    reads: BTreeMap<String, BTreeSet<String>>,
}

impl KeyOperators {
    fn new(instances: Instances) -> Self {
        KeyOperators {
            instances,
            summaries: Default::default(),
        }
    }

    /// The reference `node` makes, its instance, and that instance's summary;
    /// `None` when `node` is no reference or names no instance.
    fn follow<'n>(
        &self,
        node: &'n ExpressionNode,
    ) -> Option<(
        crate::operator_refs::Reference<'n>,
        Arc<crate::operator_refs::CallInstance>,
        Arc<KeySummary>,
    )> {
        let reference = reference_node(node)?;
        let instance = self.instances.instance(&reference).ok()?;
        let addr = Arc::as_ptr(&instance) as usize;
        if let Some(s) = self.summaries.borrow().get(&addr) {
            return Some((reference, instance, Arc::clone(s)));
        }
        let mut keys = BTreeMap::new();
        visit_keys(
            &instance.body,
            KeyReach::Operand,
            Some(self),
            &mut Vec::new(),
            &mut |name, op, bound| capture(&mut keys, (name.to_string(), op.to_string()), bound),
        );
        let mut reads = BTreeMap::new();
        operand_reads(
            &instance.body,
            Some(self),
            &mut Vec::new(),
            &mut |name, bound| {
                capture(&mut reads, name.to_string(), bound);
            },
        );
        let summary = Arc::new(KeySummary {
            _instance: Arc::clone(&instance),
            keys,
            reads,
        });
        self.summaries
            .borrow_mut()
            .insert(addr, Arc::clone(&summary));
        Some((reference, instance, summary))
    }
}

/// A binding's read is captured only by symbols in scope at every use.
fn capture<K: Ord>(sites: &mut BTreeMap<K, BTreeSet<String>>, key: K, bound: &[&str]) {
    sites
        .entry(key)
        .and_modify(|captured| captured.retain(|b| bound.contains(&b.as_str())))
        .or_insert_with(|| bound.iter().map(|b| b.to_string()).collect());
}

/// The binding `reference` gives the parameter `name` of `instance` as the
/// body reads it: `None` for a name the body reads free, and for an instance
/// parameter, whose literal is already part of the instance body.
fn binding_of<'n>(
    reference: &crate::operator_refs::Reference<'n>,
    instance: &crate::operator_refs::CallInstance,
    name: &str,
) -> Option<&'n Expr> {
    if !instance.is_param(name) || instance.instance_params.iter().any(|p| p == name) {
        return None;
    }
    reference.binding(name)
}

/// Visit the variables used as keys, as `reach` counts them. Under
/// [`KeyReach::Direct`] an indexed read carries its array's identity and an
/// arithmetic operand yields a value instead.
///
/// A reference to an operator of `operators` uses as keys what its body does
/// ([`KeySummary::keys`]), a parameter's binding read with the loop symbols
/// that capture it at those sites. Each binding the body reads is also walked
/// for keys of its own.
fn visit_keys<'a>(
    expr: &'a Expr,
    reach: KeyReach,
    operators: Option<&KeyOperators>,
    bound: &mut Vec<&'a str>,
    visit: &mut dyn FnMut(&str, &str, &[&str]),
) {
    let Expr::Operator(node) = expr else { return };
    if let Some(ops) = operators
        && let Some((reference, instance, summary)) = ops.follow(node)
    {
        for ((name, op), captures) in &summary.keys {
            match binding_of(&reference, &instance, name) {
                Some(b) => {
                    let mut scope = bound
                        .iter()
                        .copied()
                        .chain(captures.iter().map(String::as_str))
                        .collect();
                    operand_reads(b, operators, &mut scope, &mut |n, bound| {
                        visit(n, op, bound)
                    });
                }
                None if !bound.contains(&name.as_str()) => visit(name, op, bound),
                None => {}
            }
        }
        let reads = instance.reads(&ops.instances);
        let captures = &reads.captures;
        for p in &reads.params {
            if let Some(b) = binding_of(&reference, &instance, p) {
                let mut scope = bound
                    .iter()
                    .copied()
                    .chain(captures.get(p).into_iter().flatten().map(String::as_str))
                    .collect();
                visit_keys(b, reach, operators, &mut scope, visit);
            }
        }
        return;
    }
    let outer = bound.len();
    push_binders(node, bound);
    if matches!(node.op.as_str(), "==" | "!=") {
        for arg in &node.args {
            match reach {
                KeyReach::Direct => {
                    if let Some(name) = direct_key(arg)
                        && !bound.contains(&name)
                    {
                        visit(name, &node.op, bound);
                    }
                }
                KeyReach::Operand => {
                    operand_reads(arg, operators, bound, &mut |name, bound| {
                        visit(name, &node.op, bound)
                    });
                }
            }
        }
    }
    for clause in node.join.iter().flatten() {
        for name in clause.on.iter().flatten() {
            visit(name, "join.on", bound);
        }
    }
    node.for_each_child(&mut |child| visit_keys(child, reach, operators, bound, visit));
    bound.truncate(outer);
}

/// The names `node` binds for its children: range and output symbols, and an
/// integration variable.
fn push_binders<'a>(node: &'a ExpressionNode, bound: &mut Vec<&'a str>) {
    bound.extend(
        node.ranges
            .iter()
            .flat_map(|ranges| ranges.keys().map(String::as_str)),
    );
    bound.extend(node.output_idx.iter().flatten().map(String::as_str));
    bound.extend(node.int_var.as_deref());
}

/// The variable an equality operand is, directly or as an indexed read of it.
fn direct_key(mut arg: &Expr) -> Option<&str> {
    while let Expr::Operator(index) = arg {
        if !matches!(index.op.as_str(), "index" | MARKER_OP) {
            return None;
        }
        arg = index.args.first()?;
    }
    match arg {
        Expr::Variable(name) => Some(name),
        _ => None,
    }
}

/// Every variable read in the equality operand `expr` ([`KeyReach::Operand`]),
/// through a reference as [`visit_keys`] follows one.
fn operand_reads<'a>(
    expr: &'a Expr,
    operators: Option<&KeyOperators>,
    bound: &mut Vec<&'a str>,
    visit: &mut dyn FnMut(&str, &[&str]),
) {
    match expr {
        Expr::Variable(name) if !bound.contains(&name.as_str()) => visit(name, bound),
        Expr::Operator(node) if !is_predicate_op(&node.op) => {
            if let Some(ops) = operators
                && let Some((reference, instance, summary)) = ops.follow(node)
            {
                for (name, captures) in &summary.reads {
                    match binding_of(&reference, &instance, name) {
                        Some(b) => {
                            let mut scope = bound
                                .iter()
                                .copied()
                                .chain(captures.iter().map(String::as_str))
                                .collect();
                            operand_reads(b, operators, &mut scope, visit);
                        }
                        None if !bound.contains(&name.as_str()) => visit(name, bound),
                        None => {}
                    }
                }
                return;
            }
            let outer = bound.len();
            push_binders(node, bound);
            node.for_each_child(&mut |child| operand_reads(child, operators, bound, visit));
            bound.truncate(outer);
        }
        _ => {}
    }
}

/// Check a FLATTENED system's equations for `mixed_element_type` (esm-spec
/// §11.3.1).
///
/// The per-model pass ([`annotate_models`]) runs before flattening, one model at
/// a time, so it cannot see what a coupling does across models: a
/// `variable_map` that feeds a mounted binary32 quantity into a binary64
/// model's parameter produces, after flattening, an equation mixing the two —
/// and without this check it evaluated silently in the rule's precision
/// (§4.7 "Working precision crosses a mount"). A no-op, with no walk at all,
/// when no flattened variable declares an `element_type`.
///
/// # Errors
///
/// [`CompileError::MixedElementType`] naming both variables, or
/// [`CompileError::UnsupportedElementType`] for a bad spelling.
pub fn check_flattened(flat: &crate::flatten::FlattenedSystem) -> Result<(), CompileError> {
    let registries = [
        &flat.state_variables,
        &flat.parameters,
        &flat.observed_variables,
        &flat.algebraic_variables,
        &flat.brownian_parameters,
        &flat.discrete_parameters,
    ];
    if !registries
        .iter()
        .any(|r| r.values().any(|v| v.element_type.is_some()))
    {
        return Ok(());
    }
    let document =
        Precision::from_element_type(flat.domain.as_ref().and_then(|d| d.element_type.as_deref()))?;
    let mut env: HashMap<String, Precision> = HashMap::new();
    for r in registries {
        for (name, var) in r {
            env.insert(name.clone(), variable_precision(var, document)?);
        }
    }
    for eq in &flat.equations {
        annotate_equation(eq.clone(), &env, document)?;
    }
    Ok(())
}

fn annotate_equations(
    equations: Vec<Equation>,
    env: &HashMap<String, Precision>,
    document: Precision,
) -> Result<Vec<Equation>, CompileError> {
    equations
        .into_iter()
        .map(|eq| annotate_equation(eq, env, document))
        .collect()
}

fn annotate_equation(
    mut eq: Equation,
    env: &HashMap<String, Precision>,
    document: Precision,
) -> Result<Equation, CompileError> {
    // The store's precision is the left-hand side's. `D(u, t)` and other
    // structural left-hand sides resolve through the same walk: their variable
    // leaf is what carries the declaration.
    let (lhs_src, _) = infer(&eq.lhs, env)?;
    let target = lhs_src.map_or(document, |s| s.prec);
    let lhs_name = lhs_src.map_or("the left-hand side", |s| s.var).to_string();

    let (rhs_src, rhs) = infer(&eq.rhs, env)?;
    if let Some(src) = rhs_src
        && src.prec != target
    {
        return Err(CompileError::MixedElementType {
            op: "equation".to_string(),
            lhs_name,
            lhs_type: target.element_type().to_string(),
            rhs_name: src.var.to_string(),
            rhs_type: src.prec.element_type().to_string(),
        });
    }
    // NO marker at the equation root. An equation's precision is its left-hand
    // side's, and it is carried by the RULE the equation compiles to
    // (`precision::of_variable(rule.var)`), not by a wrapper node — because a
    // wrapper at the root is invisible to the evaluator but very visible to
    // every pass that pattern-matches an equation's right-hand side. Wrapping
    // `out_key ~ aggregate(…)` in one turned the equation from an
    // `AlgebraicRule::ArrayLoop` over an aggregate into a scalar rule over an
    // unrecognised op, and the key came out corrupted for a second reason
    // entirely. Markers therefore appear only INSIDE an expression, where a
    // subtree's precision genuinely differs from the equation's.
    eq.rhs = rhs;
    Ok(eq)
}

/// Infer `expr`'s precision and return it rewritten with boundary markers.
///
/// The returned [`Inferred`] is the precision the subtree hands its PARENT:
/// `None` when the subtree adopts whatever precision surrounds it. The returned
/// `Expr` is self-contained — every internal boundary is already marked — so a
/// caller only has to mark the subtree itself if its own precision differs from
/// the context it is being placed in.
fn infer<'a>(
    expr: &Expr,
    env: &'a HashMap<String, Precision>,
) -> Result<(Inferred<'a>, Expr), CompileError> {
    match expr {
        // A literal has no precision of its own; it adopts its context.
        Expr::Integer(_) | Expr::Number(_) => Ok((None, expr.clone())),
        Expr::Variable(name) => match env.get_key_value(name.as_str()) {
            Some((k, p)) => Ok((
                Some(Source {
                    prec: *p,
                    var: k.as_str(),
                }),
                expr.clone(),
            )),
            // Not a model variable: a loop symbol, `t`, a metaparameter, a
            // relation tag. Context-adopting.
            None => Ok((None, expr.clone())),
        },
        Expr::Operator(node) => infer_op(node, env),
    }
}

fn infer_op<'a>(
    node: &ExpressionNode,
    env: &'a HashMap<String, Precision>,
) -> Result<(Inferred<'a>, Expr), CompileError> {
    // Infer every child first, remembering each one's own precision so a clash
    // can be reported against the operator that joins them.
    let mut children: Vec<(Inferred<'a>, Expr)> = Vec::new();
    let mut err: Option<CompileError> = None;
    let mut collect = |child: &Expr| {
        if err.is_some() {
            return;
        }
        match infer(child, env) {
            Ok(pair) => children.push(pair),
            Err(e) => err = Some(e),
        }
    };
    node.for_each_child(&mut collect);
    if let Some(e) = err {
        return Err(e);
    }

    // The operator's own precision: the one its operands agree on.
    let mut resolved: Inferred<'a> = None;
    for (src, _) in &children {
        let Some(src) = src else { continue };
        match resolved {
            None => resolved = Some(*src),
            Some(prev) if prev.prec == src.prec => {}
            Some(prev) => {
                return Err(CompileError::MixedElementType {
                    op: node.op.clone(),
                    lhs_name: prev.var.to_string(),
                    lhs_type: prev.prec.element_type().to_string(),
                    rhs_name: src.var.to_string(),
                    rhs_type: src.prec.element_type().to_string(),
                });
            }
        }
    }

    // Rebuild the node with the rewritten children, in the same order
    // `for_each_child` visited them.
    let mut rebuilt = node.clone();
    let mut rewritten = children.iter().map(|(_, e)| e.clone());
    rebuilt.for_each_child_mut(&mut |slot: &mut Expr| {
        if let Some(e) = rewritten.next() {
            *slot = e;
        }
    });
    let out = Expr::Operator(Arc::new(rebuilt));

    match resolved {
        // Every operand was context-adopting, and so is the result.
        None => Ok((None, out)),
        Some(src) if is_predicate_op(&node.op) => {
            // The flag it returns is exact in every precision, so the parent is
            // unconstrained — but the comparison itself must run at its
            // operands' precision, or a binary64 key would be narrowed to
            // binary32 before being compared and two distinct keys would test
            // equal. Marked here, because this is exactly the boundary the
            // parent will not create.
            Ok((None, mark(out, src.prec)))
        }
        Some(src) => Ok((Some(src), out)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ModelVariable, VariableType};

    fn var(element_type: Option<&str>) -> ModelVariable {
        ModelVariable {
            var_type: VariableType::Parameter,
            element_type: element_type.map(str::to_string),
            ..Default::default()
        }
    }

    fn model(vars: &[(&str, Option<&str>)], eqs: Vec<Equation>) -> Model {
        let mut m = Model::default();
        for (n, et) in vars {
            m.variables.insert((*n).to_string(), var(*et));
        }
        m.equations = eqs;
        m
    }

    fn eq(lhs: &str, rhs: Expr) -> Equation {
        Equation {
            lhs: Expr::Variable(lhs.to_string()),
            rhs,
            comment: None,
        }
    }

    fn op(name: &str, args: Vec<Expr>) -> Expr {
        Expr::Operator(Arc::new(ExpressionNode {
            op: name.to_string(),
            args,
            ..Default::default()
        }))
    }

    fn v(n: &str) -> Expr {
        Expr::Variable(n.to_string())
    }

    /// Rendered shape of a tree, so a test can assert WHERE a marker landed.
    fn shape(e: &Expr) -> String {
        match e {
            Expr::Integer(i) => i.to_string(),
            Expr::Number(n) => n.to_string(),
            Expr::Variable(s) => s.clone(),
            Expr::Operator(node) => {
                let mut parts = Vec::new();
                node.for_each_child(&mut |c| parts.push(shape(c)));
                let head = match node.name.as_deref() {
                    Some(n) if node.op == MARKER_OP => format!("{}:{n}", node.op),
                    _ => node.op.clone(),
                };
                format!("{head}({})", parts.join(","))
            }
        }
    }

    #[test]
    fn no_declaration_is_a_no_op() {
        let mut m = model(
            &[("a", None), ("b", None)],
            vec![eq("a", op("*", vec![v("b"), Expr::Number(0.1)]))],
        );
        let before = shape(&m.equations[0].rhs);
        annotate_model(&mut m, Precision::Float32).unwrap();
        assert_eq!(shape(&m.equations[0].rhs), before, "no marker inserted");
    }

    #[test]
    fn exempt_arithmetic_is_marked_float64() {
        // `bucket = floor(scc / 1000) * 1000`, every leaf exempt.
        let mut m = model(
            &[("scc", Some("Float64")), ("bucket", Some("Float64"))],
            vec![eq(
                "bucket",
                op(
                    "*",
                    vec![
                        op("floor", vec![op("/", vec![v("scc"), Expr::Integer(1000)])]),
                        Expr::Integer(1000),
                    ],
                ),
            )],
        );
        annotate_model(&mut m, Precision::Float32).unwrap();
        assert_eq!(
            shape(&m.equations[0].rhs),
            "*(floor(/(scc,1000)),1000)",
            "no marker: the equation is uniformly binary64 and the RULE carries \
             that, so every pass that matches on the right-hand side's root \
             still sees the operator it did"
        );
    }

    #[test]
    fn a_predicate_over_exempt_keys_is_marked_inside_a_float32_equation() {
        // `q = quant * (key == 2260007005)`
        let mut m = model(
            &[("q", None), ("quant", None), ("key", Some("Float64"))],
            vec![eq(
                "q",
                op(
                    "*",
                    vec![
                        v("quant"),
                        op("==", vec![v("key"), Expr::Integer(2_260_007_005)]),
                    ],
                ),
            )],
        );
        annotate_model(&mut m, Precision::Float32).unwrap();
        assert_eq!(
            shape(&m.equations[0].rhs),
            "*(quant,__precision:Float64(==(key,2260007005)))",
            "the comparison runs in binary64; the product stays binary32"
        );
    }

    #[test]
    fn mixing_two_element_types_in_one_operator_is_refused() {
        let mut m = model(
            &[("q", None), ("quant", None), ("key", Some("Float64"))],
            vec![eq("q", op("*", vec![v("quant"), v("key")]))],
        );
        let err = annotate_model(&mut m, Precision::Float32).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("quant"), "{msg}");
        assert!(msg.contains("key"), "{msg}");
        assert!(msg.contains("mixed_element_type"), "{msg}");
    }

    #[test]
    fn storing_across_element_types_is_refused() {
        let mut m = model(
            &[("q", Some("Float32")), ("key", Some("Float64"))],
            vec![eq("q", op("+", vec![v("key"), Expr::Integer(1)]))],
        );
        let err = annotate_model(&mut m, Precision::Float64).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("equation"), "{msg}");
        assert!(msg.contains("operands and the destination"), "{msg}");
        assert!(msg.contains("explicit variable declarations"), "{msg}");
        assert!(
            msg.contains("comparison needs matching operand types"),
            "{msg}"
        );
    }

    #[test]
    fn implicit_equation_reports_document_precision_for_literal_lhs() {
        let mut m = model(
            &[("x", Some("Float32"))],
            vec![Equation {
                lhs: Expr::Integer(0),
                rhs: v("x"),
                comment: None,
            }],
        );
        let err = annotate_model(&mut m, Precision::Float64).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("mixed_element_type"), "{msg}");
        assert!(msg.contains("equation"), "{msg}");
        assert!(
            msg.contains("the left-hand side is Float64 and x is Float32"),
            "{msg}"
        );
    }

    #[test]
    fn a_float64_document_can_declare_a_float32_variable() {
        let mut m = model(
            &[("q", Some("Float32")), ("r", Some("Float32"))],
            vec![eq("q", op("*", vec![v("r"), Expr::Number(0.1)]))],
        );
        annotate_model(&mut m, Precision::Float64).unwrap();
        assert_eq!(
            shape(&m.equations[0].rhs),
            "*(r,0.1)",
            "uniformly binary32 inside a binary64 document; the rule carries it"
        );
    }

    #[test]
    fn a_scoped_reference_to_another_model_carries_that_model_s_element_type() {
        // `B.q` is binary32 (the document's) and `key` is binary64: the mix is
        // refused across the model boundary exactly as it is within one. A
        // per-model table would have read `B.q` as an unknown name, treated it
        // as context-adopting, and silently widened it.
        let mut models: indexmap::IndexMap<String, Model> = indexmap::IndexMap::new();
        models.insert(
            "A".to_string(),
            model(
                &[("out", Some("Float64")), ("key", Some("Float64"))],
                vec![eq("out", op("*", vec![v("key"), v("B.q")]))],
            ),
        );
        models.insert("B".to_string(), model(&[("q", None)], vec![]));
        let err = annotate_models(&mut models, Precision::Float32).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("B.q"), "{msg}");
        assert!(msg.contains("key"), "{msg}");
    }

    /// Key discovery follows each operator reference once per binding, not
    /// once per read of its parameter. `fan` reads `x` thirty times, so six
    /// nested references expand to 30⁶ reads of the innermost binding; the
    /// keys there are still found, and found without that walk.
    #[test]
    fn nested_operator_references_are_walked_once_per_binding() {
        use serde_json::{Value, json};
        fn nested(depth: usize, inner: Value) -> Value {
            (0..depth).fold(inner, |x, _| {
                json!({"op": "apply_operator", "args": [], "name": "fan",
                       "bindings": {"x": x}})
            })
        }
        let flag = |key: Value| {
            json!({"op": "ifelse", "args": [
            {"op": "==", "args": [key, 5]}, 1, 0]})
        };
        let doc = json!({
            "esm": "2.6.0", "metadata": {"name": "NestedKeys"},
            "models": {"K": {
                "variables": {
                    "outer": {"type": "parameter", "default": 5},
                    "inner": {"type": "parameter", "default": 5},
                    "a": {"type": "unknown"}, "b": {"type": "unknown"}
                },
                "operators": {"fan": {"params": ["x"], "body":
                    {"op": "+", "args": vec!["x"; 30]}}},
                "equations": [
                    {"lhs": "a", "rhs": flag(nested(6, json!("outer")))},
                    {"lhs": "b", "rhs": nested(6, flag(json!("inner")))}
                ]
            }}
        });
        let file = crate::parse::load_document(&doc).expect("loads");
        let (_, uses) = key_uses(&file, KeyReach::Operand, None);
        let mut keys: Vec<&str> = uses.iter().map(|u| u.variable.as_str()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys, ["K.inner", "K.outer"]);
    }

    #[test]
    fn an_operator_key_binding_can_name_the_loop_it_is_read_in() {
        use serde_json::json;
        let mut doc = json!({
            "esm": "2.6.0", "metadata": {"name": "CapturedKey"},
            "domain": {"element_type": "Float32"},
            "models": {"M": {
                "variables": {
                    "j": {"type": "parameter", "default": 2265007010_i64},
                    "out": {"type": "unknown"}
                },
                "operators": {"count": {"params": ["x"], "body": {
                    "op": "index", "args": [{
                        "op": "faq", "args": [], "output_idx": ["x"], "ranges": {"j": [1, 2]},
                        "expr": {"op": "ifelse", "args": [{"op": "==", "args": ["x", 1]}, 1, 0]}
                    }, 1]
                }}},
                "equations": [{"lhs": "out", "rhs": {
                    "op": "apply_operator", "args": [], "name": "count", "bindings": {"x": "j"}
                }}]
            }}
        });
        let check = |doc: &serde_json::Value| {
            let file = crate::parse::load_document(doc).expect("loads");
            let _precision = crate::precision::enter_env(Precision::Float32, Default::default());
            insufficient_keys(
                &file,
                None,
                None,
                &HostValues {
                    scalars: &HashMap::new(),
                    qualified_rhs: false,
                    arrays: vec![],
                },
            )
        };
        assert!(
            check(&doc)
                .unwrap_or_else(|err| panic!("{}", err.message))
                .is_empty()
        );

        let body = &mut doc["models"]["M"]["operators"]["count"]["body"];
        *body = json!({"op": "+", "args": [body.clone(),
            {"op": "ifelse", "args": [{"op": "==", "args": ["x", 1]}, 1, 0]}
        ]});
        assert!(check(&doc).unwrap_err().message.contains("M.j"));
    }

    #[test]
    fn host_array_routing_borrows_even_a_strided_array() {
        let array = ndarray::arr1(&[1.0, 2.0, 3.0])
            .slice_move(ndarray::s![..;-1])
            .into_dyn();
        let declarations = HashMap::from([(
            "M.codes".to_string(),
            KeyDecl {
                unspecified: true,
                input: Some(HostInput::Array),
                default: None,
                definition: None,
            },
        )]);
        let host = HostValues {
            scalars: &HashMap::new(),
            qualified_rhs: false,
            arrays: vec![("codes", &array)],
        };
        let routed = host_values_by_variable(&declarations, None, &host);
        assert!(matches!(routed["M.codes"], HostValue::Array(a) if std::ptr::eq(a, &array)));
    }

    #[test]
    fn an_unknown_element_type_is_refused() {
        let mut m = model(&[("q", Some("Float16"))], vec![]);
        assert!(annotate_model(&mut m, Precision::Float64).is_err());
    }
}
