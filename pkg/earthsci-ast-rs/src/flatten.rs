//! Coupled system flattening per spec §4.7.5 + §4.7.6 (Rust Core tier).
//!
//! This module implements [`flatten`] — the canonical pipeline that turns an
//! [`EsmFile`] with multiple coupled components into a single [`FlattenedSystem`]
//! with dot-namespaced variables and real [`Expr`]-tree equations.
//!
//! The Rust implementation targets the **Core tier** only. It does NOT inspect
//! `dimension_mapping` declarations at all: there is no `slice` / `project` /
//! `regrid` handling, and no dimension-promotion graph is built. The removed
//! Interface construct (v0.8.0) means dimension-mapping validation via an
//! Interface does not exist, so [`FlattenError::UnsupportedMapping`],
//! [`FlattenError::UnmappedDomain`], [`FlattenError::DomainExtentMismatch`], and
//! [`DimensionPromotionRecord`] stay reserved for cross-language parity —
//! defined so a sibling binding (or a future Rust tier) can raise / populate
//! them under the same names, but never currently constructed by this crate.
//! Two of the former "reserved" variants ARE now raised for cross-binding
//! parity, independent of the removed Interface machinery:
//! [`FlattenError::DomainUnitMismatch`] is the `variable_map` `identity`-transform
//! unit check (mirrors Julia's `_check_variable_map_units`), and
//! [`FlattenError::DimensionPromotion`] is raised by the pointwise spatial lift
//! (esm-spec §10.5) when the grid loop variables cannot be determined (mirrors
//! Julia / Python `DimensionPromotionError`).
//! **Flattening does not refuse a PDE.** An undiscretized spatial operator (a
//! spatial `D` with `wrt != "t"`, or a user op naming an axis in `dim`)
//! flattens like any other, and the spatial axes it names are
//! recorded in [`FlattenedSystem::independent_variables`] by §4.7.6's
//! independent-variable derivation — which is precisely what decides whether a
//! downstream constructor builds an `ODESystem` or a `PDESystem`. This module
//! used to raise
//! [`FlattenError::UnloweredOperator`] here instead; that was this binding's own
//! stricter behaviour, not the format's, and it put Rust alone against Python,
//! Go, TypeScript and §4.7.6 itself.
//!
//! The `unlowered_operator` gate (esm-spec §4.2 / §9.6.8) still applies where
//! discretization is genuinely required: such an operator must be lowered to an
//! `faq` stencil by a `match` rewrite rule (an `expression_templates`
//! discretization applied during the load-time rewrite fixpoint) before it can
//! be EVALUATED, and the scalar and array simulators reject a survivor at
//! compile time with [`crate::compile_error::CompileError::UnloweredOperatorError`].
//! Once discretized, the spatial axis folds into the array index (so §4.7.6
//! derives `["t"]` again) and the system simulates natively through the array-op
//! backend — Rust runs discretized PDEs alongside Julia and Python
//! (CONFORMANCE_SPEC §5.9). A consumer that needs a discretized system up front
//! can demand one with [`reject_unlowered_operators`].

use crate::binders::Binders;
use crate::flatten_refs::for_each_symbol_position;
use crate::operator_refs::InstanceLiterals;
use crate::types::HasSubsystems;
use crate::types::{
    AffectEquation, ContinuousEvent, CouplingEntry, DiscreteEvent, DiscreteEventTrigger, Domain,
    Equation, EsmFile, Expr, ExpressionNode, IndexSet, InlineValue, JoinClause, Model,
    ModelVariable, RangeSpec, ReactionSystem, VariableMapTransform, VariableType,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use thiserror::Error;

mod placeholder;
mod placeholder_axes;
pub(crate) use placeholder::document_intermediates;

// ============================================================================
// Error taxonomy — spec §4.7.6 conflict-detection errors
// ============================================================================

/// Errors raised by [`flatten`] and [`flatten_model`] during spec-compliant
/// coupled-system flattening.
///
/// Variant names are deliberately cross-language-compatible so Julia, Python,
/// and Rust agents can report the same failure using the same error name.
#[derive(Error, Debug)]
pub enum FlattenError {
    /// Two sources define the same state and nothing says which one holds:
    /// a species participates in a reaction AND has an explicit `D(X, t)`
    /// equation with no `operator_compose` rule to merge them, or a state has
    /// more than one initial condition `ic(x)` (esm-libraries-spec §4.7.5
    /// step 4). `species` names the states; `message` says which conflict.
    #[error("[conflicting_derivative] {message}")]
    ConflictingDerivative {
        species: Vec<String>,
        message: String,
    },

    /// Dimension promotion failed.
    ///
    /// Raised by the pointwise spatial lift (esm-spec §10.5) when a lifted
    /// species' operator `makearray` carries no full-rank interior-stencil
    /// `index(...)` gather, so the grid loop variables cannot be determined and
    /// the merged reaction/operator ODE cannot be array-ified onto the operator
    /// grid. Mirrors the Julia / Python `DimensionPromotionError` raised for the
    /// same case (pointwise_lift.jl / shape_promotion.jl, flatten.py). The
    /// removed Interface / `dimension_mapping` promotion graph (v0.8.0) never
    /// raised it; this crate still builds no such graph.
    #[error("Dimension promotion failed: {message}")]
    DimensionPromotion { message: String },

    /// Two systems of differing dimensionality were coupled without an
    /// `Interface` naming their dimension mapping.
    ///
    /// **Reserved / parity-only — never currently raised.** This crate does not
    /// compare system dimensionality or resolve Interfaces, so it never
    /// constructs this variant; defined for cross-language parity.
    #[error(
        "Unmapped domain: systems {systems:?} have different dimensionality but no Interface defines their dimension mapping; candidate target domains: {candidate_targets:?}"
    )]
    UnmappedDomain {
        systems: Vec<String>,
        candidate_targets: Vec<String>,
    },

    /// The channel for a `dimension_mapping` type unsupported at the current
    /// (Rust Core) tier — e.g. `"slice"`, `"project"`, `"regrid"`.
    ///
    /// **Reserved / parity-only — never currently raised.** This crate never
    /// inspects `dimension_mapping` declarations, so it does not construct this
    /// variant; it exists so a sibling binding (or a future Rust tier) reports
    /// the same failure under the same name. An unlowered spatial operator is
    /// not rejected by [`flatten`] at all — §4.7.6 records the axis it names in
    /// [`FlattenedSystem::independent_variables`] instead.
    #[error(
        "Unsupported mapping type '{mapping_type}' at Rust Core tier (supported: broadcast, identity). Reason: {reason}"
    )]
    UnsupportedMapping {
        mapping_type: String,
        reason: String,
    },

    /// A rewrite-target operator (a spatial / right-hand-side `D`, `integral`,
    /// or a user op) survived
    /// into a position that REQUIRES it to have been lowered to a stencil by a
    /// `match` rewrite rule (esm-spec §4.2 / §9.6.8).
    ///
    /// [`flatten`] does not raise this: a PDE is a legitimate flattened system
    /// (§4.7.6 records its spatial axes in
    /// [`FlattenedSystem::independent_variables`]). It is raised by
    /// [`reject_unlowered_operators`], the explicit check a consumer that needs
    /// a DISCRETIZED system runs; the scalar / array simulators enforce the same
    /// rule at compile time and surface the same uniform `unlowered_operator`
    /// code via [`crate::compile_error::CompileError::UnloweredOperatorError`].
    #[error(
        "unlowered_operator: rewrite-target operator '{op}' reached compilation without being \
         lowered to a stencil by a rewrite rule (esm-spec §4.2 / §9.6.8). Discretization rules \
         live in EarthSciDiscretizations, not this format."
    )]
    UnloweredOperator { op: String },

    /// A `variable_map` `identity` transform bridges two variables that carry
    /// declared, non-empty, and DIFFERING unit strings (esm-spec §10.4).
    ///
    /// Raised by the identity-transform unit check (mirrors Julia's
    /// `_check_variable_map_units`, coupling_apply.jl): an `identity` map asserts
    /// the `from` and `to` variables are the same quantity, so incompatible
    /// declared units are a modeling error. `param_to_var` / `conversion_factor`
    /// / expression transforms are exempt, and a missing or empty unit on either
    /// side is the valid (unchecked) case. `variable` names the entry's `from`.
    #[error(
        "Domain unit mismatch on variable '{variable}': source units '{source_units}' vs target units '{target_units}'"
    )]
    DomainUnitMismatch {
        variable: String,
        source_units: String,
        target_units: String,
    },

    /// Coordinate extent mismatch on a shared independent variable under the
    /// `identity` mapping.
    ///
    /// **Reserved / parity-only — never currently raised.** This crate performs
    /// no coordinate-extent checking; defined for cross-language parity.
    #[error("Domain extent mismatch on independent variable '{variable}' under identity mapping")]
    DomainExtentMismatch { variable: String },

    /// A slice coordinate lies outside the source domain.
    ///
    /// Defined for cross-language parity; only raised if `slice` is ever
    /// implemented in a future Rust tier upgrade.
    #[error(
        "Slice out of domain: slice coordinate '{coordinate}' = {value} lies outside the source domain extent"
    )]
    SliceOutOfDomain { coordinate: String, value: String },

    /// A cyclic promotion graph was detected (A promotes to B, B promotes
    /// back to A on a different axis).
    ///
    /// Defined for cross-language parity. Not raised by Core-tier Rust
    /// because no promotion graph is built.
    #[error("Cyclic promotion detected involving variables {variables:?}")]
    CyclicPromotion { variables: Vec<String> },

    /// A `variable_map` expression transform carries a `factor` — the
    /// expression spells its own arithmetic, so a separate scaling slot is a
    /// modeling error (esm-spec §10.4). Mirrors the Julia / Python
    /// construction-time rejection.
    #[error(
        "variable_map({from} -> {to}): an expression `transform` takes no `factor` (fold the scaling into the expression)"
    )]
    VariableMapFactorWithExpression { from: String, to: String },

    /// A `variable_map` expression transform does not reference the entry's
    /// `from` variable — the data-flow edge the entry declares (esm-spec
    /// §10.4).
    #[error(
        "{code}: {pointer}: variable_map({from} -> {to}): expression transform does not reference the entry's 'from' variable '{from}' (esm-spec §10.4)",
        code = crate::diagnostic::codes::VARIABLE_MAP_TRANSFORM_MISSING_FROM
    )]
    VariableMapExpressionMissingFrom {
        from: String,
        to: String,
        /// The transform's JSON pointer, `/coupling/<i>/transform`.
        pointer: String,
    },

    /// A `variable_map` expression transform reads a bare name that is not
    /// a loop symbol the transform binds and not the independent variable:
    /// every other name in a transform MUST be fully scoped (esm-spec §10.4).
    #[error(
        "{code}: {pointer}: variable_map({from} -> {to}): the expression transform reads '{name}', which is not fully scoped (`System.var`), not a loop symbol the transform binds, and not the independent variable (esm-spec §10.4)",
        code = crate::diagnostic::codes::UNDEFINED_VARIABLE
    )]
    VariableMapTransformUnscopedReference {
        from: String,
        to: String,
        /// The bare name.
        name: String,
        /// The transform's JSON pointer, `/coupling/<i>/transform`.
        pointer: String,
    },

    /// A `couple` connector equation's `expression` reads a bare name that is
    /// not a loop symbol the expression binds and not the independent
    /// variable: a connector expression follows the transform rule, so every
    /// other name MUST be fully scoped (esm-spec §10.3, §10.4).
    #[error(
        "{code}: {pointer}: couple({systems}): the connector expression reads '{name}', which is not fully scoped (`System.var`), not a loop symbol the expression binds, and not the independent variable (esm-spec §10.3)",
        code = crate::diagnostic::codes::UNDEFINED_VARIABLE
    )]
    ConnectorExpressionUnscopedReference {
        /// The coupled systems, comma-joined.
        systems: String,
        /// The bare name.
        name: String,
        /// The expression's JSON pointer,
        /// `/coupling/<i>/connector/equations/<j>/expression`.
        pointer: String,
    },

    /// A `variable_map` endpoint names nothing the flattened system carries
    /// (esm-spec §4.6, §10.4).
    ///
    /// Both halves of the entry are load-bearing and both used to fail
    /// SILENTLY. A `to` that resolves to no parameter is simply never
    /// promoted: the document declares a coupling, the target keeps its
    /// declared default, and nothing downstream can tell "applied" from
    /// "ignored". A `from` that resolves to nothing is worse — the
    /// substitution still runs, so every consumer of `to` is rewritten to a
    /// name no table binds, and the run produces NaN instead of a diagnostic.
    ///
    /// Same reasoning as [`FlattenError::CoupleMultiplicativeNoTendency`]: a
    /// coupling mis-specification must not have the one outcome that looks
    /// like success.
    ///
    /// A `from` whose owner is a `data_sources` key is NOT exempt: a data
    /// source is not a coupling endpoint (esm-spec §8), so a field it serves is
    /// reached through the data-fed parameter that names it in `update.from`.
    #[error(
        "variable_map({from} -> {to}): the '{side}' endpoint '{endpoint}' resolves to no variable, \
         parameter or observed in the flattened system (esm-spec §4.6, §10.4). A scoped reference \
         walks EVERY dot-separated segment, so a subsystem endpoint is spelled \
         '<Model>.<Subsystem>.<name>'."
    )]
    VariableMapUnresolvedEndpoint {
        from: String,
        to: String,
        side: String,
        endpoint: String,
    },

    /// A chain of parameter replacements has no surviving source.
    #[error("variable_map: cyclic chain through '{variable}' has no surviving source")]
    VariableMapCycle { variable: String },

    /// A data-fed `variable_map` source's declared shape differs from the
    /// shaped target it replaces (esm-libraries-spec §4.7.3). Python's
    /// `VariableMapShapeConflictError`.
    ///
    /// The parameter that survives a `param_to_var` / `conversion_factor` edge
    /// is the SOURCE's own declaration, and the rewritten equations index it
    /// the way the target was declared. A source that declares a `shape` —
    /// `[]`, a scalar buffer, included — must declare the target's; a source
    /// that declares none takes the first shaped target's, so every further
    /// target must declare that same one (`took_shape` is then `true` and
    /// `source_shape` is the shape it took). Taking either shape silently
    /// would leave equations indexing a parameter of the wrong rank, or — with
    /// one source feeding two targets — make the result depend on coupling
    /// order.
    #[error("{}", shape_conflict_message(.from, .to, .source_shape, .target_shape, *.took_shape))]
    VariableMapShapeConflict {
        from: String,
        to: String,
        source_shape: Vec<String>,
        target_shape: Vec<String>,
        took_shape: bool,
    },

    /// Wrapped reaction-lowering failure.
    #[error("Reaction lowering failed: {0}")]
    Reaction(#[from] crate::reactions::DeriveError),

    /// A `coupling_import` entry failed to resolve or expand (esm-spec
    /// §10.9–§10.11). Carries the stable diagnostic `code` + message.
    #[error("{0}")]
    CouplingImport(#[from] crate::diagnostic::DiagnosticError),

    /// A `couple` connector equation carried an `lhs`/`rhs` that was absent or
    /// failed to deserialize as an [`Expr`] (esm-spec §4.7.2). Rather than
    /// silently dropping the malformed equation, flattening reports it so the
    /// coupling is not quietly degraded.
    #[error(
        "Malformed connector equation in couple({systems}): '{side}' is absent or did not deserialize as an expression"
    )]
    MalformedConnectorEquation { systems: String, side: String },

    /// A `couple` connector equation applies the `multiplicative` transform to
    /// a `to` target that has NO `D(to)` tendency in the flattened system — a
    /// parameter, an observed, an algebraic unknown, or an undefined name
    /// (esm-spec §10.3, esm-libraries-spec §4.7.2).
    ///
    /// Both sections define `multiplicative` against the target's EXISTING ODE
    /// right-hand side, so with no tendency there is nothing to multiply and
    /// the operation has no meaning. Rust used to SKIP the connector equation
    /// in that case, which is the one outcome a coupling mis-specification must
    /// not have: the document declares a coupling, the flattened system carries
    /// no trace of it, and nothing downstream can distinguish "applied" from
    /// "ignored".
    ///
    /// `additive` is refused in the same situation, with
    /// [`FlattenError::CoupleAdditiveNoTendency`].
    #[error(
        "couple_multiplicative_no_tendency: couple connector 'multiplicative' transform targets \
         '{target}', which has no tendency (D({target})) to multiply (esm-spec §10.3). To scale a \
         constant parameter by a factor, use a variable_map entry with an Expression transform \
         (esm-spec §10.4) instead."
    )]
    CoupleMultiplicativeNoTendency { target: String },

    /// A `couple` connector equation applies the `additive` transform (the
    /// default when `transform` is absent or empty) to a `to` target that has
    /// NO `D(to)` tendency in the flattened system — a parameter, an observed,
    /// an algebraic unknown, an unknown with no equation, or an undefined name
    /// (esm-spec §10.3, esm-libraries-spec §4.7.2).
    ///
    /// `additive` is defined against the target's EXISTING ODE right-hand
    /// side, exactly as `multiplicative` is: the term neither creates a
    /// tendency nor is dropped.
    #[error(
        "couple_additive_no_tendency: couple connector 'additive' transform targets '{target}', \
         which has no tendency (D({target})) to add to (esm-spec §10.3). To set a parameter from \
         another system, use a variable_map entry (esm-spec §10.4) instead."
    )]
    CoupleAdditiveNoTendency { target: String },

    /// A `couple` connector equation applies the `replacement` transform to a
    /// `to` target that is not algebraic: one with a `D(to)` tendency, a
    /// parameter, a name no component declares as an unknown, or an unknown
    /// an implicit equation (such as `0 ~ f(to)`) mentions (esm-spec
    /// §10.3, esm-libraries-spec §4.7.2). `replacement` replaces the algebraic
    /// value of `to`, and none of these has one that can be replaced.
    #[error(
        "couple_replacement_not_algebraic: couple connector 'replacement' transform targets \
         '{target}', which is not an unknown without a tendency that no implicit equation \
         mentions, so it has no algebraic value to replace (esm-spec §10.3)."
    )]
    CoupleReplacementNotAlgebraic { target: String },

    /// An `operator_compose` `translate` endpoint, once qualified, names no
    /// variable any component declares (esm-spec §10.2, "Every endpoint names a
    /// variable"). Only a value spelled `_var` or `B._var` is exempt.
    #[error(
        "unresolved_scoped_ref: operator_compose({systems}) coupling entry {index}: translate \
         endpoint '{reference}' names no variable (esm-spec §10.2)"
    )]
    UnresolvedTranslateEndpoint {
        systems: String,
        index: usize,
        reference: String,
    },

    /// An `operator_compose` entry merged NOTHING (esm-libraries-spec §4.7.1
    /// step 5).
    ///
    /// Such an entry is indistinguishable from one that is not there: the
    /// operator integrates a private, decoupled system from its own defaults,
    /// the other system receives no contribution at all, and the only evidence
    /// is a state count one too high. That is the one outcome a coupling
    /// mis-specification must not have, so it is refused rather than reported.
    ///
    /// An operator that genuinely contributes only states of its own — a
    /// transport operator whose single equation defines its own wind field, say
    /// — says so with `require_match: false`, and is then permitted.
    #[error(
        "operator_compose_no_merge: operator_compose({a} + {b}) merged NONE of the {authored} \
         equations '{b}' authored; no equation of '{a}' matches: {unmatched}. The entry is \
         indistinguishable from one that is not there — '{b}' would integrate decoupled from its \
         own defaults and '{a}' would receive no contribution. If '{b}' really does contribute \
         only states of its own, declare it with `require_match: false` on this entry."
    )]
    OperatorComposeNoMerge {
        a: String,
        b: String,
        authored: usize,
        unmatched: String,
    },

    /// An `operator_compose` entry declared `require_match: true` and one of
    /// `systems[1]`'s equations found no equation of `systems[0]` to land on
    /// (esm-libraries-spec §4.7.1 step 5).
    ///
    /// Step 5 otherwise preserves an unmatched equation unchanged, and a PARTIAL
    /// shortfall is only a warning by default; `require_match` is the author's
    /// opt-in to make it fatal. A PARTIAL match raises here — there is no "some
    /// is enough" reading an author could rely on: the seven-of-twelve-species
    /// case is exactly the defect the flag exists to catch.
    #[error(
        "operator_compose_require_match_unmatched: operator_compose({a} + {b}) declares \
         `require_match` and merged {merged} of {authored} equations '{b}' authored; no equation \
         of '{a}' matches: {unmatched}"
    )]
    OperatorComposeRequireMatchUnmatched {
        a: String,
        b: String,
        merged: usize,
        authored: usize,
        unmatched: String,
    },

    /// The bare-name fallback would unify two STATE variables and the document
    /// has not said which spelling survives (esm-libraries-spec §4.7.1 step 3).
    ///
    /// The fallback binds `A.x` to `B.x` on the strength of a shared local name
    /// alone. When both are states, each carries its own INITIAL CONDITION, and
    /// the merge has to delete one of them — so the choice decides which IC the
    /// flattened system integrates from. Nothing in the document expresses that
    /// choice, and picking one silently is how flipping the entry's `systems`
    /// order came to change the answer.
    ///
    /// A match where only ONE side is a state is NOT ambiguous: the other
    /// carries no initial condition, so the state is the owner and the merge
    /// renames onto it.
    #[error(
        "operator_compose_ambiguous_bare_name: operator_compose({a} + {b}) matched '{b_dep}' to \
         '{target}' on their shared local name alone, but BOTH are state variables and the merge \
         keeps only one. Each carries its own initial condition, so the choice decides which the \
         flattened system integrates from, and the document does not express it. Name the \
         surviving spelling with a `translate` entry ({{'{target}': '{b_dep}'}}), or rename one \
         of them."
    )]
    OperatorComposeAmbiguousBareName {
        a: String,
        b: String,
        b_dep: String,
        target: String,
    },

    /// A data-fed parameter's record shape, decided only once
    /// `coupling_import` edges are expanded, breaks esm-spec §8.5.1: a
    /// misplaced record axis (`record_axis_misplaced`), a record axis on a
    /// time-invariant source (`record_axis_time_invariant_source`), or a
    /// written deprecated `records_per_sample` that disagrees with it
    /// (`records_per_sample_invalid`). Carries that code; the message leads
    /// with the JSON pointer of the parameter's `update` rule.
    #[error("{0}")]
    RecordsPerSample(crate::diagnostic::DiagnosticError),

    /// The deprecated `initialization_equations` of a document built in code
    /// cannot be migrated (esm-spec §11.4.4: `deprecated_field`, an error for
    /// a model with no time derivative whose equation has no `guesses`
    /// reading).
    #[error("{0}")]
    Migration(crate::diagnostic::DiagnosticError),

    /// An array in the body of a `faq` in an initialization equation does not lie
    /// along the axes of that `faq` (esm-spec §4.3.4: `array_shape_mismatch`), or
    /// cannot be read at its cells (`unsupported_construct`).
    #[error("{0}")]
    InitialArray(crate::diagnostic::DiagnosticError),

    /// An intermediate of an operator model that depends on `_var` cannot have
    /// one instance per matched state, or is read by its authored name while
    /// it has several (esm-spec §6.4: `placeholder_scope_name_taken`,
    /// `placeholder_unknown_not_repeated`, `placeholder_instance_ambiguous`).
    #[error("{0}")]
    Placeholder(crate::diagnostic::DiagnosticError),

    /// A model and a reaction system share a top-level key.
    #[error("[duplicate_component_key] {path}: {message}")]
    DuplicateComponentKey { path: String, message: String },

    /// A structural defect `validate` reports too, which no flattened system
    /// may carry: a key or independent variable no scoped path can carry
    /// (`dotted_declaration_key`, `empty_declaration_key`,
    /// `dotted_independent_variable`, esm-spec §4.9.1.3, §4.9.1.5, §4.9.1.6), a
    /// reference relative to a component that does not resolve below it
    /// (`unresolved_scoped_ref`, §4.6), a bare name a subsystem's equation
    /// reads but the subsystem does not declare (`undefined_variable`, §4.6),
    /// or a composed system whose
    /// equations and unknowns do not balance (`equation_count_mismatch`,
    /// §4.9.4). Carries the finding, whose code it reports, boxed to keep
    /// the error small.
    #[error("{}", structural_display(.0))]
    Structural(Box<crate::validate::StructuralError>),

    /// The file contains no models or reaction systems to flatten.
    #[error("No models or reaction systems to flatten")]
    Empty,
}

/// `[code] path: message`, or `[code] message` for a finding about the whole
/// flattened system, which has no pointer.
fn structural_display(e: &crate::validate::StructuralError) -> String {
    if e.path.is_empty() {
        format!("[{}] {}", e.code, e.message)
    } else {
        format!("[{}] {}: {}", e.code, e.path, e.message)
    }
}

impl FlattenError {
    /// The diagnostic code this refusal carries, or `None` for an uncoded
    /// one.
    pub fn code(&self) -> Option<&'static str> {
        use crate::diagnostic::codes;
        Some(match self {
            FlattenError::UnloweredOperator { .. } => codes::UNLOWERED_OPERATOR,
            FlattenError::DomainUnitMismatch { .. } => codes::DOMAIN_UNIT_MISMATCH,
            FlattenError::CouplingImport(d)
            | FlattenError::RecordsPerSample(d)
            | FlattenError::Migration(d)
            | FlattenError::InitialArray(d)
            | FlattenError::Placeholder(d) => d.code,
            FlattenError::CoupleMultiplicativeNoTendency { .. } => {
                "couple_multiplicative_no_tendency"
            }
            FlattenError::CoupleAdditiveNoTendency { .. } => "couple_additive_no_tendency",
            FlattenError::CoupleReplacementNotAlgebraic { .. } => {
                "couple_replacement_not_algebraic"
            }
            FlattenError::UnresolvedTranslateEndpoint { .. } => codes::UNRESOLVED_SCOPED_REF,
            FlattenError::OperatorComposeNoMerge { .. } => "operator_compose_no_merge",
            FlattenError::OperatorComposeRequireMatchUnmatched { .. } => {
                "operator_compose_require_match_unmatched"
            }
            FlattenError::OperatorComposeAmbiguousBareName { .. } => {
                "operator_compose_ambiguous_bare_name"
            }
            FlattenError::DuplicateComponentKey { .. } => codes::DUPLICATE_COMPONENT_KEY,
            FlattenError::Structural(e) => e.code.as_str(),
            FlattenError::ConflictingDerivative { .. } => codes::CONFLICTING_DERIVATIVE,
            FlattenError::VariableMapExpressionMissingFrom { .. } => {
                codes::VARIABLE_MAP_TRANSFORM_MISSING_FROM
            }
            FlattenError::VariableMapTransformUnscopedReference { .. }
            | FlattenError::ConnectorExpressionUnscopedReference { .. } => {
                codes::UNDEFINED_VARIABLE
            }
            FlattenError::DimensionPromotion { .. }
            | FlattenError::UnmappedDomain { .. }
            | FlattenError::UnsupportedMapping { .. }
            | FlattenError::DomainExtentMismatch { .. }
            | FlattenError::SliceOutOfDomain { .. }
            | FlattenError::CyclicPromotion { .. }
            | FlattenError::VariableMapFactorWithExpression { .. }
            | FlattenError::VariableMapUnresolvedEndpoint { .. }
            | FlattenError::VariableMapCycle { .. }
            | FlattenError::VariableMapShapeConflict { .. }
            | FlattenError::Reaction(_)
            | FlattenError::MalformedConnectorEquation { .. }
            | FlattenError::Empty => return None,
        })
    }
}

// ============================================================================
// Output types — spec §4.7.5 FlattenedSystem shape
// ============================================================================

/// Record of a dimension promotion applied during flattening.
///
/// **Reserved / parity-only — never currently populated.** [`flatten`] always
/// emits an empty [`FlattenMetadata::dimension_promotions_applied`]: this crate
/// inspects no `dimension_mapping` declarations and rewrites no variable onto a
/// different spatial domain. The struct is defined so the metadata shape matches
/// the sibling bindings (which may populate it) and so a future Rust tier can
/// fill it without a wire-format change.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DimensionPromotionRecord {
    pub variable: String,
    pub source_domain: String,
    pub target_domain: String,
    /// `"broadcast"` | `"identity"` (parity value set). Never recorded in
    /// practice — see the struct-level note.
    pub mapping_type: String,
}

/// Provenance metadata for a flattening pipeline run.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FlattenMetadata {
    /// Names of every component system that contributed equations.
    pub source_systems: Vec<String>,
    /// Human-readable descriptions of the coupling rules applied, in order.
    pub coupling_rules_applied: Vec<String>,
    /// Every dimension promotion applied during flattening. Always empty at the
    /// Rust Core tier — see [`DimensionPromotionRecord`] (reserved / parity-only).
    pub dimension_promotions_applied: Vec<DimensionPromotionRecord>,
    /// Whether the pipeline had to synthesize an implicit Interface because
    /// the source file didn't declare one. Always `false` at Rust Core tier.
    pub implicit_interface_inferred: bool,
    /// Every state spelling an `operator_compose` renaming match DELETED,
    /// mapped onto the survivor it was folded into (issue #230).
    ///
    /// The flattener's own retarget ([`retarget_merged_names`]) reaches equation
    /// ASTs; this is the map a CONSUMER that addresses a state by NAME needs — a
    /// `parameter_overrides` / `initial_conditions` key, an output selection — to
    /// resolve a spelling the merge moved out from under it. Empty for a
    /// document with no renaming merge, which is the overwhelming majority.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub merged_variable_renames: IndexMap<String, String>,
    /// Every name a COUPLING rule rewrote OUT of the flattened equations: a
    /// NAMED-transform `variable_map`'s substituted `to`, and every merged-away
    /// spelling of [`FlattenMetadata::merged_variable_renames`].
    ///
    /// Provenance: it says a name is GONE, not where it went (unlike
    /// `merged_variable_renames`). A carried template-registry body reads no
    /// component name (flatten closes every body, esm-spec §10.7), so no
    /// registry body can name one of these.
    /// The Rust twin of Python's `FlattenMetadata.coupling_rewritten_names` and
    /// Julia's local `map_rewritten_names`.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub coupling_rewritten_names: BTreeSet<String>,
    /// Every input a NAMED-transform `variable_map` (`param_to_var`, say)
    /// substituted away, mapped to the variable bound in its place and the
    /// entry's `factor`: `to → (from, factor)`, both names as the flattened
    /// system spells them, so the input's value is `factor · from`.
    ///
    /// The flattened equations no longer name a `to`, so a consumer that
    /// addresses one by name — an inline-test assertion on a lifted input,
    /// say — reads it through this map. Not serialized: it is a property of
    /// this crate's build, not part of the flattened-system interchange form.
    #[serde(skip)]
    pub bound_inputs: IndexMap<String, (String, Option<f64>)>,
    /// Every `variable_map` whose `lifting` is `mean` or `integral`, as
    /// `(from, to, lifting)`. esm-spec §10.5 reserves both kinds: flatten
    /// leaves such an edge's source unreduced, so a build MUST refuse it
    /// ([`crate::compile_error::refuse_reserved_lifting`]). Not serialized: it
    /// is what this crate's build reads, not part of the interchange form.
    #[serde(skip)]
    pub reserved_liftings: Vec<(String, String, String)>,
    /// Every intermediate of an operator model that depends on `_var`, by its
    /// authored name, with its instances in the order of the matched states
    /// (esm-spec §6.4). One with a single instance is also in
    /// [`FlattenMetadata::merged_variable_renames`]: there the authored name
    /// names the instance.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub placeholder_instances: IndexMap<String, Vec<String>>,
}

/// Who authored one [`Contribution`] to a flattened equation
/// (esm-libraries-spec §4.7.5, "Per-term provenance").
///
/// Serialized untagged, as `{"component": "<dotted path>"}` or
/// `{"coupling": <k>}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TermOrigin {
    /// The full dotted path of the model, subsystem or reaction system whose
    /// equation contained the expression (`"Atmosphere.Chemistry"`).
    Component { component: String },
    /// The 0-based index of the coupling entry that wrote the expression
    /// itself, counted in the coupling sequence AFTER `coupling_import`
    /// expansion. Entries of every type count, including the ones that write
    /// nothing.
    Coupling { coupling: usize },
}

/// One summand of a flattened equation's right-hand side, with its authors
/// (esm-libraries-spec §4.7.5, "Per-term provenance").
///
/// `origins` is deduplicated in first-appearance order, and non-empty except
/// on an equation assembled without provenance (origin unknown). It has more
/// than one entry only where several contributions collapsed into one
/// indivisible expression: a non-additive merge (a multiplicative `couple`, or
/// an `operator_compose` `translate` factor applied to a multi-contribution
/// equation), or a caller's edit to a right-hand side the list no longer sums
/// to ([`FlattenedSystem::equation_contributions`]). Provenance lives here,
/// beside the expression tree, never on a node, so `expr` compares, hashes and
/// interns as any expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contribution {
    pub expr: Expr,
    pub origins: Vec<TermOrigin>,
}

/// Spec-compliant flattened coupled system (§4.7.5).
///
/// The shape matches the Julia and Python flattened systems:
/// real [`Expr`]-tree equations (not strings), ordered variable maps for
/// deterministic iteration, and full provenance metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlattenedSystem {
    /// Independent variables, derived per esm-libraries-spec §4.7.6
    /// "Independent-variable computation": `["t"]` for a 0-D system or a
    /// DISCRETIZED one (whose spatial axes have been folded into `faq`
    /// dimensions and so name no axis any more), and `["t", <spatial axes>]`
    /// for a system still carrying undiscretized spatial differentials.
    ///
    /// This is what decides whether a downstream constructor builds an
    /// `ODESystem` or a `PDESystem`, so an undiscretized spatial operator must
    /// REACH this struct rather than be rejected before it. `t` comes first;
    /// the spatial axes follow in DOCUMENT ORDER — the order the equation scan
    /// first encounters them, which is the order the document names them and
    /// the order a downstream array layout follows.
    pub independent_variables: Vec<String>,
    /// The SOLVED-FOR VECTOR, dot-namespaced and with full metadata: the
    /// differential unknowns, PLUS [`Self::algebraic_variables`], PLUS any
    /// arrayed observed that materializes into a buffer
    /// (esm-libraries-spec §4.7.5 step 4).
    pub state_variables: IndexMap<String, ModelVariable>,
    /// Dot-namespaced parameters. `variable_map` with `param_to_var` or
    /// `conversion_factor` transform removes entries from this map.
    pub parameters: IndexMap<String, ModelVariable>,
    /// The dot-namespaced unknowns an equation DEFINES, at either LHS spelling
    /// (esm-spec §6.3.1). NOT disjoint from [`Self::state_variables`]: a scalar
    /// observed is eliminated by substitution and is in this map alone, while an
    /// arrayed one materializes into a buffer and is in both.
    pub observed_variables: IndexMap<String, ModelVariable>,
    /// Unknowns constrained ONLY by an expression-LHS equation (`H*H*SO4 ~ Ksp`,
    /// esm-spec §6.3.1). A **SUBSET** of [`Self::state_variables`], not a
    /// sibling bucket: `state_variables` is the SOLVED-FOR VECTOR and a DAE
    /// solves for its algebraic unknowns, so removing them from that map would
    /// emit a `u` vector that silently omits them
    /// (esm-libraries-spec §4.7.5 step 4).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub algebraic_variables: IndexMap<String, ModelVariable>,
    /// Dot-namespaced Brownian noise sources — parameters whose `update.kind`
    /// is `"wiener"`. A **SUBSET** of [`Self::parameters`]: esm-spec §6.3.1 says
    /// the four parameter sets *partition the parameters*, so a wiener entry IS
    /// a parameter and also appears here. Excluding it from `parameters` would
    /// make the parameter vector's LENGTH depend on whether the model happens
    /// to be stochastic, and leave the four sets partitioning nothing.
    /// Non-empty is exactly what §6.3.1's `system_kind` derivation tests FIRST,
    /// so carrying this map is what keeps the flattened form able to report
    /// `"sde"`.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub brownian_parameters: IndexMap<String, ModelVariable>,
    /// Dot-namespaced DISCRETE parameters — any OTHER `update`, i.e.
    /// piecewise-constant between refreshes. Likewise a **SUBSET** of
    /// [`Self::parameters`].
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub discrete_parameters: IndexMap<String, ModelVariable>,
    /// Deferred scoped-reference / array `ic` equations (esm-spec §11.4.1),
    /// classified out of `equations` by [`flatten`]. Each entry is
    /// `(target_state, rhs)` where `target_state` names the (post-lift, grid-
    /// shaped) state variable and `rhs` is the initial-field expression — a bare
    /// reference to a provider-served loaded field (e.g. `InitialConditions.O3_init`)
    /// or a broadcast constant. The array simulator folds these into `u0` cell-by-
    /// cell at build time, reading the loaded field from the data-Provider seam
    /// (DESIGN pde_simulation_pipeline §2 R2). Empty for a system with no `ic`
    /// equations, so the ordinary ODE path is unaffected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_ics: Vec<(String, Expr)>,
    /// *(esm 2.5.0.)* Every initialization equation (esm-spec §11.4.3: an
    /// equation that mentions `ic`) that is not an explicit initial condition
    /// (those are [`Self::field_ics`]), in document order, named as
    /// [`Self::equations`] are (esm-libraries-spec §4.7.5 step 4), and removed
    /// from them. The build analyses them as one system
    /// ([`crate::initialization::InitSystem`]). Empty (and omitted when
    /// serialized) for a system with none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub initialization_equations: Vec<Equation>,
    /// The component (or coupling entry) each of
    /// [`Self::initialization_equations`] came from, in the same order: the
    /// origin of its first contribution. Not serialized.
    #[serde(skip)]
    pub initialization_origins: Vec<TermOrigin>,
    /// Every component's `guesses` (esm-spec §6.2), namespaced: the starting
    /// point of an unknown of a nonlinear solve. Empty (and omitted when
    /// serialized) for a system with none.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub guesses: IndexMap<String, Expr>,
    /// Flattened equations in processing order. Every variable reference is
    /// dot-namespaced.
    pub equations: Vec<Equation>,
    /// Per-term provenance (esm-libraries-spec §4.7.5): one entry per entry of
    /// [`Self::equations`], in the same order. Entry `i` lists the summands
    /// whose LEFT-FOLD sum is `equations[i]`'s right-hand side (or, for an
    /// equation the pointwise lift wrapped in a `faq`, that `faq`'s body), each
    /// with the component or coupling entry that authored it. [`flatten`]
    /// builds every right-hand side from this list. Empty only on a system
    /// assembled by hand rather than by [`flatten`].
    ///
    /// A public pass that rebuilds a right-hand side from this list first
    /// checks that the list still sums to it; a caller who edited `rhs` after
    /// flatten keeps the edit, and that equation's list collapses to one
    /// contribution carrying every origin the list named.
    #[serde(default)]
    pub equation_contributions: Vec<Vec<Contribution>>,
    /// One entry per entry of [`Self::equations`]: `true` where the pointwise
    /// lift (esm-spec §10.5) wrapped the equation in an `faq` over the grid, so
    /// that [`Self::equation_contributions`] sums to the `faq` body rather than
    /// to the right-hand side. An authored `faq` right-hand side is `false`.
    /// Empty (and omitted when serialized) when nothing was lifted.
    #[serde(default, skip_serializing_if = "none_lifted")]
    pub equation_lifted: Vec<bool>,
    /// Continuous events from every component, LHS rewritten to namespaced form.
    pub continuous_events: Vec<ContinuousEvent>,
    /// Discrete events from every component, LHS rewritten to namespaced form.
    pub discrete_events: Vec<DiscreteEvent>,
    /// The file's single shared domain, passed through (v0.8.0).
    pub domain: Option<Domain>,
    /// The document-scoped `index_sets` registry (esm-spec v0.8.0), passed
    /// through from the source [`EsmFile`], plus any `_liftdim<d>_<extent>`
    /// interval the pointwise lift adds (esm-libraries-spec §4.7.5). Carried so a coupled
    /// (multi-model) array system reaching the array runtime via
    /// [`crate::simulate_array::ArrayCompiled::from_flattened`] can resolve
    /// `faq` `ranges` `{ "from": <set> }`, `join.on` gates, and
    /// derived-set references against it — exactly as the single-model
    /// `from_file` path resolves them against `file.index_sets`. Empty for a
    /// file that declares no index sets, so the ordinary ODE path is unaffected.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub index_sets: IndexMap<String, IndexSet>,
    /// The MERGED expression-template registry (esm-spec §9.6.4 rule 7, §10.7;
    /// esm-libraries-spec §4.7.5 step 4): the union of the per-component
    /// registries with every carried body CLOSED first (its free names made
    /// explicit trailing parameters), deep-equal same-name entries
    /// deduplicated at first occurrence, and a non-deep-equal same-name
    /// collision renamed to `<ComponentPath>.<name>`, one entry per distinct
    /// definition named after its first owner, with the rename propagated
    /// along the reference DAG (see `crate::flatten_refs`). Every reference in
    /// the flattened system resolves against it, and step 3a and the lifts
    /// add the entries they make (`<name>.ddt`, `<name>.cellwise<k>`, …).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub template_registry: IndexMap<String, serde_json::Value>,
    /// The provider-served loaded fields this system consumes (esm-spec §8.5):
    /// one descriptor per PARAMETER carrying a `data`-kind `update`, in the
    /// document order of [`Self::parameters`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loader_fields: Vec<LoaderField>,
    /// Concrete integer grid shapes assigned by the pointwise spatial lift
    /// (esm-spec §10.5) to each lifted state variable, e.g.
    /// `{"Chemistry.O3": [4, 2]}`. The state's `shape` in
    /// [`Self::state_variables`] names the index sets of these extents, each a
    /// key of [`Self::index_sets`] (esm-libraries-spec §4.7.5, "Pointwise lift:
    /// index sets"). Empty when no lift ran.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub lifted_shapes: IndexMap<String, Vec<i64>>,
    /// The components mounted with `lift_over` that the load kept as authored
    /// (esm-spec §4.7, [`crate::load_document_recording_lifts`]): one entry per
    /// list of lift axes, holding ONE cell of the components lifted over it.
    /// The rest of this struct is then the host alone, and its expressions may
    /// read any of [`crate::LiftedCell::variables`]. Empty (and omitted when
    /// serialized) after any other load.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifted: Vec<crate::lift_record::LiftedCell>,
    /// The operator models written for `_var` whose equations this system holds
    /// once, each list with the states it is composed onto. Empty (and omitted
    /// when serialized) where every operator is written out for each state it is
    /// composed onto, as any load but a recording one leaves them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied: Vec<crate::lift_record::AppliedOperators>,
    /// Provenance metadata.
    pub metadata: FlattenMetadata,
}

impl FlattenedSystem {
    /// Replace every expression of the system by what `f` gives for it, but
    /// for its equations' contributions, which repeat the right-hand sides,
    /// and the bodies of its operator registry, which are held as JSON.
    pub(crate) fn map_expressions(&mut self, f: &mut dyn FnMut(&Expr) -> Expr) {
        for eq in self
            .equations
            .iter_mut()
            .chain(&mut self.initialization_equations)
        {
            eq.lhs = f(&eq.lhs);
            eq.rhs = f(&eq.rhs);
        }
        for (_, e) in self.field_ics.iter_mut() {
            *e = f(e);
        }
        for e in self.guesses.values_mut() {
            *e = f(e);
        }
        for ev in &mut self.continuous_events {
            for c in ev.conditions.iter_mut() {
                *c = f(c);
            }
            for a in ev
                .affects
                .iter_mut()
                .chain(ev.affect_neg.iter_mut().flatten())
            {
                a.rhs = f(&a.rhs);
            }
        }
        for ev in &mut self.discrete_events {
            if let crate::types::DiscreteEventTrigger::Condition { expression } = &mut ev.trigger {
                *expression = f(expression);
            }
            for a in ev.affects.iter_mut().flatten() {
                a.rhs = f(&a.rhs);
            }
        }
        for var in self
            .state_variables
            .values_mut()
            .chain(self.parameters.values_mut())
            .chain(self.observed_variables.values_mut())
            .chain(self.algebraic_variables.values_mut())
            .chain(self.brownian_parameters.values_mut())
            .chain(self.discrete_parameters.values_mut())
        {
            var.for_each_expression_mut(&mut |e| *e = f(e));
            var.map_bound_references(&mut |e| f(e));
        }
    }

    /// Statically resolvable named axes of flattened observed variables, in
    /// declaration order. Observeds over anonymous or runtime-only axes are
    /// omitted, as are scalars.
    ///
    /// Reads the post-coupling equations using the same named-axis inference
    /// as the pointwise lift (esm-spec §10.5). A shapeless observed can
    /// inherit the axes of a shaped input through an algebraic chain. Its
    /// declaration still carries only the authored shape.
    pub fn observed_named_axes(&self) -> IndexMap<String, Vec<String>> {
        let operators = crate::operator_refs::Instances::new(self.operators());
        let mut definitions = bare_definitions(&self.equations);
        for equation in &self.equations {
            if let Some((name, frame)) = indexed_observed_frame(equation, &operators) {
                definitions.entry(name).or_insert(frame);
            }
        }
        // Recorded lifts keep the host-visible shapes on the cells after
        // flattening removes their temporary parameter declarations.
        let lifted = self
            .lifted
            .iter()
            .flat_map(|cell| &cell.variables)
            .filter_map(|(name, var)| Some((name.clone(), var.shape.clone()?)))
            .collect();
        let mut inference = LiftShapes::new(
            &self.parameters,
            &self.observed_variables,
            &self.state_variables,
            &definitions,
            &lifted,
            None,
            operators.registry(),
        );
        self.observed_variables
            .keys()
            .filter_map(|name| {
                let axes = inference.name_axes(name)?;
                (!axes.is_empty()).then(|| (name.clone(), axes))
            })
            .collect()
    }

    /// The flattened system's DERIVED kind (esm-spec §6.3.1) — `"sde"` /
    /// `"nonlinear"` / `"ode"`, tested in that order.
    ///
    /// Available on the flattened form precisely because
    /// [`Self::brownian_parameters`] survives flattening: the derivation's first
    /// row is "any parameter in `brownian_parameters`", so a `FlattenedSystem`
    /// that dropped the bucket could not report `"sde"` and a consumer would
    /// integrate a stochastic system as a deterministic one
    /// (esm-libraries-spec §4.7.5 step 4).
    pub fn system_kind(&self) -> crate::classification::SystemKind {
        let mut view: IndexMap<String, ModelVariable> = IndexMap::new();
        for (name, var) in &self.state_variables {
            view.insert(name.clone(), var.clone());
        }
        for (name, var) in &self.observed_variables {
            view.entry(name.clone()).or_insert_with(|| var.clone());
        }
        for (name, var) in &self.parameters {
            view.entry(name.clone()).or_insert_with(|| var.clone());
        }
        crate::classification::Classification::from_parts(&view, &self.equations).system_kind
    }
}

/// Serde skip predicate for [`FlattenedSystem::equation_lifted`].
fn none_lifted(flags: &[bool]) -> bool {
    !flags.contains(&true)
}

/// The `faq` the pointwise lift wrapped around `rhs`, when `lifted` says it
/// did (esm-libraries-spec §4.7.5: `body(eq)` is that `faq`'s body).
pub(crate) fn lift_wrapper(rhs: &Expr, lifted: bool) -> Option<&ExpressionNode> {
    match rhs {
        Expr::Operator(node) if lifted => Some(node),
        _ => None,
    }
}

/// `body`, re-wrapped in the lift's `faq` when the equation carried one.
pub(crate) fn rebuild_body(wrapper: Option<ExpressionNode>, body: Expr) -> Expr {
    match wrapper {
        Some(mut node) => {
            node.expr = Some(Box::new(body));
            Expr::operator(node)
        }
        None => body,
    }
}

/// The right-hand side a contribution list stands for: the LEFT fold of the
/// contribution expressions under binary `+` (esm-libraries-spec §4.7.5, the
/// provenance invariant).
pub(crate) fn fold_contributions(contributions: &[Contribution]) -> Expr {
    let mut iter = contributions.iter();
    let Some(first) = iter.next() else {
        return zero();
    };
    iter.fold(first.expr.clone(), |acc, c| sum_exprs(acc, c.expr.clone()))
}

/// Every origin of `contributions`, then `extra`, deduplicated in
/// first-appearance order.
fn union_origins(contributions: &[Contribution], extra: Option<TermOrigin>) -> Vec<TermOrigin> {
    let mut out: Vec<TermOrigin> = Vec::new();
    for origin in contributions
        .iter()
        .flat_map(|c| c.origins.iter().cloned())
        .chain(extra)
    {
        if !out.contains(&origin) {
            out.push(origin);
        }
    }
    out
}

/// A flattened equation in the making: the equation, its contribution list,
/// and whether the pointwise lift wrapped its right-hand side in a `faq`.
///
/// Every flatten pass edits `contributions` and rebuilds `eq.rhs` from them
/// ([`Self::set_contributions`]), never the other way round, so the
/// right-hand side is always the left fold of the list.
#[derive(Debug, Clone)]
struct FlatEq {
    eq: Equation,
    contributions: Vec<Contribution>,
    lifted: bool,
}

impl FlatEq {
    /// `eq` as written by `origin`: one contribution, its right-hand side.
    fn authored(eq: Equation, origin: TermOrigin) -> Self {
        let contributions = vec![Contribution {
            expr: eq.rhs.clone(),
            origins: vec![origin],
        }];
        FlatEq {
            eq,
            contributions,
            lifted: false,
        }
    }

    /// The sum the contributions stand for: `rhs`, or the lift's `faq` body.
    fn body(&self) -> &Expr {
        lift_wrapper(&self.eq.rhs, self.lifted)
            .and_then(|node| node.expr.as_deref())
            .unwrap_or(&self.eq.rhs)
    }

    /// Replace the contribution list and rebuild the right-hand side from it.
    fn set_contributions(&mut self, contributions: Vec<Contribution>) {
        let body = fold_contributions(&contributions);
        self.eq.rhs = rebuild_body(lift_wrapper(&self.eq.rhs, self.lifted).cloned(), body);
        self.contributions = contributions;
    }

    /// Apply `f` inside every contribution, origins unchanged, and rebuild.
    fn map_contributions(&mut self, mut f: impl FnMut(&Expr) -> Expr) {
        let mapped = self
            .contributions
            .iter()
            .map(|c| Contribution {
                expr: f(&c.expr),
                origins: c.origins.clone(),
            })
            .collect();
        self.set_contributions(mapped);
    }

    /// [`Self::map_contributions`] for a fallible `f`: the first error is
    /// returned and the equation is left unchanged.
    fn try_map_contributions<E>(
        &mut self,
        mut f: impl FnMut(&Expr) -> Result<Expr, E>,
    ) -> Result<(), E> {
        let mapped = self
            .contributions
            .iter()
            .map(|c| {
                Ok(Contribution {
                    expr: f(&c.expr)?,
                    origins: c.origins.clone(),
                })
            })
            .collect::<Result<Vec<_>, E>>()?;
        self.set_contributions(mapped);
        Ok(())
    }
}

/// One provider-served loaded field the flattened system consumes
/// (esm-spec §8.5; esm-libraries-spec §4.7.5 step 4 `loader_fields`).
///
/// From esm 1.0.0 a data source is not a component: there is no loader
/// subsystem and no coupling edge. A model consumes a source by declaring a
/// PARAMETER whose `update` is `{kind: "data", source: <key>, from:
/// {file_variable}}` — the parameter IS the loaded field and owns the units.
/// Flatten records this descriptor per such parameter so a consumer can
/// execute the source at its cadence and bind the resulting array into the RHS
/// as a read-only input, without re-reading the source document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoaderField {
    /// The namespaced parameter symbol, e.g. `"Advection.u_wind"`.
    pub name: String,
    /// The owning component's namespace prefix, e.g. `"Advection"`.
    pub owner: String,
    /// The `data_sources` key the parameter's `update` names.
    pub source: String,
    /// The source-file variable the binding names.
    pub file_variable: String,
    /// `"const"` (the source declares no `temporal` block — read once before
    /// integration) or `"discrete"` (time-varying — refreshed at its cadence).
    /// The source-seeded cadence refinement of CONFORMANCE_SPEC §5.7.2.
    pub cadence: String,
    /// The number of records the parameter receives per query time, 1 or 2
    /// (esm-spec §8.5.1): 2 when its record shape (its declared `shape`, or
    /// the declared shapes of targets a shapeless parameter reaches through
    /// `param_to_var`)
    /// begins with an interval index set carrying `"records": true`, else 1.
    /// With 2 the field holds the record at or before the query time and its
    /// successor, stacked along the parameter's first dimension. The name is
    /// kept although the document fields of that name are deprecated. Absent
    /// from a serialized entry means 1.
    #[serde(default = "one_record_per_sample")]
    pub records_per_sample: u8,
}

fn one_record_per_sample() -> u8 {
    1
}

// ============================================================================
// Public entry points
// ============================================================================

/// Flatten a coupled [`EsmFile`] into a single unified [`FlattenedSystem`].
///
/// Implements spec §4.7.5 + §4.7.6 at the Core tier. Pipeline:
///
/// 1. Lower every reaction system to ODE equations ([`crate::reactions::lower_reactions_to_equations`]).
/// 2. Namespace every variable, parameter, and equation by dot-notation.
/// 3. Derive [`FlattenedSystem::independent_variables`] from the flattened
///    equations (§4.7.6) — an undiscretized spatial operator names an axis
///    here, it is NOT rejected. No `dimension_mapping` inspection is performed:
///    `slice` / `project` / `regrid` are not checked at this tier.
/// 4. Apply coupling rules in order: `operator_compose`, `couple`,
///    `variable_map` (see §4.7.1–§4.7.4).
/// 5. Detect [`FlattenError::ConflictingDerivative`] — species that end up
///    with both an explicit `D(X, t)` equation and reaction-derived rate
///    without an explicit `operator_compose` to merge them.
/// 6. Collect into [`FlattenedSystem`] with metadata provenance.
///
/// # Errors
///
/// Returns [`FlattenError`] per §4.7.6.10 error taxonomy.
pub fn flatten(file: &EsmFile) -> Result<FlattenedSystem, FlattenError> {
    flatten_with_options(
        file,
        &crate::coupling_imports::CouplingImportOptions::default(),
    )
}

/// Flatten with explicit [`CouplingImportOptions`](crate::CouplingImportOptions) controlling how
/// `coupling_import` `ref`s resolve (esm-spec §10.10.3). When the file carries
/// no `coupling_import` entry this is identical to [`flatten`]; otherwise the
/// import entries are expanded into concrete edges — spliced in position — as a
/// §4.7.5 sub-step *before* the coupling-rule step, and flattening proceeds over
/// the expanded coupling sequence. The `coupling_import` source entry is not
/// mutated on the caller's `file`; the expansion operates on an internal clone.
///
/// # Errors
///
/// Returns [`FlattenError::CouplingImport`] (carrying a stable §10.11
/// diagnostic code) if any `coupling_import` fails to resolve or expand;
/// otherwise the [`FlattenError`] taxonomy of [`flatten`].
pub fn flatten_with_options(
    file: &EsmFile,
    options: &crate::coupling_imports::CouplingImportOptions,
) -> Result<FlattenedSystem, FlattenError> {
    // §4.7.5 expansion sub-step: expand `coupling_import` edges before the
    // coupling-rule step. Only clone the file when an import is actually
    // present, so the common (no-import) path is untouched.
    if crate::coupling_imports::has_coupling_import(file) {
        let expanded = crate::coupling_imports::expand_coupling_imports(file, options)?;
        let mut cloned = file.clone();
        cloned.coupling = expanded;
        flatten_impl(&cloned)
    } else {
        flatten_impl(file)
    }
}

/// Refuse a document whose names would flatten ambiguous or dangling: a key
/// or independent variable no scoped path can carry
/// ([`crate::structural::declaration_name_errors`], esm-spec §4.9.1.3,
/// §4.9.1.5, §4.9.1.6), a model and a reaction system sharing a key
/// (§4.9.1.4), or a reference in an equation, a reaction rate, an `update` rule or
/// a bound that resolves nowhere (§4.6, §6.3.2; namespacing would carry it as an
/// undeclared name). A loaded document is refused at load for the first two
/// already, so those cover one built in code.
pub(crate) fn check_component_keys(file: &EsmFile) -> Result<(), FlattenError> {
    if let Some(finding) = crate::structural::declaration_name_errors(file)
        .into_iter()
        .next()
    {
        return Err(FlattenError::Structural(Box::new(finding)));
    }
    if let Some(finding) = crate::structural::duplicate_component_key_errors(file)
        .into_iter()
        .next()
    {
        return Err(FlattenError::DuplicateComponentKey {
            path: finding.path,
            message: finding.message,
        });
    }
    match crate::structural::unresolved_local_reference(file)
        .or_else(|| crate::structural::unresolved_reference(file))
    {
        Some(finding) => Err(FlattenError::Structural(Box::new(finding))),
        None => Ok(()),
    }
}

thread_local! {
    /// Whether a Problem build is under way ([`BalanceScope`]): its flattens
    /// leave the balance count to the build.
    static BALANCE_DEFERRED: Cell<bool> = const { Cell::new(false) };
    /// The balance refusal of the whole document a deferred build flattened
    /// ([`note_deferred_balance`]), reported if the build succeeds.
    static DEFERRED_FINDING: std::cell::RefCell<Option<FlattenError>> =
        const { std::cell::RefCell::new(None) };
}

/// While alive, the flatten's balance count (esm-spec §4.9.4) is deferred: a
/// Problem build reports a more specific refusal (`ic_reads_state`, a doubly
/// defined unknown) rather than the count, so it counts the whole document it
/// flattened ([`note_deferred_balance`]) and reports the count only once the
/// build has otherwise succeeded ([`BalanceScope::finish`]).
pub(crate) struct BalanceScope {
    previous: bool,
    previous_finding: Option<FlattenError>,
}

impl BalanceScope {
    pub(crate) fn enter() -> Self {
        BalanceScope {
            previous: BALANCE_DEFERRED.with(|d| d.replace(true)),
            previous_finding: DEFERRED_FINDING.with(|f| f.borrow_mut().take()),
        }
    }

    /// The balance refusal the build noted, if any.
    pub(crate) fn finish(self) -> Result<(), FlattenError> {
        match DEFERRED_FINDING.with(|f| f.borrow_mut().take()) {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Drop for BalanceScope {
    fn drop(&mut self) {
        BALANCE_DEFERRED.with(|d| d.set(self.previous));
        DEFERRED_FINDING.with(|f| *f.borrow_mut() = self.previous_finding.take());
    }
}

/// Inside a [`BalanceScope`], count `flat`, the whole of `file` flattened by
/// the build, and note the first refusal for the scope's end. Outside one the
/// flatten has counted already.
pub(crate) fn note_deferred_balance(file: &EsmFile, flat: &FlattenedSystem) {
    if !BALANCE_DEFERRED.with(Cell::get) {
        return; // the flatten counted already
    }
    if let Err(e) = check_flattened_balance(file, flat) {
        DEFERRED_FINDING.with(|f| {
            f.borrow_mut().get_or_insert(e);
        });
    }
}

/// Refuse a flattened system whose non-`ic` equations do not balance its
/// unknowns (esm-spec §4.9.4 "Where the balance is checked", the flatten
/// layer): checked once, after every coupling entry has been applied, so it
/// catches what composition unbalances and checks the coupled and operator
/// models `validate` skips.
///
/// A reaction-system species that no equation targets by a `D(X)` or bare `X`
/// left-hand side is not counted: it is the inert or catalyst species of
/// esm-libraries-spec §4.6.1, which the flattened system leaves unconstrained
/// on purpose.
///
/// An arrayed unknown (a declared or lifted shape, or one written element by
/// element) counts as one unknown, and the equations that write it as one
/// equation (Q-149). Once the counts agree, the regions those equations'
/// left-hand sides write must cover its index space exactly once
/// ([`crate::region_cover`]); an unknown with an unanalysable region is not
/// checked.
pub(crate) fn check_flattened_balance(
    file: &EsmFile,
    flat: &FlattenedSystem,
) -> Result<(), FlattenError> {
    use crate::region_cover::lhs_target;
    // An unknown defined twice (CONFORMANCE §5.52) is reported as itself, naming
    // both equations, rather than as the count it unbalances.
    if let Some((name, differential, algebraic)) =
        crate::compile_error::first_doubly_defined_unknown(&flat.equations)
    {
        let refusal =
            crate::compile_error::doubly_defined_unknown_refusal(&name, differential, algebraic)
                .to_string();
        let prefix = format!("{}: ", crate::diagnostic::codes::EQUATION_COUNT_MISMATCH);
        return Err(balance_refusal(
            refusal
                .strip_prefix(&prefix)
                .unwrap_or(&refusal)
                .to_string(),
            serde_json::json!({
                "unknown": name,
                "equations": [differential.to_string(), algebraic.to_string()],
            }),
        ));
    }
    let unknowns: IndexMap<&String, &ModelVariable> = flat
        .state_variables
        .iter()
        .chain(&flat.observed_variables)
        .collect();
    let equations: Vec<&Equation> = flat
        .equations
        .iter()
        .filter(|eq| !crate::initialization::is_initialization_equation(eq))
        .collect();
    // Implicit constraints count individually, even when they read array elements.
    let written: Vec<Option<(&str, bool)>> =
        equations.iter().map(|eq| lhs_target(&eq.lhs)).collect();
    let arrayed: HashSet<&str> = unknowns
        .iter()
        .filter(|(_, v)| v.shape.as_ref().is_some_and(|s| !s.is_empty()))
        .map(|(name, _)| name.as_str())
        .chain(
            written
                .iter()
                .flatten()
                .filter(|(_, e)| *e)
                .map(|(n, _)| *n),
        )
        .collect();
    // The equations writing each arrayed unknown, by position in `equations`.
    let mut writers: IndexMap<&str, Vec<usize>> = IndexMap::new();
    let mut scalar_equations = 0usize;
    for (i, w) in written.iter().enumerate() {
        match w {
            Some((name, _)) if arrayed.contains(name) => writers.entry(name).or_default().push(i),
            _ => scalar_equations += 1,
        }
    }
    let equation_count = scalar_equations + writers.len();
    // What a `D(X)` or bare `X` left-hand side targets, and what an
    // element-writing one targets.
    let defined: HashSet<&str> = written.iter().flatten().map(|(n, _)| *n).collect();
    let mut species: HashSet<String> = HashSet::new();
    for (name, rs) in file.reaction_systems.iter().flatten() {
        for node in crate::types::component_tree(rs, name, "", crate::types::TreeOrder::Declared) {
            species.extend(
                node.component
                    .species
                    .keys()
                    .map(|sp| format!("{}.{sp}", node.path)),
            );
        }
    }
    let counted: Vec<&String> = unknowns
        .keys()
        .copied()
        .filter(|u| defined.contains(u.as_str()) || !species.contains(*u))
        .collect();
    if counted.len() != equation_count {
        // An expression left-hand side targets every unknown it mentions.
        let targets: HashSet<String> = equations
            .iter()
            .flat_map(|eq| crate::structural::equation_targets(std::slice::from_ref(*eq)))
            .chain(defined.iter().map(|n| n.to_string()))
            .collect();
        let mut untargeted: Vec<&str> = counted
            .iter()
            .filter(|u| !targets.contains(u.as_str()))
            .map(|u| u.as_str())
            .collect();
        untargeted.sort_unstable();
        let mut unknown_names: Vec<&str> = counted.iter().map(|u| u.as_str()).collect();
        unknown_names.sort_unstable();
        return Err(balance_refusal(
            format!(
                "the flattened system has {equation_count} equation(s) and {} unknown(s); \
                 unknowns no equation targets: [{}] (esm-spec §4.9.4)",
                counted.len(),
                untargeted.join(", ")
            ),
            serde_json::json!({
                "unknowns": unknown_names,
                "equations": equation_count,
                "missing_equations_for": untargeted,
            }),
        ));
    }
    for (name, eqs) in &writers {
        check_region_cover(flat, name, eqs.iter().map(|&i| equations[i]))?;
    }
    Ok(())
}

/// Refuse an `output_idx` that names a symbol twice (esm-spec §4.3.1), and a
/// definition, a `D(u)` right-hand side or an explicit initial condition that
/// does not cover the declared shape ([`crate::shape_cover`]).
///
/// Reads the equations as they stand before [`lift_elementwise_applications`]:
/// a lifted right-hand side is a `faq` over the declared shape whatever its
/// body holds, so an array of another extent inside it would go unseen.
fn check_shape_cover(
    parts: &AssembledParts,
    registry: &IndexMap<String, serde_json::Value>,
    index_sets: &IndexMap<String, IndexSet>,
) -> Result<(), FlattenError> {
    use crate::shape_cover::{Target, mismatch, repeated_message, repeated_output_index};
    use crate::validate::StructuralErrorCode;
    let refusal = |code, message, details| {
        FlattenError::Structural(Box::new(crate::validate::StructuralError {
            path: String::new(),
            code,
            message,
            details,
        }))
    };
    let instances = crate::operator_refs::Instances::new(
        crate::operator_refs::OperatorRegistry::from_json(registry.iter()),
    );
    let repeated = |site: &dyn Fn() -> String, e: &Expr| match repeated_output_index(e) {
        None => Ok(()),
        Some((outputs, symbol)) => Err(refusal(
            StructuralErrorCode::RepeatedOutputIndex,
            format!("{}: {}", site(), repeated_message(&outputs, &symbol)),
            serde_json::json!({ "output_idx": outputs, "symbol": symbol }),
        )),
    };
    let equations = || parts.equations.iter().map(|fe| &fe.eq);
    for eq in equations().chain(&parts.initialization_equations) {
        let site = || match crate::region_cover::lhs_target(&eq.lhs) {
            Some((name, _)) => format!("the equation of {name}"),
            None => format!("the equation of {}", eq.lhs),
        };
        for e in [&eq.lhs, &eq.rhs] {
            repeated(&site, e)?;
        }
    }
    for (name, e) in &parts.field_ics {
        repeated(&|| format!("the initial condition of {name}"), e)?;
    }
    for (name, d) in instances.registry().iter() {
        if let Some(body) = &d.body {
            repeated(&|| format!("the definition `{name}`"), body)?;
        }
    }
    let size = |set: &str| index_set_extent(index_sets, set);
    let whole = equations().filter_map(|eq| match crate::region_cover::lhs_target(&eq.lhs) {
        Some((name, false)) => Some((name, &eq.rhs, Target::Whole)),
        _ => None,
    });
    let initial = parts
        .field_ics
        .iter()
        .map(|(name, e)| (name.as_str(), e, Target::Initial));
    // An equation of the initialization system in solved form gives its
    // unknown's starting value too.
    let solved = parts.initialization_equations.iter().filter_map(|eq| {
        [(&eq.lhs, &eq.rhs), (&eq.rhs, &eq.lhs)]
            .into_iter()
            .find_map(|(side, e)| Some((crate::initialization::ic_name(side)?, e, Target::Initial)))
    });
    for (name, rhs, target) in whole.chain(initial).chain(solved) {
        let Some(shape) = parts
            .state_variables
            .get(name)
            .or_else(|| parts.observed_variables.get(name))
            .and_then(|v| v.shape.as_deref())
        else {
            continue;
        };
        if let Some(found) = mismatch(rhs, shape, target, &size, &instances) {
            return Err(refusal(
                StructuralErrorCode::ArrayShapeMismatch,
                found.message(name, shape, target),
                serde_json::json!({
                    "variable": name,
                    "result_shape": shape,
                    "declared_extents": found.declared,
                    "covered": found.covered,
                }),
            ));
        }
    }
    Ok(())
}

/// An `equation_count_mismatch` refusal of the whole flattened system.
fn balance_refusal(message: String, details: serde_json::Value) -> FlattenError {
    FlattenError::Structural(Box::new(crate::validate::StructuralError {
        path: String::new(),
        code: crate::validate::StructuralErrorCode::EquationCountMismatch,
        message,
        details,
    }))
}

/// The size of the declared `interval` index set `set`.
fn interval_size(index_sets: &IndexMap<String, crate::types::IndexSet>, set: &str) -> Option<i64> {
    index_sets
        .get(set)
        .filter(|s| s.kind == "interval")
        .and_then(|s| s.size)
}

/// Refuse a gap or an overlap in the regions the equations writing the
/// arrayed unknown `name` cover (esm-spec §4.9.4 item 2, Q-149), and an
/// element written outside its declared index space.
fn check_region_cover<'e>(
    flat: &FlattenedSystem,
    name: &str,
    equations: impl Iterator<Item = &'e Equation>,
) -> Result<(), FlattenError> {
    use crate::region_cover::{check_cover, lhs_region};
    let interval_size = |set: &str| interval_size(&flat.index_sets, set);
    let regions: Vec<_> = equations
        .map(|eq| lhs_region(&eq.lhs, &interval_size))
        .collect();
    let declared: Option<Vec<i64>> = flat
        .state_variables
        .get(name)
        .or_else(|| flat.observed_variables.get(name))
        .and_then(|v| v.shape.as_ref())
        .filter(|s| !s.is_empty())
        .and_then(|s| s.iter().map(|set| interval_size(set)).collect());
    let Some(defect) = check_cover(&regions, declared.as_deref()) else {
        return Ok(());
    };
    Err(balance_refusal(
        defect.message(name, &regions),
        serde_json::json!({
            "unknown": name,
            "element": defect.element(),
            "defect": defect.kind(),
        }),
    ))
}

/// The core flattening algorithm, operating over an already-`coupling_import`-
/// expanded [`EsmFile`] (see [`flatten_with_options`]).
pub(crate) fn flatten_impl(file: &EsmFile) -> Result<FlattenedSystem, FlattenError> {
    flatten_with_original_maps(file, None)
}

/// A recorded host uses private targets for incoming maps and parameter
/// stand-ins for lifted unknowns. Check the original parameter graph before
/// resolving substitutions on that rewritten host.
pub(crate) fn flatten_with_original_maps(
    file: &EsmFile,
    original_maps: Option<(&[CouplingEntry], &HashSet<String>)>,
) -> Result<FlattenedSystem, FlattenError> {
    check_component_keys(file)?;
    if !file.lifted_mounts.is_empty() {
        return crate::lift_record::flatten_recorded(file);
    }
    let has_models = file.models.as_ref().is_some_and(|m| !m.is_empty());
    let has_rs = file
        .reaction_systems
        .as_ref()
        .is_some_and(|rs| !rs.is_empty());

    if !has_models && !has_rs {
        return Err(FlattenError::Empty);
    }
    // A document built in code that still carries the deprecated
    // `initialization_equations` (no loader read it) is migrated exactly as
    // the loader migrates it (esm-spec §11.4.4).
    let migrated;
    let file = match crate::ic_migration::migrate_typed(file).map_err(FlattenError::Migration)? {
        Some(f) => {
            migrated = f;
            &migrated
        }
        None => file,
    };

    // Preflight (esm-spec §10.4): a `variable_map` `identity` transform must not
    // bridge two variables carrying declared, non-empty, and differing units.
    // Mirrors Julia's `_check_variable_map_units` (coupling_apply.jl), run before
    // collection so an incoherent identity map fails fast.
    check_variable_map_units(file, &IndexMap::new())?;
    // esm-libraries-spec §4.7.5: a species a model equation and a reaction both
    // determine.
    let species = crate::structural::conflicting_derivative_species(file);
    if !species.is_empty() {
        return Err(FlattenError::ConflictingDerivative {
            message: format!(
                "Conflicting derivative for species {species:?}: both an explicit D(X, t) \
                 equation and a reaction contribution, with no operator_compose entry naming \
                 the two components"
            ),
            species,
        });
    }
    // esm-spec §10.2: every `translate` endpoint names a variable. Runs over
    // the expanded coupling, so a library's endpoints are judged here, after
    // `coupling_import` substituted its roles.
    check_translate_endpoints(file)?;

    // esm-spec §8.5.1: a record shape structural validation could not decide
    // (a `param_to_var` target behind a `coupling_import`) is checked here,
    // against the expanded coupling sequence.
    // The same pass counts each data-fed parameter's records for `loader_fields`.
    let record_counts = crate::structural::check_record_axes_at_flatten(file)
        .map_err(FlattenError::RecordsPerSample)?;

    // The merged operator registry (esm-spec §9.6.4 rule 7, §10.7;
    // esm-libraries-spec §4.7.5 step 4): every component's registry closed
    // over its bodies' free names, then merged. Computed before collection,
    // because each component's reference sites take its rewrites as they are
    // namespaced (see [`crate::flatten_refs`]). A `variable_map` expression
    // transform's references are owned by the receiving component.
    let mut flat_reg = crate::flatten_refs::prepare(file);
    let owned_file;
    let file = match crate::flatten_refs::own_transform_refs(file, &flat_reg) {
        Some(f) => {
            owned_file = f;
            &owned_file
        }
        None => file,
    };

    // Phase 1: collect per-system lowered equations and namespaced variables.
    let (source_systems, mut per_system) = collect_component_systems(file, &flat_reg)?;

    let operators = crate::operator_refs::Instances::new(
        crate::operator_refs::OperatorRegistry::from_json(flat_reg.registry.iter()),
    );

    // The names the intermediates of operator models will have (esm-spec
    // §6.4), and the coupling entries that give an authored one resolved.
    let (operator_models, joined) = placeholder::join_operators(file, &mut per_system)?;
    let intermediates =
        placeholder::preview(file, &per_system, &operators, &operator_models)?.unwrap_or_default();
    let resolved_file;
    let file = match placeholder::resolve_coupling(file, &intermediates, &joined)? {
        Some(f) => {
            resolved_file = f;
            check_variable_map_units(&resolved_file, &intermediates.authored)?;
            &resolved_file
        }
        None => file,
    };

    // Phase 2 preflight (esm-spec §4.6 / §10.4): every `variable_map` endpoint
    // must name something the collected system carries. Run against the
    // PRE-coupling tables so an `operator_compose` `translate` merge (§10.2,
    // which legitimately consumes one of the two spellings) cannot make a
    // well-formed endpoint look unresolvable.
    check_variable_map_endpoints(file, &per_system, &intermediates, &joined.parameters)?;
    let parameter_sources = if let Some(entries) = &file.coupling {
        let parameters = &joined.parameters;
        if let Some((original, lifted_unknowns)) = original_maps {
            resolve_named_parameter_sources(original, |name| {
                parameters.contains(name) && !lifted_unknowns.contains(name)
            })?;
        }
        resolve_named_parameter_sources(entries, |name| parameters.contains(name))?
    } else {
        IndexMap::new()
    };

    // NOTE: flatten does NOT reject an undiscretized spatial operator. It used
    // to, and that was this binding's own stricter behaviour rather than the
    // format's: esm-libraries-spec §4.7.6 "Independent-variable computation" is
    // a normative algorithm that DERIVES `[:t, :x, :y, …]` from exactly those
    // operators, and says the result "is what determines whether the downstream
    // constructor produces an ODESystem or a PDESystem" — which refusing makes
    // unreachable. Python, Go and
    // TypeScript all flatten such a document and agree on the ordered lists.
    // See `derive_independent_variables` below.
    //
    // The `unlowered_operator` gate still fires where discretization is
    // genuinely required — the scalar and array simulators reject a surviving
    // rewrite-target op at COMPILE time via
    // [`crate::compile_error::CompileError::UnloweredOperatorError`] — and a
    // consumer that needs a discretized system can demand one explicitly with
    // [`reject_unlowered_operators`].

    // Phase 3: apply coupling rules, collecting rule descriptions and the
    // document-wide map of the state names the merges DELETED (issue #230).
    let CouplingOutcome {
        rules_applied: coupling_rules_applied,
        merged_variable_renames,
        coupling_rewritten_names,
        bound_inputs,
        intermediates,
        operator_models,
        operators: all_operators,
        ..
    } = apply_coupling_entries(
        file,
        &mut per_system,
        &parameter_sources,
        &operators,
        operator_models,
        &joined.entries,
    )?;

    if let Some(all) = all_operators {
        let sides = per_system.iter().flat_map(|block| &block.equations);
        let sides = sides.flat_map(|fe| [&fe.eq.lhs, &fe.eq.rhs]);
        let used = all.registry().reachable(sides);
        let mut lifted = operator_models.lifted_definitions();
        lifted.retain(|name, _| used.contains(name));
        flat_reg.registry.extend(lifted);
    }

    // Phase 4: conflict detection after coupling.
    detect_conflicts(file, &per_system)?;

    // Phase 5: collect into the final FlattenedSystem shape.
    let mut parts = assemble_output(per_system);

    // Phase 5a: post-collection variable_map parameter removals, plus the
    // source-fed array parameters that replace them from esm 1.0.0.
    apply_variable_map_removals(
        file,
        &mut parts,
        &merged_variable_renames,
        &parameter_sources,
        &joined.entries,
    )?;
    // An expression transform appended an observed to the table; it belongs at
    // the end of its component's (§4.7.5 step 4).
    parts.sort_observed_by_component();

    // The document-scoped index-set registry, which the pointwise lift extends
    // with any `_liftdim<d>_<extent>` set it has to name.
    let mut index_sets: IndexMap<String, IndexSet> = file
        .index_sets
        .as_ref()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();

    // Phase 5b: pointwise spatial lift (esm-spec §10.5).
    maybe_apply_pointwise_lift(file, &mut parts, &mut index_sets, &mut flat_reg.registry)?;
    operator_models.check_lifted_axes(&parts.state_variables, &merged_variable_renames)?;

    // Phase 5b′ (esm-libraries-spec §4.7.5 step 3a): resolve a right-hand-side
    // STRUCTURAL time derivative to the tendency this system defines for it
    // (esm-spec §4.2). Runs after the lift so it sees the equations the lift
    // produced, after reaction lowering (phase 1) so a mechanism's mass-action
    // tendency is available to a sibling model's scoped `D(Chem.O3, t)`, and
    // after coupling (phase 4) so a state merged by `operator_compose` yields
    // its WHOLE tendency rather than the first contributing term.
    let time_invariant: HashSet<String> = parts.parameters.keys().cloned().collect();
    resolve_rhs_time_derivatives(&mut parts, &mut flat_reg.registry, &time_invariant);

    // Phase 5b″: classify the `ic` equations OUT of `equations` into
    // `field_ics` (esm-libraries-spec §4.7.5 step 4). After 5b′, so an
    // `ic(y) ~ D(x, t)` reaches `field_ics` as `x`'s resolved tendency (step
    // 3a), and before 5c, so classification never sees an `ic` equation.
    read_initial_nested_arrays(&mut parts, &index_sets, &mut flat_reg.registry)?;
    place_initial_references(&mut parts, &index_sets, &mut flat_reg.registry)?;
    extract_field_ics(&mut parts, &index_sets)?;

    // No phase writes a shape inferred for an unshaped mixed-rank `ifelse`
    // (esm-spec §4.3.4) here: flatten changes no declared `shape` other than a
    // pointwise-lifted state's (esm-libraries-spec §4.7.5). The compilers infer
    // it where they build — see [`conditional_shape_promotions_with`].

    // Phase 5c: the §6.3.1 SUBSET maps, re-derived over the FINISHED system so
    // they see the equations coupling and the pointwise lift actually produced
    // rather than the ones the document declared. Each is a subset of the map
    // it classifies, in that map's document order.
    let class = flattened_classification(&parts);
    let algebraic_variables = in_document_order(
        &class.algebraic_unknowns,
        &[&parts.state_variables, &parts.observed_variables],
    );
    let brownian_parameters = in_document_order(&class.brownian_parameters, &[&parts.parameters]);
    let discrete_parameters = in_document_order(&class.discrete_parameters, &[&parts.parameters]);

    // Phase 5d: the provider-served loaded fields (esm-spec §8.5).
    let loader_fields = collect_loader_fields(file, &parts.parameters, &record_counts);

    // Phase 5e: the §4.7.6 independent-variable derivation, over the FINISHED
    // equation set (post-coupling, post-lift) plus the `ic` equations that were
    // classified out of it — the oracle derives before splitting `field_ics`
    // off, so scanning both keeps the two passes seeing the same expressions.
    let independent_variables = derive_independent_variables(&parts);

    // Phase 5g: bring a scaled ANGLE argument of `sin`/`cos`/`tan` to radians
    // (esm-spec §4.8.3, issue #409). See [`normalize_angle_arguments`].
    normalize_angle_arguments(&mut parts);

    // Decided here, on the equations as they are written, and reported after
    // the balance below.
    let shape_cover = check_shape_cover(&parts, &flat_reg.registry, &index_sets);

    // Phase 5h: write each elementwise template application (esm-spec
    // §9.6.11) as its per-cell `faq`. See [`lift_elementwise_applications`].
    lift_elementwise_applications(&mut parts, &index_sets, &mut flat_reg.registry);

    // Every lift is done: the cellwise variants they made take their final
    // names (esm-spec §9.6.11), at every site that references them.
    let renames = crate::elementwise_lift::name_cellwise_variants(&mut flat_reg.registry);
    if !renames.is_empty() {
        parts.map_sites(true, &mut |e| {
            crate::flatten_refs::rename_refs(e, &renames).unwrap_or_else(|| e.clone())
        });
    }

    let AssembledParts {
        state_variables,
        parameters,
        observed_variables,
        field_ics,
        initialization_equations,
        initialization_origins,
        guesses,
        equations,
        block_ends: _,
        continuous_events,
        discrete_events,
        lifted_shapes,
    } = parts;

    // Phase 5f: the MERGED operator registry (esm-spec §9.6.4 rule 7,
    // §10.7), as the phases above left it. Its bodies are closed, so they
    // read no component name a coupling rule rewrote.
    let mut template_registry = std::mem::take(&mut flat_reg.registry);
    // Every body in the expression form serialization writes (CONFORMANCE
    // §5.5.3.1: an integral number in `Int64` is an integer, `0.0` is `0`),
    // as the Julia binding's registry holds it: a body kept as the source
    // spelled it would reach a document that carries the definition
    // (esm-spec §9.6.4 rule 5) in another form than the equations around it.
    for entry in template_registry.values_mut() {
        canonical_body(entry);
    }

    let equation_lifted: Vec<bool> = if equations.iter().any(|fe| fe.lifted) {
        equations.iter().map(|fe| fe.lifted).collect()
    } else {
        Vec::new()
    };
    let (equations, equation_contributions): (Vec<Equation>, Vec<Vec<Contribution>>) = equations
        .into_iter()
        .map(|fe| (fe.eq, fe.contributions))
        .unzip();

    let flat = FlattenedSystem {
        independent_variables,
        state_variables,
        parameters,
        observed_variables,
        algebraic_variables,
        brownian_parameters,
        discrete_parameters,
        field_ics,
        initialization_equations,
        initialization_origins,
        guesses,
        equations,
        equation_contributions,
        equation_lifted,
        continuous_events,
        discrete_events,
        domain: file.domain.clone(),
        index_sets,
        template_registry,
        loader_fields,
        lifted_shapes,
        lifted: Vec::new(),
        applied: Vec::new(),
        metadata: FlattenMetadata {
            source_systems,
            coupling_rules_applied,
            dimension_promotions_applied: Vec::new(),
            implicit_interface_inferred: false,
            merged_variable_renames,
            coupling_rewritten_names,
            bound_inputs,
            reserved_liftings: reserved_liftings(file),
            placeholder_instances: intermediates.made,
        },
    };
    // Phase 6: the composed system balances (esm-spec §4.9.4, the flatten
    // layer of the Q-134 ruling), unless a Problem build is under way, which
    // counts once its own, more specific refusals have had their say
    // ([`BalanceScope`]).
    if !BALANCE_DEFERRED.with(Cell::get) {
        check_flattened_balance(file, &flat)?;
    }
    // Never deferred: a build would read a short array outside its range.
    shape_cover?;
    Ok(flat)
}

/// Every `variable_map` whose `lifting` is one esm-spec §10.5 reserves
/// (`mean`, `integral`), as `(from, to, lifting)` in coupling order.
fn reserved_liftings(file: &EsmFile) -> Vec<(String, String, String)> {
    file.coupling
        .iter()
        .flatten()
        .filter_map(|entry| match entry {
            CouplingEntry::VariableMap {
                from,
                to,
                lifting: Some(kind),
                ..
            } if crate::compile_error::RESERVED_LIFTINGS.contains(&kind.as_str()) => {
                Some((from.clone(), to.clone(), kind.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Write every elementwise application of the flattened equations and field
/// initial conditions (esm-spec §9.6.11) as the per-cell `faq` the build
/// would lift it to, its references kept, each binding read at the cell by
/// its parameter's role ([`crate::elementwise_lift`]); a cellwise variant the
/// lift needs is added to `registry` under a placeholder name, named once
/// every lift is done. Whether an argument is an array is decided on the
/// flattened system, after coupling: the lookup of a 0-D component that a
/// `variable_map` feeds a grid field is elementwise only once flattened. Left
/// as an application whose expansion reads an array by bare name inside the
/// definition's bracket count, a flattened system written out (expanded) and
/// read back is refused (`faq_bare_array_operand`, esm-spec §4.3.1). A field
/// initial condition `ic(x) = rhs` is lifted over `x`'s shape.
///
/// No declared `shape` changes (esm-libraries-spec §4.7.5). A lifted
/// equation's contributions collapse into the one `faq`, their origins united.
/// When the lift refuses a right-hand side (`array_shape_mismatch`), every
/// equation and initial condition is left as it was, for the build to refuse.
/// Mirrors the Julia reference `_lift_elementwise_applications_flat!`.
fn lift_elementwise_applications(
    flat: &mut AssembledParts,
    index_sets: &IndexMap<String, IndexSet>,
    registry: &mut IndexMap<String, serde_json::Value>,
) {
    let holds = crate::elementwise_lift::holds_application;
    if !flat.equations.iter().any(|fe| holds(&fe.eq.rhs))
        && !flat.field_ics.iter().any(|(_, rhs)| holds(rhs))
    {
        return;
    }
    let mut model = shapes_model(flat);
    let n_eqs = model.equations.len();
    model
        .equations
        .extend(flat.field_ics.iter().map(|(target, rhs)| Equation {
            lhs: Expr::operator(ExpressionNode {
                op: "ic".to_string(),
                args: vec![Expr::Variable(target.clone())],
                ..Default::default()
            }),
            rhs: rhs.clone(),
            ..Default::default()
        }));
    let size = |set: &str| index_set_extent(index_sets, set);
    if crate::elementwise_lift::lift_elementwise_applications_with(&mut model, &size, registry)
        .is_err()
    {
        return;
    }
    let unchanged = |a: &Expr, b: &Expr| match (a, b) {
        (Expr::Operator(a), Expr::Operator(b)) => std::sync::Arc::ptr_eq(a, b),
        (a, b) => a == b,
    };
    let mut lifted = model.equations.into_iter();
    for (fe, eq) in flat.equations.iter_mut().zip(lifted.by_ref().take(n_eqs)) {
        if unchanged(&fe.eq.rhs, &eq.rhs) {
            continue;
        }
        fe.contributions = vec![Contribution {
            expr: eq.rhs.clone(),
            origins: union_origins(&fe.contributions, None),
        }];
        fe.eq.rhs = eq.rhs;
    }
    for ((_, rhs), eq) in flat.field_ics.iter_mut().zip(lifted) {
        *rhs = eq.rhs;
    }
}

/// The flattened system's variables and equations as a [`Model`], for the
/// shape inference and the elementwise lift that read a model: each variable
/// with only its type and `shape` (all either reads), the first of a name in
/// `parameters`, `observed_variables`, `state_variables` order (the Julia
/// binding's `_flat_array_shapes`).
fn shapes_model(parts: &AssembledParts) -> Model {
    let mut variables: IndexMap<String, ModelVariable> = IndexMap::new();
    for map in [
        &parts.parameters,
        &parts.observed_variables,
        &parts.state_variables,
    ] {
        for (k, v) in map {
            variables.entry(k.clone()).or_insert_with(|| ModelVariable {
                var_type: v.var_type,
                shape: v.shape.clone(),
                ..Default::default()
            });
        }
    }
    Model {
        variables,
        equations: parts.equations.iter().map(|fe| fe.eq.clone()).collect(),
        ..Default::default()
    }
}

/// Fold the declared angle scale into every circular-trig argument, so the
/// evaluator receives RADIANS (esm-spec §4.8.3 "Angles are the ONE exception").
///
/// `deg` is a registry unit at scale π/180, so `sin(theta [deg])` is a
/// CONFORMING document — and before this it handed the stored number straight to
/// `sin`, returning `sin(90) = 0.894` where 1 was meant, with no diagnostic
/// (issue #409). The conversion is exact and has exactly one reading, which is
/// why this half converts where the dimensionless-but-scaled half refuses.
///
/// **Why here.** `flatten` is the single funnel every evaluator in this crate
/// draws from — the array oracle, the tape and the XLA
/// emitter all consume a [`FlattenedSystem`] — so
/// one phase here converts for all of them, and they cannot diverge. It is NOT
/// on the validation path (`validate` never flattens), so the checker keeps
/// seeing the authored spelling: a rewrite visible to the checker would turn
/// `sin(theta [deg])` into `sin(theta * 0.01745…)`, whose bare literal makes the
/// product UNDETERMINABLE (§4.8.4) and silently disables the very check this
/// change strengthens.
///
/// Each equation is rewritten inside each of its contributions, and its
/// right-hand side rebuilt from them (esm-libraries-spec §4.7.5).
fn normalize_angle_arguments(flat: &mut AssembledParts) {
    let mut vars: IndexMap<String, ModelVariable> = IndexMap::new();
    for m in [
        &flat.state_variables,
        &flat.parameters,
        &flat.observed_variables,
    ] {
        for (k, v) in m {
            vars.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    // A document that declares no angle at a scale other than 1 cannot be
    // rewritten, so decide that from the DECLARATIONS and walk nothing.
    let (env, _) = crate::units::build_unit_env(&vars);
    if !env
        .values()
        .any(|u| crate::units::angle_normalization_factor(u).is_some())
    {
        return;
    }

    let rewrite = |e: &mut Expr| {
        if let Some(next) = crate::units::normalize_angle_arguments(e, &env) {
            *e = next;
        }
    };
    for fe in &mut flat.equations {
        // Rebuild only an equation whose contributions the rewrite changed.
        let rewritten: Vec<Option<Expr>> = fe
            .contributions
            .iter()
            .map(|c| crate::units::normalize_angle_arguments(&c.expr, &env))
            .collect();
        if rewritten.iter().all(Option::is_none) {
            continue;
        }
        let contributions = std::mem::take(&mut fe.contributions)
            .into_iter()
            .zip(rewritten)
            .map(|(c, next)| match next {
                Some(expr) => Contribution { expr, ..c },
                None => c,
            })
            .collect();
        fe.set_contributions(contributions);
    }
    for (_, e) in &mut flat.field_ics {
        rewrite(e);
    }
    // Events are rewritten too, although no evaluator in THIS crate runs one
    // (`unsupported_construct`, esm-spec §9.6.6). The flattened form is a
    // cross-binding artefact — the Julia binding exports it to
    // ModelingToolkit, which does run events — so leaving a `sin(theta [deg])`
    // in an event condition unconverted would put the defect back in the one
    // place a binding still evaluates it, and would make the five flattened
    // forms disagree.
    for ev in &mut flat.continuous_events {
        for c in &mut ev.conditions {
            rewrite(c);
        }
        for a in &mut ev.affects {
            rewrite(&mut a.rhs);
        }
        for a in ev.affect_neg.iter_mut().flatten() {
            rewrite(&mut a.rhs);
        }
    }
    for ev in &mut flat.discrete_events {
        if let DiscreteEventTrigger::Condition { expression } = &mut ev.trigger {
            rewrite(expression);
        }
        for a in ev.affects.iter_mut().flatten() {
            rewrite(&mut a.rhs);
        }
    }
}

/// What [`conditional_shape_promotions_with`] decides.
#[derive(Debug, Default)]
pub(crate) struct ConditionalShapes {
    /// The variables whose shape the declarations decide: the index sets
    /// each is BUILT at (esm-spec §4.3.4).
    pub(crate) built: HashMap<String, Vec<String>>,
    /// The variables whose only arrays are unshaped data-fed parameters: the
    /// names of those parameters (sorted). Such a variable takes the one shape
    /// their data has, which the build reads where the data is bound
    /// ([`data_fill_shape`]).
    pub(crate) data_shaped: HashMap<String, Vec<String>>,
}

/// Give a shape to every variable declared WITHOUT one whose value is an array
/// on one arm of an `ifelse` and a scalar on the other (esm-spec §4.3.4): the
/// shape of its array arm. `X = ifelse(lev < 2, F * 2, 0.0)` with
/// `F: ["cell"]` is a `cell`-shaped array of zeros when `lev >= 2`, not a
/// scalar `0.0` (issue #664, the NEI2016 emission observeds).
///
/// **Why at build time.** Evaluating only the taken arm, a binding would make
/// `X` an array on some runs and a 0-D scalar on others — a value no compiled
/// slot can hold, and a gather `X[i]` that faults on one arm. Julia gives such
/// a variable its array arm's shape in `promote_downstream_shapes`, when it
/// builds from the flattened system. This is that step, run where Rust builds,
/// in ONE place: `simulate_array::apply_shape_rewrites`, which every
/// build route calls on the model it builds and whose result the compiled
/// model keeps (`simulate_array::ShapeTable`), so a later reader of a
/// variable's shape — a restricted `RhsProgram`, the tile layout, the static
/// observeds — takes it from there rather than inferring it again from a
/// system that may no longer decide it. It is NOT written into any document or
/// into `flatten`'s output:
/// the document as authored keeps no `shape`, saving it writes none, and the
/// flattened system keeps each variable's declared shape
/// (esm-libraries-spec §4.7.5), as Julia's does.
///
/// Only an explicitly ABSENT shape is inferred. `shape: []` declares a scalar,
/// which cannot hold an array arm, so it is left as it is (and a binding
/// refuses the mixed `ifelse` on it).
///
/// The inference reads declarations and elementwise structure only. A gather
/// whose subscripts are all scalars, and a `faq` with no output indices, are
/// scalars whatever they read, so a table lookup (`days_in_month =
/// index(const [...], m)`, an `interp.linear` expansion) is a scalar operand.
/// Operands over different index sets span their union, in order of first
/// appearance (esm-spec §4.3.4). It gives up — leaving the variable unshaped —
/// wherever that cannot decide the shape: any other op that consumes an
/// operand whole on the value path, or a name whose rank is not known
/// statically (see [`ShapeInference::var_spans`]). Each inferred shape feeds
/// the inference of the variables that read it, so a chain
/// `Y = ifelse(c, X, 0.0)` over a promoted `X` is promoted too. A body with no
/// `ifelse` on its value path is left alone: it is an array or a scalar
/// whichever way it is evaluated.
///
/// A data-fed parameter declared without a shape has the shape of its data,
/// which no declaration fixes. A variable whose value path reaches a declared
/// array is decided by that array (data of another shape could not meet it
/// elementwise); one whose only arrays are such parameters is returned in
/// [`ConditionalShapes::data_shaped`], to be decided where the data is bound.
///
/// The references of `equations` are read through `registry` (a flattened system's, or a component's): a reference
/// spans what its definition's body spans with each parameter standing for
/// what its binding spans, analysed once per definition and binding spans
/// ([`crate::operator_refs::InstanceMemo`]), never by substituting. A
/// reference to a definition `registry` does not hold is undecided.
pub(crate) fn conditional_shape_promotions_with<'a>(
    variable: &dyn Fn(&str) -> Option<&'a ModelVariable>,
    equations: impl Iterator<Item = &'a Equation> + Clone,
    index_sets: &HashMap<String, IndexSet>,
    registry: &crate::operator_refs::OperatorRegistry,
) -> ConditionalShapes {
    let mut defs: HashMap<&'a str, &'a Expr> = HashMap::new();
    let mut ode_states: HashSet<&'a str> = HashSet::new();
    for eq in equations.clone() {
        match &eq.lhs {
            Expr::Variable(v) => {
                defs.insert(v.as_str(), &eq.rhs);
            }
            Expr::Operator(node) if node.op == "D" => {
                if let Some(Expr::Variable(v)) = node.args.first() {
                    ode_states.insert(v.as_str());
                }
            }
            _ => {}
        }
    }
    let mut inference = ShapeInference {
        variable,
        defs: &defs,
        ode_states: &ode_states,
        memo: HashMap::new(),
        depth: 0,
        registry,
        params: Vec::new(),
        instances: Default::default(),
    };
    let mut out = ConditionalShapes::default();
    for eq in equations {
        let Expr::Variable(name) = &eq.lhs else {
            continue;
        };
        let Some(var) = variable(name) else {
            continue;
        };
        if var.shape.is_some() || var.var_type == VariableType::Parameter {
            continue;
        }
        let Some((spans, true)) = inference.body_spans(&eq.rhs) else {
            continue;
        };
        if !spans.axes.is_empty() {
            if crate::simulate_array::resolve_declared_shape(&spans.axes, index_sets).is_some() {
                out.built.insert(name.clone(), spans.axes);
            }
        } else if !spans.fed.is_empty() {
            out.data_shaped
                .insert(name.clone(), spans.fed.into_iter().collect());
        }
    }
    out
}

/// The shape a variable [`ConditionalShapes::data_shaped`] names takes: the
/// one non-scalar shape `shape_of` gives its data-fed parameters (`None`: a
/// parameter with no data bound, which reads its scalar default). `None` when
/// they are all scalars, or two arrays differ; the variable's rank then
/// follows its value, and a compiler that cannot hold that refuses it.
pub(crate) fn data_fill_shape(
    fed: &[String],
    mut shape_of: impl FnMut(&str) -> Option<Vec<usize>>,
) -> Option<Vec<usize>> {
    let mut out: Vec<usize> = Vec::new();
    for name in fed {
        let s = shape_of(name).unwrap_or_default();
        if s.is_empty() || s == out {
            continue;
        }
        if !out.is_empty() {
            return None;
        }
        out = s;
    }
    (!out.is_empty()).then_some(out)
}

/// What an expression's value spans, as far as declarations say: the index
/// sets of its declared arrays (empty: none), and the unshaped data-fed
/// parameters whose data's shape it also takes.
#[derive(Debug, Clone, Default, PartialEq)]
struct Spans {
    axes: Vec<String>,
    fed: BTreeSet<String>,
}

impl Spans {
    fn is_scalar(&self) -> bool {
        self.axes.is_empty() && self.fed.is_empty()
    }
}

/// The shape inference behind [`conditional_shape_promotions_with`].
struct ShapeInference<'a, 'd> {
    variable: &'d dyn Fn(&str) -> Option<&'a ModelVariable>,
    /// Each bare-LHS (`x = …`) definition's right-hand side.
    defs: &'d HashMap<&'a str, &'a Expr>,
    /// The names a `D(x, t)` equation defines.
    ode_states: &'d HashSet<&'a str>,
    /// Each name's inferred spans (`None`: not decidable, or a definition
    /// still being inferred — a cycle).
    memo: HashMap<String, Option<Spans>>,
    depth: usize,
    /// The registry references resolve against.
    registry: &'d crate::operator_refs::OperatorRegistry,
    /// While a definition's body is read: what each of its parameters'
    /// bindings spans (innermost body last).
    params: Vec<HashMap<String, (Spans, bool)>>,
    /// What a definition's body spans, per definition and the spans of its
    /// bindings.
    instances: std::rc::Rc<crate::operator_refs::InstanceMemo<String, Option<(Spans, bool)>>>,
}

/// How deep [`ShapeInference::var_spans`] follows definitions before it
/// gives up (and leaves the variable unshaped) rather than risk the stack.
const CONDITIONAL_SHAPE_MAX_DEPTH: usize = 256;

impl ShapeInference<'_, '_> {
    /// What a name's value spans, or `None` when its rank is not known
    /// statically. A declared `shape` is authoritative (`[]` is a scalar), and
    /// so are `t`, an unshaped parameter that no data source feeds, and an
    /// unshaped ODE state. An unshaped data-fed parameter spans its data. An
    /// unshaped variable a bare `x = …` equation defines spans what its body
    /// does. Anything else unshaped — an unknown defined some other way (an
    /// indexed LHS, an algebraic constraint) — is undecided.
    fn var_spans(&mut self, name: &str) -> Option<Spans> {
        if name == "t" {
            return Some(Spans::default());
        }
        if let Some(known) = self.memo.get(name) {
            return known.clone();
        }
        let var = (self.variable)(name)?;
        let spans = match (&var.shape, var.var_type) {
            (Some(shape), _) => Some(Spans {
                axes: shape.clone(),
                fed: BTreeSet::new(),
            }),
            (None, VariableType::Parameter) => Some(Spans {
                axes: Vec::new(),
                fed: var
                    .update
                    .as_ref()
                    .and_then(crate::simulate_array::data_feed_source)
                    .map(|_| name.to_string())
                    .into_iter()
                    .collect(),
            }),
            (None, VariableType::Unknown) => match self.defs.get(name) {
                Some(body) if self.depth < CONDITIONAL_SHAPE_MAX_DEPTH => {
                    self.memo.insert(name.to_string(), None);
                    self.depth += 1;
                    let spans = self.body_spans(body).map(|(spans, _)| spans);
                    self.depth -= 1;
                    spans
                }
                Some(_) => None,
                None => self.ode_states.contains(name).then(Spans::default),
            },
        };
        self.memo.insert(name.to_string(), spans.clone());
        spans
    }

    /// What an expression that is elementwise down to its leaves spans, and
    /// whether an `ifelse` is on its value path; or `None` when an op in it
    /// consumes an operand whole. Operands over different index sets span
    /// their union, in order of first appearance (esm-spec §4.3.4).
    /// A gather with scalar subscripts, a `faq` with no output indices, a
    /// `const` whose value is a number and `true`/`false` are leaves: scalars,
    /// with no `ifelse` on the value path.
    fn body_spans(&mut self, e: &Expr) -> Option<(Spans, bool)> {
        match e {
            Expr::Number(_) | Expr::Integer(_) => Some((Spans::default(), false)),
            Expr::Variable(v) => {
                if let Some(bound) = self.params.last().and_then(|p| p.get(v)) {
                    return Some(bound.clone());
                }
                self.var_spans(v).map(|spans| (spans, false))
            }
            Expr::Operator(node) if node.op == crate::operator_refs::APPLY_OP => {
                self.reference_spans(node)
            }
            Expr::Operator(node) if node.op == "index" => {
                for sub in node.args.iter().skip(1) {
                    if !self.body_spans(sub)?.0.is_scalar() {
                        return None;
                    }
                }
                Some((Spans::default(), false))
            }
            Expr::Operator(node)
                if node.op == "faq" && node.output_idx.as_ref().is_some_and(Vec::is_empty) =>
            {
                Some((Spans::default(), false))
            }
            // A scalar literal written as a node: a `const` whose value is a
            // number (a unit-bearing constant, esm-spec §4.8.5, such as the
            // calendar templates' `86400 s`), and `true`/`false`. An array
            // `const` is anonymous (no index sets), so it stays undecided.
            Expr::Operator(node)
                if (node.op == "const"
                    && node
                        .value
                        .as_ref()
                        .is_some_and(crate::ConstValue::is_number))
                    || node.op == "true"
                    || node.op == "false" =>
            {
                Some((Spans::default(), false))
            }
            Expr::Operator(node) => {
                let op = crate::op_registry::elementwise_op(node)?;
                let mut saw_ifelse = op == "ifelse";
                let mut out = Spans::default();
                for a in &node.args {
                    let (spans, ifelse) = self.body_spans(a)?;
                    saw_ifelse |= ifelse;
                    out.fed.extend(spans.fed);
                    for axis in spans.axes {
                        if !out.axes.contains(&axis) {
                            out.axes.push(axis);
                        }
                    }
                }
                Some((out, saw_ifelse))
            }
        }
    }

    /// What a reference spans: its definition's body with each parameter
    /// standing for what its binding spans (read in the reference's scope),
    /// once per definition and binding spans.
    fn reference_spans(&mut self, node: &ExpressionNode) -> Option<(Spans, bool)> {
        let r = crate::operator_refs::reference_node(node)?;
        let def = std::sync::Arc::clone(self.registry.resolve(&r)?);
        let body = def.body.as_ref()?;
        let mut bound: HashMap<String, (Spans, bool)> = HashMap::new();
        for p in &def.params {
            if let Some(b) = r.binding(p) {
                // A parameter whose binding is not elementwise (a table, an
                // axis, a literal of the instance) is read where its role
                // puts it; the body decides whether that matters.
                if let Some(s) = self.body_spans(b) {
                    bound.insert(p.clone(), s);
                }
            }
        }
        let mut keyed: Vec<String> = bound
            .iter()
            .map(|(p, (s, i))| format!("{p}\0{:?}\0{:?}\0{i}", s.axes, s.fed))
            .collect();
        keyed.sort();
        let key = keyed.join("\x01");
        if self.depth >= CONDITIONAL_SHAPE_MAX_DEPTH {
            return None;
        }
        let memo = std::rc::Rc::clone(&self.instances);
        let out = memo.get_or_compute(&def.name, &key, || {
            self.params.push(bound);
            self.depth += 1;
            let out = self.body_spans(body);
            self.depth -= 1;
            self.params.pop();
            out
        });
        (*out).clone()
    }
}

/// A registry entry's `body` rewritten through the typed expression, in the
/// form serialization writes (numbers canonical, CONFORMANCE §5.5.3.1). A
/// body that has no typed form is left as it is.
fn canonical_body(entry: &mut serde_json::Value) {
    let Some(body) = entry.get_mut("body") else {
        return;
    };
    if let Ok(x) = serde_json::from_value::<Expr>(body.clone())
        && let Ok(v) = serde_json::to_value(&x)
    {
        *body = v;
    }
}

/// `block` (a component's carried template registry) with every match-less
/// body's free names made EXPLICIT parameters (esm-spec §10.7;
/// esm-libraries-spec §4.7.5 step 2), and the parameters each changed template
/// gained.
///
/// Entries are visited in block order, callees (templates of `block` the body
/// references) first. A body's free names are the variable leaves it reads, and
/// the `join` key columns and overlap envelope factors it names, that it
/// does not bind itself (an enclosing `output_idx`, `ranges` key or `integral`
/// variable binds every name below it), binding values of nested references
/// included, that are not its parameters; first every nested reference binds
/// its callee's added parameters to the same names ([`bind_added_params`]).
/// The free names, sorted by UTF-8 bytes, are appended to `params`; the body
/// is rewritten only when a nested reference gained a binding. A declaration
/// with no body, or with a `match`, is unchanged.
///
/// Expansion substitutes a body into its call site, whose scope then names the
/// body's free names; binding each free name to itself at the site gives the
/// same names in the same scope, so a reference that binds the added
/// parameters denotes the same expansion. Mirrors the Julia reference
/// `_tpl_explicit_free`.
pub(crate) fn close_template_bodies(
    block: &serde_json::Map<String, serde_json::Value>,
) -> (
    serde_json::Map<String, serde_json::Value>,
    HashMap<String, Vec<String>>,
) {
    struct Close<'a> {
        block: &'a serde_json::Map<String, serde_json::Value>,
        out: HashMap<String, serde_json::Value>,
        visiting: HashSet<String>,
        added: HashMap<String, Vec<String>>,
    }
    fn callees(e: &Expr, out: &mut Vec<String>) {
        if let Expr::Operator(node) = e {
            if node.op == crate::lower_expression_templates::APPLY_OP_NAME
                && let Some(n) = &node.name
            {
                out.push(n.clone());
            }
            node.for_each_child(&mut |c| callees(c, out));
        }
    }
    fn free_leaves(e: &Expr, bound: &HashSet<String>, out: &mut BTreeSet<String>) {
        match e {
            // `\0`-prefixed names are internal sentinels, never reads.
            Expr::Variable(n) if !bound.contains(n) && !n.starts_with('\0') => {
                out.insert(n.clone());
            }
            Expr::Operator(node) => {
                let binders = node.binders(Binders::SCOPE);
                let inner_owned;
                let inner = if binders.is_empty() {
                    bound
                } else {
                    let mut i = bound.clone();
                    i.extend(binders.into_iter().map(str::to_string));
                    inner_owned = i;
                    &inner_owned
                };
                // A `join` clause's key columns and overlap envelope factors
                // are plain strings that read variables as a leaf does (the
                // names `namespace_join_names` scopes); one naming a loop
                // symbol of this node or an enclosing one is a binder.
                if let Some(join) = &node.join {
                    let mut add = |n: &String| {
                        if !inner.contains(n) && !n.starts_with('\0') {
                            out.insert(n.clone());
                        }
                    };
                    for c in join {
                        for [l, r] in &c.on {
                            add(l);
                            add(r);
                        }
                        if let Some(ov) = &c.overlap {
                            ov.src_env.iter().for_each(&mut add);
                            ov.tgt_env.iter().for_each(&mut add);
                        }
                    }
                }
                node.for_each_child(&mut |c| free_leaves(c, inner, out));
            }
            _ => {}
        }
    }
    impl Close<'_> {
        fn visit(&mut self, name: &str) {
            if self.out.contains_key(name) || !self.visiting.insert(name.to_string()) {
                return;
            }
            let decl = &self.block[name];
            let body = decl.get("body");
            let has_match = decl.get("match").is_some_and(|m| !m.is_null());
            let parsed = match body {
                Some(b) if !has_match => serde_json::from_value::<Expr>(b.clone()).ok(),
                _ => None,
            };
            // No body, a `match` rule, or a body that is not an Expression:
            // carried verbatim.
            let Some(typed) = parsed else {
                self.out.insert(name.to_string(), decl.clone());
                return;
            };
            let mut cs = Vec::new();
            callees(&typed, &mut cs);
            for c in cs {
                if self.block.contains_key(&c) {
                    self.visit(&c);
                }
            }
            let bound = bind_added_params(&typed, &self.added);
            let params: Vec<String> = decl
                .get("params")
                .and_then(|p| p.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let mut free = BTreeSet::new();
            free_leaves(&bound, &HashSet::new(), &mut free);
            let free: Vec<String> = free.into_iter().filter(|n| !params.contains(n)).collect();
            let body_changed = bound != typed;
            if !body_changed && free.is_empty() {
                self.out.insert(name.to_string(), decl.clone());
                return;
            }
            let mut nd = decl.clone();
            if let Some(obj) = nd.as_object_mut() {
                if body_changed && let Ok(v) = serde_json::to_value(&bound) {
                    obj.insert("body".to_string(), v);
                }
                if !free.is_empty() {
                    let all = params
                        .iter()
                        .chain(free.iter())
                        .map(|n| serde_json::Value::String(n.clone()))
                        .collect();
                    obj.insert("params".to_string(), serde_json::Value::Array(all));
                }
            }
            if !free.is_empty() {
                self.added.insert(name.to_string(), free);
            }
            self.out.insert(name.to_string(), nd);
        }
    }
    let mut st = Close {
        block,
        out: HashMap::new(),
        visiting: HashSet::new(),
        added: HashMap::new(),
    };
    for name in block.keys() {
        st.visit(name);
    }
    let Close { mut out, added, .. } = st;
    let closed = block
        .keys()
        .map(|n| (n.clone(), out.remove(n).unwrap_or_else(|| block[n].clone())))
        .collect();
    (closed, added)
}

/// `e` with every reference to a template of `added` ([`close_template_bodies`])
/// binding each added parameter to the same name, `n => n`. A binding the
/// reference already has is kept. Mirrors the Julia reference
/// `_tpl_bind_explicit`.
fn bind_added_params(e: &Expr, added: &HashMap<String, Vec<String>>) -> Expr {
    let Expr::Operator(node) = e else {
        return e.clone();
    };
    if added.is_empty() {
        return e.clone();
    }
    let mut out = node.map_children(&mut |c| bind_added_params(c, added));
    if out.op == crate::lower_expression_templates::APPLY_OP_NAME
        && let Some(names) = out.name.as_ref().and_then(|n| added.get(n))
    {
        let b = out.bindings.get_or_insert_with(Default::default);
        for n in names {
            b.entry(n.clone())
                .or_insert_with(|| Expr::Variable(n.clone()));
        }
    }
    Expr::operator(out)
}

/// Phase 5e of [`flatten`]: the independent variables of the flattened system
/// (esm-libraries-spec §4.7.6 "Independent-variable computation").
///
/// The spec's three steps:
///
/// 1. **Start with `["t"]`.** Time is always an independent variable.
/// 2. **Scan every equation for spatial operators** — a `D` whose `wrt` is
///    not the time variable, or any other undiscretized differential (a user
///    op naming its axis in `dim`) — and add each spatial dimension they
///    reference.
/// 3. **Scan every `domains` entry for spatial axes** and add them. VACUOUS
///    since v0.8.0: `Domain.spatial` was removed, and the surviving `domain`
///    carries only `independent_variable` / `temporal` / `element_type` /
///    `array_type`. There is no spatial domain left to scan, so the operators
///    in the equations are the whole signal.
///
/// Step 2's signal is harvested STRUCTURALLY, from the axis-naming `dim` scalar
/// field (esm-spec §4.9.1) and from a spatial `wrt` — never from a hardcoded
/// op-name list, so no op name carries a spatial-detection privilege over a
/// custom rewrite-target op. A DISCRETIZED system has folded its spatial axes
/// into array dimensions and carries no such node, so it yields nothing and
/// stays a pure ODE with `["t"]`.
///
/// **Ordering.** `t` first, then the spatial axes in DOCUMENT ORDER, like every
/// other ordered field in step 4 — the order the scan first encounters them,
/// which is the order the document names them (`full_coupled` →
/// `["t", "lon", "lat", "lev"]`). The axes are never sorted: the axis order is
/// the order a downstream array layout follows, so sorting would silently
/// permute the modeller's axes.
fn derive_independent_variables(parts: &AssembledParts) -> Vec<String> {
    // First-encounter order, deduplicated. `out` doubles as the seen-set: it
    // starts with "t", which also drops a spatial `wrt` naming time.
    let mut out = vec!["t".to_string()];
    let mut scan = |e: &Expr| collect_spatial_dims(e, &mut out);
    for fe in &parts.equations {
        scan(&fe.eq.lhs);
        scan(&fe.eq.rhs);
    }
    for (_, rhs) in &parts.field_ics {
        scan(rhs);
    }
    // Step 3 is vacuous — see the doc comment.
    out
}

/// Collect the spatial dimension labels an UNDISCRETIZED differential names
/// anywhere in `expr`. Helper of [`derive_independent_variables`].
fn collect_spatial_dims(expr: &Expr, out: &mut Vec<String>) {
    let Expr::Operator(node) = expr else { return };
    // The axis a custom differential (a user op, `integral`) iterates over. Only an undiscretized differential carries it; no
    // evaluable-core op uses `dim`.
    if let Some(dim) = &node.dim
        && !out.iter().any(|d| d == dim)
    {
        out.push(dim.clone());
    }
    // A SPATIAL `D`: `wrt` naming an axis other than time. The structural
    // `D(u, t)` of an ODE is excluded, as is a `D` with no `wrt` (time by
    // default).
    if let Some(wrt) = &node.wrt
        && wrt != "t"
        && !out.iter().any(|d| d == wrt)
    {
        out.push(wrt.clone());
    }
    node.for_each_child(&mut |child| collect_spatial_dims(child, out));
}

/// Demand that `flat` carry NO undiscretized rewrite-target operator, reporting
/// the first offender as [`FlattenError::UnloweredOperator`] (the uniform
/// `unlowered_operator` code, esm-spec §4.2 / §9.6.8).
///
/// [`flatten`] itself does NOT run this: a PDE is a legitimate flattened system
/// whose spatial axes §4.7.6 records in
/// [`FlattenedSystem::independent_variables`], and refusing it would make
/// `PDESystem` construction unreachable. This is
/// for a consumer that genuinely REQUIRES a discretized system and wants to say
/// so before it starts work; the scalar and array simulators enforce the same
/// rule at compile time on their own, through
/// [`crate::compile_error::CompileError::UnloweredOperatorError`].
///
/// The tier decision is delegated wholesale to [`crate::op_registry`], so this
/// keeps no hand-maintained op-name list.
pub fn reject_unlowered_operators(flat: &FlattenedSystem) -> Result<(), FlattenError> {
    match first_unlowered_operator(flat) {
        Some(op) => Err(FlattenError::UnloweredOperator { op }),
        None => Ok(()),
    }
}

/// The name of the first undiscretized rewrite-target operator in `flat`, or
/// `None` when the system is fully discretized.
///
/// The query form of [`reject_unlowered_operators`], for a caller that already
/// has its own error type — the scalar and array simulators use it to report a
/// PDE that reached them with the uniform `unlowered_operator` code
/// ([`crate::compile_error::CompileError::UnloweredOperatorError`]) rather than
/// the vaguer "unsupported dimensionality", preserving the cross-binding
/// diagnostic esm-spec §4.2 / §9.6.8 specifies.
pub fn first_unlowered_operator(flat: &FlattenedSystem) -> Option<String> {
    for eq in &flat.equations {
        for side in [&eq.lhs, &eq.rhs] {
            if let Err(FlattenError::UnloweredOperator { op }) = reject_spatial_operators(side) {
                return Some(op);
            }
        }
    }
    // A reference denotes its expansion (esm-spec §9.6.3 constraint 6): each
    // instance the equations reach is walked once, its literal parameters in
    // place.
    for inst in reached_instances(flat) {
        if let Err(FlattenError::UnloweredOperator { op }) = reject_spatial_operators(&inst.body) {
            return Some(op);
        }
    }
    None
}

/// Every definition instance the flattened equations reach, each once.
fn reached_instances(
    flat: &FlattenedSystem,
) -> Vec<std::sync::Arc<crate::operator_refs::Instance>> {
    let reg = flat.operators();
    let roots: Vec<&Expr> = flat
        .equations
        .iter()
        .flat_map(|e| [&e.lhs, &e.rhs])
        .collect();
    reg.instances(roots)
}

/// [`first_unlowered_operator`] with, for an unresolved call of a defined
/// operator (any op but `D`), the explanation esm-spec §9.6.6 asks for: each
/// definition of it in the system's merged registry and why it was not
/// eligible at this call, or that none is in scope (a placeholder), formatted
/// as ` (…)`; empty for a `D`.
pub fn first_unlowered_call(flat: &FlattenedSystem) -> Option<(String, String)> {
    fn find(expr: &Expr) -> Option<&crate::ExpressionNode> {
        let Expr::Operator(node) = expr else {
            return None;
        };
        if matches!(
            crate::op_registry::check_node(node),
            Err(crate::op_registry::OpError::Unlowered { .. })
        ) {
            return Some(node);
        }
        let mut hit = None;
        node.for_each_child(&mut |child| {
            if hit.is_none() {
                hit = find(child);
            }
        });
        hit
    }
    let instances = reached_instances(flat);
    let sides = flat
        .equations
        .iter()
        .flat_map(|eq| [&eq.lhs, &eq.rhs])
        .chain(instances.iter().map(|i| &i.body));
    for side in sides {
        {
            if let Some(node) = find(side) {
                let why = if node.op == "D" {
                    String::new()
                } else {
                    let call = serde_json::to_value(node).unwrap_or_default();
                    format!(
                        " ({})",
                        crate::lower_expression_templates::explain_unresolved_call(
                            &call,
                            &flat.template_registry,
                            &std::collections::BTreeMap::new(),
                        )
                    )
                };
                return Some((node.op.clone(), why));
            }
        }
    }
    None
}

/// The name a right-hand-side structural `D` differentiates, for the first such
/// node in `flat` that [`resolve_rhs_time_derivatives_per_contribution`] left standing — or
/// `None` when every one of them resolved.
///
/// The companion gate to that phase, and the second half of esm-spec §4.2's
/// right-hand-side `D` rule. The phase resolves a `D` over an unknown that
/// carries a differential equation; everything else it deliberately leaves
/// alone, because resolving it would be symbolic differentiation and the format
/// defines none:
///
/// * `D` of an OBSERVED or a PARAMETER,
/// * `D` of a compound expression (`D(a*b, t)`),
/// * a self- or mutually-referential tendency chain, which the phase stops
///   expanding rather than looping.
///
/// Each of those is a rewrite-target that reached evaluation unlowered, and
/// §4.2 says an implementation MUST NOT invent a value for it — **in particular
/// not `0`**, which is what all three Rust evaluators used to return and what
/// made three shipped documents compute silent zeros. So both compile paths ask
/// this before they build.
///
/// This is a SEPARATE query from [`first_unlowered_operator`] rather than a new
/// case inside it, for two reasons. It is RHS-only — a `D` on an equation's
/// left-hand side is what makes the equation differential and must never be
/// reported — and `first_unlowered_operator` is reached only from behind the
/// `independent_variables != ["t"]` guard in both compile paths, so a 0-D
/// document (which is exactly where `dxdt ~ D(x, t)` is written) never passes
/// through it at all.
///
/// The returned string is the differentiated operand rendered for the
/// diagnostic, not a variable that can be looked up: `D` of a compound has no
/// name, so it renders as the expression.
pub fn first_unresolved_rhs_time_derivative(flat: &FlattenedSystem) -> Option<String> {
    flat.equations
        .iter()
        .map(|eq| &eq.rhs)
        .chain(flat.field_ics.iter().map(|(_, rhs)| rhs))
        .chain(flat.initialization_equations.iter().map(|eq| &eq.rhs))
        .find_map(first_rhs_time_derivative)
}

/// The operand of the first structural `D` anywhere inside `expr`, rendered.
fn first_rhs_time_derivative(expr: &Expr) -> Option<String> {
    let Expr::Operator(node) = expr else {
        return None;
    };
    if is_structural_time_derivative(node) {
        return Some(match &node.args[0] {
            Expr::Variable(name) => name.clone(),
            other => format!("{other}"),
        });
    }
    let mut found: Option<String> = None;
    node.for_each_child(&mut |child| {
        if found.is_none() {
            found = first_rhs_time_derivative(child);
        }
    });
    found
}

/// Phase 5d of [`flatten`]: the provider-served loaded fields
/// (esm-spec §8.5; esm-libraries-spec §4.7.5 step 4 `loader_fields`).
///
/// One descriptor per flattened PARAMETER carrying a `data`-kind `update`, in
/// the document order of `parameters`. `cadence` follows the source-seeded
/// refinement of CONFORMANCE_SPEC §5.7.2: a source WITH a `temporal` block is
/// time-varying (`"discrete"`), one without it is read once (`"const"`).
fn collect_loader_fields(
    file: &EsmFile,
    parameters: &IndexMap<String, ModelVariable>,
    record_counts: &std::collections::HashMap<String, u8>,
) -> Vec<LoaderField> {
    let mut out = Vec::new();
    for (name, var) in parameters {
        let Some(spec) = &var.update else { continue };
        let rules: &[crate::types::ParameterUpdate] = match spec {
            crate::types::ParameterUpdateSpec::Single(rule) => std::slice::from_ref(rule),
            crate::types::ParameterUpdateSpec::Several(rules) => rules,
        };
        for rule in rules {
            let Some(source) = rule.data_source() else {
                continue;
            };
            let Some(binding) = rule.value().and_then(|v| v.from.as_ref()) else {
                continue;
            };
            let declared = file.data_sources.as_ref().and_then(|ds| ds.get(source));
            let has_temporal = declared.is_some_and(|ds| ds.temporal.is_some());
            // The count the flatten-time record check took from the
            // document (esm-spec §8.5.1); a parameter that check did not
            // reach in the document counts from its flattened `shape`.
            let records = record_counts.get(name).copied().unwrap_or_else(|| {
                let shapes: Vec<Vec<String>> = var.shape.iter().cloned().collect();
                crate::structural::records_from_shapes(&shapes, |d| {
                    crate::structural::record_axis_state(file, d, false)
                })
                .ok()
                .flatten()
                .unwrap_or(1)
            });
            out.push(LoaderField {
                name: name.clone(),
                owner: name
                    .rsplit_once('.')
                    .map(|(owner, _)| owner.to_string())
                    .unwrap_or_default(),
                source: source.to_string(),
                file_variable: binding.file_variable.clone(),
                cadence: if has_temporal { "discrete" } else { "const" }.to_string(),
                records_per_sample: records,
            });
            break; // one parameter is fed by one source
        }
    }
    out
}

/// Phase 1 of [`flatten`]: build one [`SystemBlock`] per component — models
/// first (spec §4.7.5 step 2), then reaction systems lowered to ODE
/// equations — each with dot-namespaced variables and equations. Within each
/// kind, components keep the order the document declares them
/// (esm-libraries-spec §4.7.5 step 4, "Ordering"). Returns the contributing
/// system names (provenance) alongside the blocks.
fn collect_component_systems(
    file: &EsmFile,
    flat_reg: &crate::flatten_refs::FlatRegistry,
) -> Result<(Vec<String>, Vec<SystemBlock>), FlattenError> {
    let mut source_systems = Vec::new();
    let mut per_system: Vec<SystemBlock> = Vec::new();
    let names = DocumentNames {
        independent: crate::structural::independent_variable(file),
        coordinates: crate::structural::document_coordinate_names(file),
        dotted: crate::classification::DottedTargets::of(file.models.as_ref()),
    };

    // Models first (spec §4.7.5 step 2), in the order the DOCUMENT declares
    // them (esm-libraries-spec §4.7.5 step 4, "Ordering"): key order is
    // observable in the flattened parameter vector, so it is never sorted.
    if let Some(models) = &file.models {
        for (name, model) in models {
            let block = build_model_block(
                name,
                model,
                flat_reg.component(&format!("models.{name}")),
                &names,
            )?;
            source_systems.push(name.clone());
            per_system.push(block);
        }
    }

    // Reaction systems next — lowered to ODE equations then namespaced.
    if let Some(rsystems) = &file.reaction_systems {
        for (name, rs) in rsystems {
            let block = build_reaction_block(
                name,
                rs,
                flat_reg.component(&format!("reaction_systems.{name}")),
                &names,
            )?;
            source_systems.push(name.clone());
            per_system.push(block);
        }
    }

    Ok((source_systems, per_system))
}

/// Descriptions and name mappings collected while applying the coupling rules.
#[derive(Default)]
struct CouplingOutcome {
    /// Human-readable descriptions of the rules applied, in order.
    rules_applied: Vec<String>,
    /// Every state spelling an `operator_compose` renaming match DELETED,
    /// mapped onto the survivor it was folded into (issue #230). A CONSUMER
    /// map: it says where a name went.
    merged_variable_renames: IndexMap<String, String>,
    /// Every name a coupling rule rewrote OUT of the equations, for the
    /// registry guard alone. Not a consumer map: it says a name is GONE, not
    /// where it went.
    coupling_rewritten_names: BTreeSet<String>,
    /// See [`FlattenMetadata::bound_inputs`].
    bound_inputs: IndexMap<String, (String, Option<f64>)>,
    /// The operator models expanded so far, one instance of each intermediate
    /// per state (esm-spec §6.4).
    expansions: Vec<placeholder::Expansion>,
    /// How the names of the intermediates resolve, once every
    /// `operator_compose` entry has run.
    intermediates: placeholder::Names,
    /// What the operator models use and read (esm-spec §6.4).
    operator_models: placeholder_axes::OperatorModels,
    /// The definitions of the document and those lifted for states with added
    /// axes, once there are any.
    operators: Option<crate::operator_refs::Instances>,
}

/// Phase 3 of [`flatten`]: apply `operator_compose`, `couple`, and
/// `variable_map` entries in kind order (§4.7.1–§4.7.4). `joined` are the
/// entries [`placeholder::join_operators`] applied before.
fn apply_coupling_entries(
    file: &EsmFile,
    per_system: &mut Vec<SystemBlock>,
    parameter_sources: &IndexMap<String, ParameterSource>,
    operators: &crate::operator_refs::Instances,
    models: placeholder_axes::OperatorModels,
    joined: &HashSet<usize>,
) -> Result<CouplingOutcome, FlattenError> {
    let mut outcome = CouplingOutcome {
        operator_models: models,
        ..CouplingOutcome::default()
    };
    let Some(entries) = &file.coupling else {
        return Ok(outcome);
    };

    // BY KIND, not by array position. §4.7.1 runs before §4.7.2 and §4.7.3 so
    // that placeholder expansion and the RHS merge happen before a `couple`
    // connector term or a `variable_map` substitution rewrites the dependent
    // variable names out from under them — the operator terms belong to the
    // ODE the component authored, and folding a connector term in first would
    // stack the two contributions in the wrong order (a visible divergence:
    // `advanced_coupling` declares `couple` first and `operator_compose`
    // third, and the oracle still emits the transport terms ahead of the
    // deposition sink). Within a kind, array order is preserved.
    //
    // `coupling_rules_applied` stays in DECLARATION order: it is provenance
    // for the document as authored, not a trace of the application schedule.
    let kind_rank = |entry: &CouplingEntry| match entry {
        CouplingEntry::OperatorCompose { .. } => 0,
        CouplingEntry::Couple { .. } => 1,
        _ => 2,
    };
    let mut descriptions: Vec<Option<String>> = vec![None; entries.len()];
    let independent = crate::structural::independent_variable(file);
    let no_index_sets = IndexMap::new();
    let index_sets = file.index_sets.as_ref().unwrap_or(&no_index_sets);
    placeholder::mark_intermediates(&outcome.operator_models, per_system);
    for rank in 0..=2 {
        if rank == 1 {
            // Every operator_compose entry has run, so each intermediate has
            // the instances it will have. While it has one, a consumer that
            // holds the authored name reads that one (esm-spec §6.4).
            let models = &mut outcome.operator_models;
            let unmatched = placeholder::drop_unmatched(entries, per_system, models)?;
            models.check_reads(per_system)?;
            outcome.expansions.extend(unmatched);
            let names =
                placeholder::Names::of(&outcome.expansions, &outcome.merged_variable_renames);
            names.resolve_blocks(per_system)?;
            outcome
                .coupling_rewritten_names
                .extend(names.gone().cloned());
            compose_renames(&mut outcome.merged_variable_renames, names.renames.clone());
            outcome.intermediates = names;
        }
        for (i, entry) in entries.iter().enumerate() {
            if kind_rank(entry) != rank {
                continue;
            }
            let mut one = Vec::new();
            apply_coupling_entry(
                entry,
                i,
                per_system,
                &mut one,
                &mut outcome,
                parameter_sources,
                index_sets,
                operators,
                &independent,
                joined.contains(&i),
            )?;
            descriptions[i] = one.into_iter().next();
        }
    }
    outcome
        .rules_applied
        .extend(descriptions.into_iter().flatten());
    // Every merged-away spelling is a rewritten name too: `retarget_merged_names`
    // deleted it from the tables and rewrote every equation off it, exactly as a
    // NAMED `variable_map` transform does to its `to` (Julia's
    // `union!(map_rewritten_names, keys(merged_renames))`).
    outcome
        .coupling_rewritten_names
        .extend(outcome.merged_variable_renames.keys().cloned());
    Ok(outcome)
}

#[derive(Clone)]
struct ParameterSource {
    name: String,
    // From the innermost scale to the outermost, so the rewrite can preserve
    // the rounding of each multiplication rather than multiply the factors.
    scales: Vec<f64>,
}

/// Resolve named replacements before rewriting and removing parameters.
/// The first edge replacing a parameter determines its binding.
fn resolve_named_parameter_sources(
    entries: &[CouplingEntry],
    is_parameter: impl Fn(&str) -> bool,
) -> Result<IndexMap<String, ParameterSource>, FlattenError> {
    let mut direct = IndexMap::new();
    for entry in entries {
        if let CouplingEntry::VariableMap {
            from,
            to,
            transform: VariableMapTransform::Named(_),
            factor,
            ..
        } = entry
            && from != to
            && is_parameter(to)
        {
            direct
                .entry(to.as_str())
                .or_insert((from.as_str(), *factor));
        }
    }

    let mut resolved = IndexMap::<String, ParameterSource>::new();
    for &target in direct.keys() {
        if resolved.contains_key(target) {
            continue;
        }
        let mut path = IndexMap::new();
        let mut current = target;
        let mut source = loop {
            if let Some(source) = resolved.get(current) {
                break source.clone();
            }
            let Some(&(next, factor)) = direct.get(current) else {
                break ParameterSource {
                    name: current.to_string(),
                    scales: Vec::new(),
                };
            };
            if path.insert(current, factor).is_some() {
                return Err(FlattenError::VariableMapCycle {
                    variable: current.to_string(),
                });
            }
            current = next;
        };
        for (name, factor) in path.into_iter().rev() {
            if let Some(factor) = factor.filter(|factor| *factor != 1.0) {
                source.scales.push(factor);
            }
            resolved.insert(name.to_string(), source.clone());
        }
    }
    Ok(resolved)
}

/// Fold a merge's fresh rename map into the running document-wide one.
///
/// Renames CHAIN: if an earlier `operator_compose` merged `B.x` onto `A.x` and a
/// later one merges `A.x` onto `C.x`, a document that still names `B.x` must
/// land on `C.x` — so the accumulated map's VALUES are retargeted through the
/// new map before the new pairs are added.
fn compose_renames(acc: &mut IndexMap<String, String>, next: IndexMap<String, String>) {
    for survivor in acc.values_mut() {
        if let Some(further) = next.get(survivor.as_str()) {
            *survivor = further.clone();
        }
    }
    acc.extend(next);
}

/// The survivor `name` resolves to, or `name` itself.
fn resolve_renamed<'a>(name: &'a str, renames: &'a IndexMap<String, String>) -> &'a str {
    renames.get(name).map(String::as_str).unwrap_or(name)
}

/// Rewrite a `couple` connector's by-name endpoints off names an earlier merge
/// deleted (issue #230).
///
/// `operator_compose` entries run before `couple` and `variable_map` (§4.7.5
/// step 3 ordering) and a renaming merge DELETES the spelling it consumed. The
/// document-wide retarget ([`retarget_merged_names`]) reaches equation ASTs only
/// — a connector's `from` / `to` is a plain scoped-reference STRING carried on
/// the entry, so an entry that has not run yet can still name a state that has
/// moved, and the connector then matches nothing and is dropped in SILENCE.
///
/// Returns a rewritten CLONE (borrowing the original when nothing changes), so
/// the source document keeps what its author wrote.
fn retarget_connector<'a>(
    connector: &'a serde_json::Value,
    renames: &IndexMap<String, String>,
) -> std::borrow::Cow<'a, serde_json::Value> {
    use std::borrow::Cow;
    if renames.is_empty() {
        return Cow::Borrowed(connector);
    }
    let Some(eqs) = connector.get("equations").and_then(|e| e.as_array()) else {
        return Cow::Borrowed(connector);
    };
    let subs: HashMap<String, Expr> = renames
        .iter()
        .map(|(from, to)| (from.clone(), Expr::Variable(to.clone())))
        .collect();
    let mut changed = false;
    let mut out_eqs = Vec::with_capacity(eqs.len());
    for eq in eqs {
        let mut eq = eq.clone();
        if let Some(obj) = eq.as_object_mut() {
            for side in ["from", "to"] {
                let Some(name) = obj.get(side).and_then(|v| v.as_str()) else {
                    continue;
                };
                let survivor = resolve_renamed(name, renames);
                if survivor != name {
                    let survivor = survivor.to_string();
                    obj.insert(side.to_string(), serde_json::Value::String(survivor));
                    changed = true;
                }
            }
            // The connector's own expression is carried on the ENTRY too, so
            // the equation-AST retarget never saw it either. `rename_names`
            // rather than `substitute`, so a `join` inside it gets the same
            // plain-string coverage every other retarget site does.
            if let Some(raw) = obj.get("expression")
                && let Ok(expr) = serde_json::from_value::<Expr>(raw.clone())
            {
                let rewritten = rename_names(&expr, &subs, renames);
                if rewritten != expr
                    && let Ok(v) = serde_json::to_value(&rewritten)
                {
                    obj.insert("expression".to_string(), v);
                    changed = true;
                }
            }
        }
        out_eqs.push(eq);
    }
    if !changed {
        return Cow::Borrowed(connector);
    }
    let mut out = connector.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("equations".to_string(), serde_json::Value::Array(out_eqs));
    }
    Cow::Owned(out)
}

/// Phase 4 of [`flatten`]: conflict detection after coupling — every pair of
/// equations with the same D(X, t) LHS across systems that were NOT jointly
/// named in an `operator_compose` entry is a
/// [`FlattenError::ConflictingDerivative`].
fn detect_conflicts(file: &EsmFile, per_system: &[SystemBlock]) -> Result<(), FlattenError> {
    let operator_compose_systems: Vec<Vec<String>> = file
        .coupling
        .as_ref()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|e| match e {
                    CouplingEntry::OperatorCompose { systems, .. } => Some(systems.clone()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    let mut lhs_targets: IndexMap<String, Vec<String>> = IndexMap::new();
    for block in per_system {
        for FlatEq { eq, .. } in &block.equations {
            if let Some(dep) = extract_ddt_dependent(&eq.lhs) {
                lhs_targets.entry(dep).or_default().push(block.name.clone());
            }
        }
    }

    let mut conflicting_species: Vec<String> = Vec::new();
    for (species, owning_systems) in &lhs_targets {
        if owning_systems.len() < 2 {
            continue;
        }
        let was_composed = operator_compose_systems
            .iter()
            .any(|compose_systems| owning_systems.iter().all(|s| compose_systems.contains(s)));
        if !was_composed {
            conflicting_species.push(species.clone());
        }
    }
    if !conflicting_species.is_empty() {
        conflicting_species.sort();
        conflicting_species.dedup();
        return Err(FlattenError::ConflictingDerivative {
            message: format!(
                "Conflicting derivative for species {conflicting_species:?}: explicit \
                 D(X, t) equation and reaction participation both present without an \
                 operator_compose rule to merge them"
            ),
            species: conflicting_species,
        });
    }
    Ok(())
}

/// The [`FlattenedSystem`]-shaped accumulation produced by phase 5
/// ([`assemble_output`]) and refined by the post-collection passes
/// ([`apply_variable_map_removals`], [`maybe_apply_pointwise_lift`],
/// [`resolve_rhs_time_derivatives_per_contribution`], [`extract_field_ics`]).
struct AssembledParts {
    state_variables: IndexMap<String, ModelVariable>,
    parameters: IndexMap<String, ModelVariable>,
    observed_variables: IndexMap<String, ModelVariable>,
    field_ics: Vec<(String, Expr)>,
    initialization_equations: Vec<Equation>,
    initialization_origins: Vec<TermOrigin>,
    guesses: IndexMap<String, Expr>,
    equations: Vec<FlatEq>,
    /// Each block's name and the end of its equations in `equations`, as
    /// assembled.
    block_ends: Vec<(String, usize)>,
    continuous_events: Vec<ContinuousEvent>,
    discrete_events: Vec<DiscreteEvent>,
    lifted_shapes: IndexMap<String, Vec<i64>>,
}

impl AssembledParts {
    /// Order the observed variables by component, keeping each component's order.
    fn sort_observed_by_component(&mut self) {
        let blocks = &self.block_ends;
        let rank = |name: &str| {
            let root = name.split('.').next().unwrap_or(name);
            blocks.iter().position(|(block, _)| block == root)
        };
        self.observed_variables
            .sort_by_cached_key(|name, _| rank(name));
    }

    /// Insert `equation` after the last equation of the component that
    /// declares `variable`.
    fn push_to_component(&mut self, variable: &str, equation: FlatEq) {
        let root = variable.split('.').next().unwrap_or(variable);
        let Some(k) = self.block_ends.iter().position(|(name, _)| name == root) else {
            self.equations.push(equation);
            return;
        };
        self.equations.insert(self.block_ends[k].1, equation);
        for (_, end) in &mut self.block_ends[k..] {
            *end += 1;
        }
    }

    /// Rewrite every expression site of the system under construction through
    /// `f`: the initialization equations, the field initial conditions, every
    /// event's conditions, trigger and affect right-hand sides, and every
    /// variable's update rules and bounds. With `equations`, the equation
    /// pool too, inside each contribution. Mirrors the Julia reference
    /// `_map_flat_sites!`.
    fn map_sites(&mut self, equations: bool, f: &mut dyn FnMut(&Expr) -> Expr) {
        if equations {
            for fe in &mut self.equations {
                fe.map_contributions(&mut *f);
            }
        }
        for (_, e) in self.field_ics.iter_mut() {
            *e = f(e);
        }
        for (_, e) in self.guesses.iter_mut() {
            *e = f(e);
        }
        for eq in &mut self.initialization_equations {
            eq.lhs = f(&eq.lhs);
            eq.rhs = f(&eq.rhs);
        }
        fn affects(a: &mut [AffectEquation], f: &mut dyn FnMut(&Expr) -> Expr) {
            for x in a {
                x.rhs = f(&x.rhs);
            }
        }
        for ev in &mut self.continuous_events {
            for c in ev.conditions.iter_mut() {
                *c = f(c);
            }
            affects(&mut ev.affects, f);
            if let Some(neg) = ev.affect_neg.as_mut() {
                affects(neg, f);
            }
        }
        for ev in &mut self.discrete_events {
            if let DiscreteEventTrigger::Condition { expression } = &mut ev.trigger {
                *expression = f(expression);
            }
            if let Some(a) = ev.affects.as_mut() {
                affects(a, f);
            }
        }
        for var in self
            .state_variables
            .values_mut()
            .chain(self.parameters.values_mut())
            .chain(self.observed_variables.values_mut())
        {
            var.for_each_expression_mut(&mut |e| *e = f(e));
            var.map_bound_references(&mut |e| f(e));
        }
    }
}

/// Phase 5 of [`flatten`]: merge the per-system blocks (in block order) into
/// the final variable maps, equation list, and event lists.
///
/// `ic` equations stay in `equations` here; [`extract_field_ics`] classifies
/// them out after the right-hand-side `D` resolution has run over them.
fn assemble_output(per_system: Vec<SystemBlock>) -> AssembledParts {
    let mut parts = AssembledParts {
        state_variables: IndexMap::new(),
        parameters: IndexMap::new(),
        observed_variables: IndexMap::new(),
        field_ics: Vec::new(),
        initialization_equations: Vec::new(),
        initialization_origins: Vec::new(),
        guesses: IndexMap::new(),
        equations: Vec::new(),
        block_ends: Vec::new(),
        continuous_events: Vec::new(),
        discrete_events: Vec::new(),
        lifted_shapes: IndexMap::new(),
    };

    for block in per_system {
        for (name, var) in block.state_vars {
            parts.state_variables.insert(name, var);
        }
        for (name, var) in block.parameters {
            parts.parameters.insert(name, var);
        }
        for (name, var) in block.observed_vars {
            parts.observed_variables.insert(name, var);
        }
        parts.equations.extend(block.equations);
        parts.block_ends.push((block.name, parts.equations.len()));
        parts.guesses.extend(block.guesses);
        parts.continuous_events.extend(block.continuous_events);
        parts.discrete_events.extend(block.discrete_events);
    }
    parts
}

/// The number of elements of the index set `name`, where it has one.
fn index_set_extent(index_sets: &IndexMap<String, IndexSet>, name: &str) -> Option<i64> {
    let size = crate::initialization::index_set_size(index_sets.get(name)?)?;
    i64::try_from(size).ok()
}

/// The value `value` of an initial condition of `name` with its aggregations in
/// `name`'s frame (esm-spec §11.4.3, §4.3.4 rule 1): on the axes their index
/// sets name, and repeated along the others and along singletons, as in an
/// equation's right-hand side. An array written out in place that is shorter
/// than `name` becomes an aggregation over the cells it sets. Done here, so
/// that every reader of the flattened system sees one box per axis.
fn place_initial_value(
    variables: &IndexMap<String, ModelVariable>,
    index_sets: &IndexMap<String, IndexSet>,
    name: &str,
    value: &Expr,
    literals: crate::shape_cover::Literals,
) -> Result<Expr, FlattenError> {
    let shape = variables.get(name).and_then(|v| v.shape.as_deref());
    let Some(shape) = shape.filter(|s| !s.is_empty()) else {
        return Ok(value.clone());
    };
    let size = |set: &str| index_set_extent(index_sets, set);
    if let Some(cells) = crate::shape_cover::cells_set(value, shape, &size) {
        return Ok(cells);
    }
    // An initial condition is evaluated whole, as a definition's body is.
    let even =
        crate::shape_cover::arms_of_one_shape(value, crate::operator_refs::Instances::empty());
    let value = even.as_ref().unwrap_or(value);
    match crate::shape_cover::place_in_frame(value, shape, &size, &HashMap::new(), literals) {
        Ok(placed) => Ok(placed.unwrap_or_else(|| value.clone())),
        Err(foreign) => Err(FlattenError::Structural(Box::new(
            crate::validate::StructuralError {
                path: String::new(),
                code: crate::validate::StructuralErrorCode::ArrayShapeMismatch,
                message: format!(
                    "the initial condition of '{name}' holds an aggregation over [{}], and \
                     '{name}', declared over [{}], has no index set '{}' (esm-spec §4.3.4)",
                    foreign.sets.join(", "),
                    shape.join(", "),
                    foreign.set
                ),
                details: serde_json::json!({
                    "variable": name,
                    "result_shape": shape,
                    "missing_index_set": foreign.set,
                }),
            },
        ))),
    }
}

/// Read every array that the body of a `faq` in an initialization equation combines at
/// the cell of that `faq`, as the build does for the other equations
/// ([`crate::piecewise_definitions::read_nested_arrays`]).
fn read_initial_nested_arrays(
    parts: &mut AssembledParts,
    index_sets: &IndexMap<String, IndexSet>,
    registry: &mut IndexMap<String, serde_json::Value>,
) -> Result<(), FlattenError> {
    let initial: Vec<usize> = (parts.equations.iter().enumerate())
        .filter(|(_, fe)| crate::initialization::is_initialization_equation(&fe.eq))
        .map(|(k, _)| k)
        .collect();
    if initial.is_empty() {
        return Ok(());
    }
    let mut model = shapes_model(parts);
    let first = model.equations.len();
    for &k in &initial {
        let eq = &parts.equations[k].eq;
        for (side, other) in [(&eq.lhs, &eq.rhs), (&eq.rhs, &eq.lhs)] {
            model.equations.push(Equation {
                lhs: other.clone(),
                rhs: side.clone(),
                ..Default::default()
            });
        }
    }
    let size = |set: &str| index_set_extent(index_sets, set);
    let sets = index_sets.clone().into_iter().collect();
    crate::piecewise_definitions::read_nested_arrays(first, &mut model, &sets, &size, registry)
        .map_err(|e| {
            let code = e
                .code()
                .unwrap_or(crate::diagnostic::codes::UNSUPPORTED_CONSTRUCT);
            FlattenError::InitialArray(crate::diagnostic::err(code, e.to_string()))
        })?;
    let mut sides = model.equations.drain(first..).map(|eq| eq.rhs);
    for k in initial {
        let eq = &mut parts.equations[k].eq;
        if let (Some(lhs), Some(rhs)) = (sides.next(), sides.next()) {
            (eq.lhs, eq.rhs) = (lhs, rhs);
        }
    }
    Ok(())
}

/// Put each operator reference in the value of an initial condition in the
/// frame of its unknown, as the build does for an equation's right-hand side
/// ([`crate::elementwise_lift::place_misaligned_references`]): the arrays it
/// computes are read by their index sets' names, and one that covers some of
/// the unknown's cells by position sets those.
fn place_initial_references(
    parts: &mut AssembledParts,
    index_sets: &IndexMap<String, IndexSet>,
    registry: &mut IndexMap<String, serde_json::Value>,
) -> Result<(), FlattenError> {
    // Each such equation, its unknown, and whether its value is on the left.
    let mut found: Vec<(usize, String, bool)> = Vec::new();
    for (k, fe) in parts.equations.iter().enumerate() {
        for (target, value, on_left) in [
            (&fe.eq.lhs, &fe.eq.rhs, false),
            (&fe.eq.rhs, &fe.eq.lhs, true),
        ] {
            if let Some(u) = crate::initialization::ic_name(target)
                && crate::operator_refs::has_reference(value)
            {
                found.push((k, u.to_string(), on_left));
                break;
            }
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    let refused = |message: String| {
        FlattenError::Structural(Box::new(crate::validate::StructuralError {
            path: String::new(),
            code: crate::validate::StructuralErrorCode::ArrayShapeMismatch,
            message,
            details: serde_json::Value::Null,
        }))
    };
    for (k, u, on_left) in &found {
        let eq = &parts.equations[*k].eq;
        let value = if *on_left { &eq.lhs } else { &eq.rhs };
        crate::elementwise_lift::refuse_anonymous_arrays_in_initial(u, value, registry)
            .map_err(refused)?;
    }
    let instances = crate::operator_refs::Instances::new(
        crate::operator_refs::OperatorRegistry::from_json(registry.iter()),
    );
    // One over a stepped range stays as written: the build refuses it.
    found.retain(|(k, _, on_left)| {
        let eq = &parts.equations[*k].eq;
        let value = if *on_left { &eq.lhs } else { &eq.rhs };
        crate::shape_cover::stepped_output(value, &instances).is_none()
    });
    let mut model = shapes_model(parts);
    model
        .equations
        .retain(|eq| !crate::initialization::is_initialization_equation(eq));
    let first = model.equations.len();
    let size = |set: &str| index_set_extent(index_sets, set);
    let arrays = crate::structural::promoted_var_shapes(&model);
    let scalar = |name: &str| arrays.get(name).is_none_or(|axes| axes.is_empty());
    for (k, u, on_left) in &found {
        let eq = &parts.equations[*k].eq;
        let value = if *on_left { &eq.lhs } else { &eq.rhs };
        // An initial condition is evaluated whole, as a definition's body is.
        let even = crate::shape_cover::arms_of_one_shape(value, &instances);
        let value = even.as_ref().unwrap_or(value);
        let shape = model.variables.get(u).and_then(|v| v.shape.as_deref());
        let cells = shape.filter(|shape| !shape.is_empty()).and_then(|shape| {
            crate::shape_cover::cells_set_by_reference(value, shape, &size, &instances).or_else(
                || {
                    crate::shape_cover::place_unnamed_references(
                        value,
                        shape,
                        &size,
                        &scalar,
                        crate::shape_cover::Literals::ThroughIndex,
                        &instances,
                    )
                },
            )
        });
        model.equations.push(Equation {
            lhs: Expr::operator(ExpressionNode {
                op: "ic".to_string(),
                args: vec![Expr::Variable(u.clone())],
                ..Default::default()
            }),
            rhs: cells.unwrap_or_else(|| value.clone()),
            ..Default::default()
        });
    }
    let sets = index_sets.clone().into_iter().collect();
    crate::elementwise_lift::place_references_from(first, &mut model, &sets, registry)
        .map_err(refused)?;
    for ((k, _, on_left), placed) in found.into_iter().zip(model.equations.drain(first..)) {
        let eq = &mut parts.equations[k].eq;
        *(if on_left { &mut eq.lhs } else { &mut eq.rhs }) = placed.rhs;
    }
    Ok(())
}

/// Phase 5b″ of [`flatten`]: classify scoped-reference / array `ic` equations
/// (esm-spec §11.4.1) out of the ordinary equation list into `field_ics`, as
/// `(target_state, rhs)` — the downstream simulator folds them into `u0` from
/// the data-Provider seam rather than treating them as state ODEs.
fn extract_field_ics(
    parts: &mut AssembledParts,
    index_sets: &IndexMap<String, IndexSet>,
) -> Result<(), FlattenError> {
    // An `ic` equation's contribution list leaves with it: `field_ics` carries
    // none (esm-libraries-spec §4.7.5). An explicit initial condition
    // (`ic(u) ~ e` or `e ~ ic(u)`, `e` mentioning no `ic`, `u` not an
    // observed) goes to `field_ics`; every other initialization equation —
    // `ic(y) ~ e` of an observed `y` included — to `initialization_equations`
    // (esm 2.5.0, esm-spec §11.4.3).
    let mut kept = Vec::with_capacity(parts.equations.len());
    for fe in std::mem::take(&mut parts.equations) {
        if !crate::initialization::is_initialization_equation(&fe.eq) {
            kept.push(fe);
            continue;
        }
        if let Some((u, e)) = crate::initialization::explicit_form(&fe.eq)
            && !parts.observed_variables.contains_key(u)
        {
            let literals = crate::shape_cover::Literals::AsWritten;
            let placed = place_initial_value(&parts.state_variables, index_sets, u, e, literals)?;
            parts.field_ics.push((u.to_string(), placed));
            continue;
        }
        let origin = fe
            .contributions
            .first()
            .and_then(|c| c.origins.first())
            .cloned()
            .unwrap_or(TermOrigin::Component {
                component: String::new(),
            });
        let mut eq = fe.eq;
        // The other side of a solved form (`ic(u) ~ e`, `e` reading starting
        // values) gives `u`'s starting value too.
        let sides = [(&eq.lhs, &eq.rhs), (&eq.rhs, &eq.lhs)];
        let solved = sides
            .into_iter()
            .position(|(side, _)| crate::initialization::ic_name(side).is_some());
        if let Some(k) = solved
            && let (side, value) = sides[k]
            && let Some(u) = crate::initialization::ic_name(side)
        {
            let variables = if parts.observed_variables.contains_key(u) {
                &parts.observed_variables
            } else {
                &parts.state_variables
            };
            let literals = crate::shape_cover::Literals::ThroughIndex;
            let placed = place_initial_value(variables, index_sets, u, value, literals)?;
            *(if k == 0 { &mut eq.rhs } else { &mut eq.lhs }) = placed;
        }
        parts.initialization_equations.push(eq);
        parts.initialization_origins.push(origin);
    }
    parts.equations = kept;
    // Two explicit initial conditions that set the same cell of one state
    // (esm-spec §11.4.3) — two authored ones, either spelling, or an authored
    // one and an operator's `ic(_var)` expanded onto it — leave nothing to say
    // which one holds, so the document is refused rather than one silently
    // winning. Two that set disjoint cells (`faq`s over `[1, 1]` and
    // `[2, 3]`) are not a conflict.
    let size = |s: &str| {
        index_sets
            .get(s)
            .and_then(crate::initialization::index_set_size)
    };
    let mut covered: IndexMap<&str, Vec<bool>> = IndexMap::new();
    let mut duplicated: Vec<String> = Vec::new();
    for (target, rhs) in &parts.field_ics {
        let ext: Vec<usize> = parts
            .state_variables
            .get(target)
            .and_then(|v| v.shape.as_ref())
            .and_then(|sets| sets.iter().map(|s| size(s)).collect::<Option<Vec<_>>>())
            .unwrap_or_default();
        let n = ext.iter().product::<usize>();
        let mut mine = vec![false; n];
        crate::initialization::mark_coverage(rhs, &ext, &size, &mut mine);
        let seen = covered
            .entry(target.as_str())
            .or_insert_with(|| vec![false; n]);
        let overlap = seen.iter().zip(&mine).any(|(a, b)| *a && *b);
        if overlap && !duplicated.contains(target) {
            duplicated.push(target.clone());
        }
        for (s, m) in seen.iter_mut().zip(&mine) {
            *s |= *m;
        }
    }
    if !duplicated.is_empty() {
        return Err(FlattenError::ConflictingDerivative {
            message: format!(
                "states have more than one explicit initial condition `ic(x)` setting the same \
                 cell (two authored ones, in either spelling, or an authored one and an \
                 operator's `ic(_var)` expanded onto it; esm-spec §11.4.3): {}",
                duplicated.join(", ")
            ),
            species: duplicated,
        });
    }
    Ok(())
}

/// The esm-spec §6.3.1 classification of the FLATTENED system.
///
/// Re-derived over the flattened maps and equations rather than lifted from the
/// per-component answers, because flattening moves the ground under it:
/// `operator_compose` merges two RHSs into one equation, `variable_map` deletes
/// a parameter and promotes a variable in its place, and the pointwise lift
/// rewrites a scalar state ODE into a `faq`. Every membership decision
/// is delegated to [`crate::classification`] — the binding's only sanctioned
/// answer to these questions — so no `update.kind == "wiener"` test is spelled
/// here. Mirrors Python's `_classification_view` / `_classify_flattened`.
fn flattened_classification(parts: &AssembledParts) -> crate::classification::Classification {
    let mut view: IndexMap<String, ModelVariable> = IndexMap::new();
    for (name, var) in &parts.state_variables {
        view.insert(name.clone(), var.clone());
    }
    for (name, var) in &parts.observed_variables {
        view.entry(name.clone()).or_insert_with(|| var.clone());
    }
    for (name, var) in &parts.parameters {
        view.entry(name.clone()).or_insert_with(|| var.clone());
    }
    let equations: Vec<Equation> = parts.equations.iter().map(|fe| fe.eq.clone()).collect();
    crate::classification::Classification::from_parts(&view, &equations)
}

/// Select `names` out of `maps`, keeping each map's DOCUMENT order.
///
/// The classification accessors return lexicographically sorted name lists — a
/// set-valued answer spelled as a list. esm-libraries-spec §4.7.5 step 4
/// requires document order of every map on the flattened system, so membership
/// comes from the accessor and POSITION comes from the already-document-ordered
/// map being filtered. Sorting here instead would be observable.
fn in_document_order(
    names: &[String],
    maps: &[&IndexMap<String, ModelVariable>],
) -> IndexMap<String, ModelVariable> {
    let wanted: HashSet<&str> = names.iter().map(String::as_str).collect();
    let mut out = IndexMap::new();
    for m in maps {
        for (name, var) in *m {
            if wanted.contains(name.as_str()) && !out.contains_key(name) {
                out.insert(name.clone(), var.clone());
            }
        }
    }
    out
}

/// Phase 5a of [`flatten`]: apply post-collection `variable_map` parameter
/// removals. A named transform removes a target with a different source name. For
/// `param_to_var` and `conversion_factor`, a data-fed source that declares no
/// shape takes a shaped target's, and one whose shape
/// differs from a shaped target's is refused
/// ([`FlattenError::VariableMapShapeConflict`], esm-libraries-spec §4.7.3).
/// An expression transform replaces the target with an observed.
fn apply_variable_map_removals(
    file: &EsmFile,
    parts: &mut AssembledParts,
    merged_renames: &IndexMap<String, String>,
    parameter_sources: &IndexMap<String, ParameterSource>,
    joined: &HashSet<usize>,
) -> Result<(), FlattenError> {
    // Shapeless data-fed sources that took a shape from an earlier edge.
    let mut took: HashSet<String> = HashSet::new();
    if let Some(entries) = &file.coupling {
        for (index, entry) in entries.iter().enumerate() {
            let CouplingEntry::VariableMap {
                from,
                to,
                transform,
                ..
            } = entry
            else {
                continue;
            };
            match transform {
                _ if joined.contains(&index) => {}
                VariableMapTransform::Named(_) if from == to => {}
                VariableMapTransform::Named(name)
                    if matches!(name.as_str(), "param_to_var" | "conversion_factor") =>
                {
                    // The source survives as its own declaration — units,
                    // default, `update` — taking the target's shape only when
                    // it declares none (esm-libraries-spec §4.7.3), and no
                    // parameter is ever built for a `from`: a data source is not
                    // a coupling endpoint (esm-spec §8). `source_fed_producers`
                    // reads a shaped data-fed source as a grid field for the lift.
                    if let Some(target) = parts.parameters.shift_remove(to) {
                        let from = parameter_sources
                            .get(from)
                            .map_or(from.as_str(), |source| source.name.as_str());
                        carry_data_fed_source_shape(parts, &mut took, from, to, &target)?;
                    }
                }
                // Expression transform (esm-spec §10.4): the entry binds the
                // target to a DERIVED value. Remove the `to` parameter and
                // introduce in its place an observed variable — same name,
                // units, shape, description — whose defining expression is the
                // transform VERBATIM (its references are, by contract, already
                // fully scoped, so no namespacing is applied). References to
                // `to` in the equations are left intact: they now resolve to
                // the observed, exactly as if the author had declared it.
                VariableMapTransform::Expression(node) => {
                    let removed = parts.parameters.shift_remove(to);
                    parts
                        .observed_variables
                        .insert(to.clone(), transform_target(removed));
                    // The DEFINITION is an equation with a bare-variable LHS —
                    // esm 1.0.0 has no `expression` field on a variable, and it
                    // is that equation form that makes `to` an observed unknown
                    // (esm-spec §6.3.1).
                    // …off the names a merge deleted. This install happens in
                    // ASSEMBLY, after `retarget_merged_names` has run over the
                    // equation pool, so the document-wide retarget never sees
                    // this node and the authored spelling would survive here
                    // alone (CONFORMANCE_SPEC §5.35). Renaming at the INSTALL
                    // rather than on the entry keeps the §10.4 `contains` check
                    // above comparing the authored `from` against the authored
                    // node, which is what it is for.
                    let subs: HashMap<String, Expr> = merged_renames
                        .iter()
                        .map(|(gone, survivor)| (gone.clone(), Expr::Variable(survivor.clone())))
                        .collect();
                    let rhs = rename_names(&Expr::operator(node.clone()), &subs, merged_renames);
                    // The coupling entry wrote this definition itself.
                    let definition = FlatEq::authored(
                        Equation {
                            comment: None,
                            lhs: Expr::Variable(to.clone()),
                            rhs,
                        },
                        TermOrigin::Coupling { coupling: index },
                    );
                    parts.push_to_component(to, definition);
                }
                VariableMapTransform::Named(_) => {
                    parts.parameters.shift_remove(to);
                }
            }
        }
    }
    Ok(())
}

/// The observed that replaces the parameter an expression transform defines. It
/// stays in the flattened system under its own name, so its bounds stay with it
/// (esm-spec §6.3.2).
fn transform_target(removed: Option<ModelVariable>) -> ModelVariable {
    let (units, shape, description, lb, ub) = removed
        .map(|p| (p.units, p.shape, p.description, p.lb, p.ub))
        .unwrap_or_default();
    ModelVariable {
        var_type: VariableType::Unknown,
        units,
        description,
        shape,
        lb,
        ub,
        ..Default::default()
    }
}

/// Give a shapeless data-fed `variable_map` source the shape of the shaped
/// `target` it replaces, or refuse a source whose shape is not the target's
/// ([`FlattenError::VariableMapShapeConflict`], esm-libraries-spec §4.7.3).
///
/// The source survives the edge as its own declaration — units, default,
/// `update`. When `target` is shaped and the source is data-fed
/// ([`crate::simulate_array::data_feed_source`], the rule the loader-field lowering
/// uses), the rewritten equations index the source with the target's indices:
///
/// * a source that DECLARES NO `shape` (`None` in the flattened table, which
///   keeps absent apart from `[]`) takes the target's, and is recorded in
///   `took` so every further edge from it must name a target of that same
///   shape — one shapeless source feeding two targets of different shapes is
///   refused whichever entry comes first;
/// * a source that declares a `shape` — `[]`, a scalar buffer, included —
///   keeps it, and it must equal the target's.
fn carry_data_fed_source_shape(
    parts: &mut AssembledParts,
    took: &mut HashSet<String>,
    from: &str,
    to: &str,
    target: &ModelVariable,
) -> Result<(), FlattenError> {
    let Some(target_shape) = target.shape.as_ref().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let Some(source) = parts.parameters.get_mut(from) else {
        return Ok(());
    };
    if source
        .update
        .as_ref()
        .is_none_or(|s| crate::simulate_array::data_feed_source(s).is_none())
    {
        return Ok(());
    }
    let Some(source_shape) = source.shape.as_ref() else {
        source.shape = Some(target_shape.clone());
        took.insert(from.to_string());
        return Ok(());
    };
    if source_shape == target_shape {
        return Ok(());
    }
    Err(FlattenError::VariableMapShapeConflict {
        from: from.to_string(),
        to: to.to_string(),
        source_shape: source_shape.clone(),
        target_shape: target_shape.clone(),
        took_shape: took.contains(from),
    })
}

/// The message of [`FlattenError::VariableMapShapeConflict`].
fn shape_conflict_message(
    from: &str,
    to: &str,
    source_shape: &[String],
    target_shape: &[String],
    took_shape: bool,
) -> String {
    let why = if took_shape {
        format!(
            "declares no shape and took {source_shape:?} from an earlier param_to_var target, \
             but this target declares {target_shape:?}. A shapeless data-fed source takes its \
             shape from the targets it replaces, so they must all declare the same one"
        )
    } else {
        format!(
            "declares shape {source_shape:?}, but the target it replaces declares \
             {target_shape:?}. The source survives with its own declaration and the rewritten \
             equations index it the way the target was declared, so the two must be equal; \
             declare '{from}' with shape {target_shape:?}, or with no shape to take the target's"
        )
    };
    format!(
        "variable_map({from} -> {to}): the data-fed source '{from}' {why} \
         (esm-libraries-spec §4.7.3)."
    )
}

/// Phase 5b of [`flatten`]: the pointwise spatial lift (esm-spec §10.5;
/// esm-libraries-spec §4.7.5, "Pointwise lift: which states are lifted").
///
/// A scalar state is a lift candidate when its merged equation carries an
/// operator `makearray` (the operator route) or its right-hand side is an
/// array under the lift's shape inference ([`LiftShapes`]). A candidate lifts
/// its whole top-level component, and the search repeats until no new
/// component is lifted. Coupling entries whose `lifting` is present and not
/// `"pointwise"` trigger nothing: a `variable_map`'s source reads as a scalar
/// when deciding its target's component, and an `operator_compose`'s
/// components leave the operator route.
fn maybe_apply_pointwise_lift(
    file: &EsmFile,
    parts: &mut AssembledParts,
    index_sets: &mut IndexMap<String, IndexSet>,
    registry: &mut IndexMap<String, serde_json::Value>,
) -> Result<(), FlattenError> {
    // The references the lift meets are read through the flattened registry
    // (an operator written as a reference keeps its `makearray` in the
    // definition's body), never expanded.
    let refs = crate::operator_refs::OperatorRegistry::from_json(registry.iter());
    let mut no_operator_route: HashSet<String> = HashSet::new();
    let mut masks: HashMap<String, HashSet<String>> = HashMap::new();
    let non_pointwise = |l: &Option<String>| l.as_deref().is_some_and(|l| l != "pointwise");
    for entry in file.coupling.iter().flatten() {
        match entry {
            CouplingEntry::OperatorCompose {
                systems, lifting, ..
            } if non_pointwise(lifting) => {
                no_operator_route.extend(systems.iter().map(|s| top_component(s).to_string()));
            }
            CouplingEntry::VariableMap {
                from, to, lifting, ..
            } if non_pointwise(lifting) => {
                masks
                    .entry(top_component(to).to_string())
                    .or_default()
                    .insert(from.clone());
            }
            _ => {}
        }
    }
    // Every declared shape. It does two jobs in the lift: it names the
    // operator route's index sets ([`lift_index_sets`]), and it decides which
    // operands are read per cell and at which loop each of their axes is
    // gathered ([`lift_rhs_to_cell`]). A loaded field is a discrete
    // parameter with a shape (esm-spec §8.5), so it is in here too.
    let mut var_shapes: HashMap<String, Vec<String>> = HashMap::new();
    for map in [
        &parts.parameters,
        &parts.observed_variables,
        &parts.state_variables,
    ] {
        for (name, var) in map {
            if let Some(shape) = var.shape.as_ref().filter(|s| !s.is_empty()) {
                var_shapes
                    .entry(name.clone())
                    .or_insert_with(|| shape.clone());
            }
        }
    }
    let lift = PointwiseLift {
        lifted_shapes: &mut parts.lifted_shapes,
        state_variables: &mut parts.state_variables,
        parameters: &parts.parameters,
        observed_variables: &parts.observed_variables,
        var_shapes: &var_shapes,
        index_sets,
        no_operator_route: &no_operator_route,
        masks: &masks,
        refs: &refs,
    };
    let Some(lifted) = plan_pointwise_lift(&parts.equations, lift)? else {
        return Ok(());
    };
    // The operands read per cell are every ARRAY on the lifted system, not
    // only those that declare a shape: the lifted states, and a variable
    // declared without a shape whose definition is elementwise over arrays
    // (esm-spec §4.3.4), as the build sees it
    // ([`crate::structural::promoted_var_shapes`]) and as the lift's own
    // inference does. A 0-D component's coefficient `k = v * rho / dp`, fed
    // grid fields by `variable_map`, is one. Left bare inside the lifted
    // `faq`, the read says nothing about which loop each of its axes is, and
    // the build refuses it (`faq_bare_array_operand`, esm-spec §4.3.1): the
    // lift, not the author, put it there. Such a variable names no index set
    // for the operator route (rule 1 reads declared shapes only).
    let mut read_shapes = crate::structural::promoted_var_shapes(&shapes_model(parts));
    read_shapes.retain(|_, s| !s.is_empty());
    {
        let defs = bare_definitions(parts.equations.iter().map(|fe| &fe.eq));
        let mut inference = LiftShapes::new(
            &parts.parameters,
            &parts.observed_variables,
            &parts.state_variables,
            &defs,
            &lifted.axes,
            None,
            &refs,
        );
        for name in defs.keys() {
            if read_shapes.contains_key(*name) {
                continue;
            }
            if let Some(axes) = inference.name_axes(name).filter(|a| !a.is_empty()) {
                read_shapes.insert((*name).to_string(), axes);
            }
        }
    }
    for (name, axes) in &lifted.axes {
        read_shapes.insert(name.clone(), axes.clone());
    }
    rewrite_lifted_equations(
        &mut parts.equations,
        &lifted,
        &read_shapes,
        &refs,
        registry,
        index_sets,
    )
}

/// Is `node` the STRUCTURAL time derivative — `D` with `wrt: "t"` or no `wrt`
/// at all (esm-spec §4.2: an absent `wrt` MEANS `t`), applied to a single
/// operand?
///
/// The complement of [`crate::op_registry::is_rewrite_target_derivative`],
/// which is the SPATIAL tier: a `D` whose `wrt` names an axis, lowered to a
/// stencil by a discretization rule and never evaluated.
pub(crate) fn is_structural_time_derivative(node: &ExpressionNode) -> bool {
    node.op == "D"
        && node.args.len() == 1
        && !crate::op_registry::is_rewrite_target_derivative(node)
}

/// Step 3a of [`flatten`]: rewrite every right-hand-side STRUCTURAL time
/// derivative into what this system defines for it (esm-spec §4.2;
/// esm-libraries-spec §4.7.5 step 3a), including those in the bodies of the
/// definitions references name, without expanding anything (esm-spec §9.6.4
/// rule 3, "Time derivatives"; see [`crate::flatten_template_dt`]). The
/// resolved expression replaces the `D` node INSIDE the referencing
/// contribution, which keeps its origins (esm-libraries-spec §4.7.5); the
/// resolved quantity's own contributions are not spliced in. With a registry,
/// every other expression site (events, initialization equations, variable
/// fields), which step 3a does not resolve, keeps pointing at the unresolved
/// bodies, and `registry` is rewritten with the entries the step places.
/// Mirrors the Julia reference `_resolve_rhs_time_derivatives!`.
fn resolve_rhs_time_derivatives(
    parts: &mut AssembledParts,
    registry: &mut IndexMap<String, serde_json::Value>,
    time_invariant: &HashSet<String>,
) {
    use crate::flatten_template_dt::DtState;
    let with_registry = !registry.is_empty();
    let placed = {
        let Some(mut st) = DtState::build(
            parts.equations.iter().map(|fe| {
                (
                    &fe.eq.lhs,
                    &fe.eq.rhs,
                    lifted_lhs_target(&fe.eq.lhs, fe.lifted),
                )
            }),
            time_invariant,
            registry,
        ) else {
            return;
        };
        let mut roots: Vec<String> = Vec::new();
        for fe in &mut parts.equations {
            let carries = if with_registry {
                st.touches(&fe.eq.rhs)
            } else {
                contains_time_derivative(&fe.eq.rhs)
            };
            if !carries {
                continue;
            }
            let mut active = self_defined(&fe.eq.lhs, fe.lifted);
            fe.map_contributions(|e| st.resolve_site(e, &mut active));
            DtState::marks_in(&fe.eq.rhs, &mut roots);
        }
        if with_registry {
            parts.map_sites(false, &mut |e| {
                if !st.touches(e) {
                    return e.clone();
                }
                let r = st.unresolve(e);
                DtState::marks_in(&r, &mut roots);
                r
            });
        }
        let mut seen = HashSet::new();
        roots.retain(|m| seen.insert(m.clone()));
        if roots.is_empty() {
            return;
        }
        st.place(roots)
    };
    let Some((names, new_registry)) = placed else {
        return;
    };
    *registry = new_registry;
    parts.map_sites(true, &mut |e| {
        crate::flatten_refs::rename_refs(e, &names).unwrap_or_else(|| e.clone())
    });
}

/// The quantity an equation DEFINES, which is not available to substitute into
/// its own right-hand side; seeding `active` with it is what makes
/// `D(x)/dt ~ k·D(x, t)` and `y ~ D(y, t)` terminate as unresolved rather than
/// expand forever.
fn self_defined(lhs: &Expr, lifted: bool) -> Vec<String> {
    match lhs {
        Expr::Operator(node) if is_structural_time_derivative(node) => match node.args.first() {
            Some(Expr::Variable(name)) => vec![name.clone()],
            _ => Vec::new(),
        },
        Expr::Variable(name) => vec![name.clone()],
        _ => lifted_lhs_target(lhs, lifted)
            .map(|name| vec![name.to_string()])
            .unwrap_or_default(),
    }
}

/// The state a pointwise-lifted equation defines: `x` of its left-hand side
/// `faq(D(index(x, ℓ…)))`. `lifted` is whether the lift wrote the equation: an
/// author's per-cell equation of the same shape defines no lifted state.
fn lifted_lhs_target(lhs: &Expr, lifted: bool) -> Option<&str> {
    if !lifted {
        return None;
    }
    let Expr::Operator(node) = lhs else {
        return None;
    };
    if node.op != "faq" {
        return None;
    }
    let Some(Expr::Operator(d)) = node.expr.as_deref() else {
        return None;
    };
    if !is_structural_time_derivative(d) {
        return None;
    }
    let Some(Expr::Operator(index)) = d.args.first() else {
        return None;
    };
    match index.args.first() {
        Some(Expr::Variable(name)) if index.op == "index" => Some(name.as_str()),
        _ => None,
    }
}

/// Does `expr` carry a structural `D` anywhere?
fn contains_time_derivative(expr: &Expr) -> bool {
    let Expr::Operator(node) = expr else {
        return false;
    };
    is_structural_time_derivative(node) || node.any_child(&mut contains_time_derivative)
}

// ---------------------------------------------------------------------------
// Small folding constructors for the derivative expressions.
//
// Folding is not cosmetic here. A parameter and a literal both differentiate
// to `0`, so an unfolded product rule would emit `0*x + 2*0` shapes throughout
// and `D(k, t)` would be a sum of zeros rather than the literal `0` that a
// downstream classifier can recognise as constant.
// ---------------------------------------------------------------------------

pub(crate) fn zero() -> Expr {
    Expr::Number(0.0)
}

pub(crate) fn is_zero(e: &Expr) -> bool {
    matches!(e, Expr::Number(v) if *v == 0.0) || matches!(e, Expr::Integer(0))
}

fn is_one(e: &Expr) -> bool {
    matches!(e, Expr::Number(v) if *v == 1.0) || matches!(e, Expr::Integer(1))
}

fn node(op: &str, args: Vec<Expr>) -> Expr {
    Expr::operator(ExpressionNode {
        op: op.to_string(),
        args,
        ..Default::default()
    })
}

pub(crate) fn sum(terms: Vec<Expr>) -> Expr {
    let mut kept: Vec<Expr> = terms.into_iter().filter(|t| !is_zero(t)).collect();
    match kept.len() {
        0 => zero(),
        1 => kept.pop().expect("len 1"),
        _ => node("+", kept),
    }
}

pub(crate) fn difference(a: Expr, b: Expr) -> Expr {
    if is_zero(&b) {
        return a;
    }
    if is_zero(&a) {
        return negate(b);
    }
    node("-", vec![a, b])
}

pub(crate) fn negate(a: Expr) -> Expr {
    match &a {
        _ if is_zero(&a) => zero(),
        Expr::Number(v) => Expr::Number(-v),
        Expr::Integer(v) => Expr::Integer(-v),
        // Unary `-`, not `neg`: both spell negation, but the scalar
        // interpreter has an arm for the first and (until #220) none for the
        // second, so emitting `neg` here would be a NaN on one backend.
        _ => node("-", vec![a]),
    }
}

pub(crate) fn product(factors: Vec<Expr>) -> Expr {
    if factors.iter().any(is_zero) {
        return zero();
    }
    let mut kept: Vec<Expr> = factors.into_iter().filter(|f| !is_one(f)).collect();
    match kept.len() {
        0 => Expr::Number(1.0),
        1 => kept.pop().expect("len 1"),
        _ => node("*", kept),
    }
}

pub(crate) fn quotient(a: Expr, b: Expr) -> Expr {
    if is_zero(&a) {
        return zero();
    }
    node("/", vec![a, b])
}

/// Flatten a single [`Model`] as a convenience wrapper around [`flatten`].
///
/// The model is wrapped in a synthetic single-component [`EsmFile`] under the
/// name `"model"` (or its declared `name` field if present) and run through
/// the full pipeline — so the result is still dot-namespaced and has real
/// [`FlattenMetadata`]. Use this when you want the spec-compliant output for
/// a standalone component without hand-building an [`EsmFile`].
pub fn flatten_model(model: &Model) -> Result<FlattenedSystem, FlattenError> {
    let system_name = model.name.clone().unwrap_or_else(|| "model".to_string());

    let mut models = IndexMap::new();
    models.insert(system_name, model.clone());

    // A synthesized single-system view: it declares no templates and no
    // metaparameters of its own (the source document's survive on IT).
    let file = EsmFile {
        models: Some(models),
        ..Default::default()
    };

    flatten(&file)
}

// ============================================================================
// Internal plumbing
// ============================================================================

/// Per-system intermediate representation built during phase 1. Carries the
/// namespaced variables, parameters, events, and equations for a single
/// component so that coupling can operate on structured data rather than
/// strings.
#[derive(Clone)]
struct SystemBlock {
    name: String,
    state_vars: IndexMap<String, ModelVariable>,
    /// EVERY parameter of the component, in declaration order and of every
    /// cadence. The wiener / discrete subsets are re-derived over the FLATTENED
    /// system in [`flattened_classification`]; they are not carved out here, because
    /// esm-spec §6.3.1's four sets partition `parameters` rather than sitting
    /// beside it.
    parameters: IndexMap<String, ModelVariable>,
    observed_vars: IndexMap<String, ModelVariable>,
    /// Every unknown, whichever map holds it, in declaration order.
    declared_unknowns: indexmap::IndexSet<String>,
    /// The equations this block holds, each with its contribution list. Which
    /// block an equation sits in is its slot owner (§4.7.1 step 4), not its
    /// provenance: a reattributed equation moves here with its list.
    equations: Vec<FlatEq>,
    /// The component's `guesses`, namespaced.
    guesses: IndexMap<String, Expr>,
    continuous_events: Vec<ContinuousEvent>,
    discrete_events: Vec<DiscreteEvent>,
    /// The keys of the component's own `subsystems` map.
    subsystem_keys: HashSet<String>,
    /// The species of a reaction system, its subsystems' too.
    species: HashSet<String>,
    /// The observeds that depend on `_var`, and their instances once an entry
    /// has made them (esm-spec §6.4): `operator_compose` never matches one.
    intermediates: HashSet<String>,
}

impl SystemBlock {
    /// File an observed as a state, at its declared place (esm-libraries-spec
    /// §4.7.5 step 4): a merge gave its definition a derivative.
    fn make_state(&mut self, name: &str) {
        let Some(var) = self.observed_vars.shift_remove(name) else {
            return;
        };
        if self.state_vars.insert(name.to_string(), var).is_none() {
            let declared = &self.declared_unknowns;
            self.state_vars
                .sort_by_cached_key(|name, _| declared.get_index_of(name));
        }
    }
}

/// The names every component reads without declaring them (esm-spec §4.9.1).
struct DocumentNames {
    /// `domain.independent_variable`, or `t`.
    independent: String,
    /// The document's coordinate names, clauses (i) and (ii).
    coordinates: HashSet<String>,
    /// The unknowns an equation targets by a dotted name.
    dotted: crate::classification::DottedTargets,
}

fn build_model_block(
    system_name: &str,
    model: &Model,
    refs: Option<&crate::flatten_refs::ComponentRefs>,
    names: &DocumentNames,
) -> Result<SystemBlock, FlattenError> {
    let independent = names.independent.as_str();
    let mut state_vars = IndexMap::new();
    let mut parameters = IndexMap::new();
    let mut observed_vars = IndexMap::new();
    let mut declared_unknowns = indexmap::IndexSet::new();

    // The component's own declared names — the gate for namespacing the
    // plain-string references a `join` clause carries (§5.5.6).
    // Mirrors Julia `_collect_model!`'s `local_names`.
    //
    // From esm 1.0.0 a data source can no longer be mounted as a SUBSYSTEM
    // (RFC unified-variable-model D2: a source is not a component), so there
    // are no loader-subsystem keys to add here and no loader observeds to
    // synthesise. A model reads external data through a PARAMETER whose
    // `update` names the source, which lands in `parameters` below like any
    // other parameter.
    //
    // A model's SUBSYSTEM keys join the gate: a reference rooted at one of
    // them (`Photochemistry.NO2_photo` written inside the parent) is
    // subsystem-LOCAL, not an already-absolute cross-component reference, and
    // must be lifted to the lowered subsystem name `<parent>.<sub>.<var>`.
    // Mirrors the Python oracle's `sub_keys` / `locals_` in `_collect_model`.
    let sub_keys: HashSet<String> = model
        .subsystems
        .as_ref()
        .map(|subs| subs.keys().cloned().collect())
        .unwrap_or_default();
    let locals: HashSet<String> = model
        .variables
        .keys()
        .cloned()
        .chain(sub_keys.iter().cloned())
        .collect();

    // Which unknowns are ODE states and which are observed is DERIVED from
    // this model's equations (esm-spec §6.3.1), once, before namespacing.
    let class = crate::classification::Classification::of(model);
    let mut ns = Namespacer::new(system_name, &sub_keys, &locals, independent).with_refs(refs);

    // DOCUMENT ORDER (esm-libraries-spec §4.7.5 step 4, "Ordering"): the
    // component's variables in the order the component declares them. A
    // parameter vector is positional, so lexicographic sorting here would be
    // observable — and non-conforming.
    for (var_name, var) in &model.variables {
        let namespaced = format!("{system_name}.{var_name}");
        let mut cloned = var.clone();
        // A parameter's `update` carries Expressions (trigger, value,
        // unit conversion) over the model's own symbols, so they namespace
        // exactly as the equations do.
        cloned.for_each_expression_mut(&mut |expr| *expr = ns.expr(expr));
        // A reference `lb` / `ub` names a variable exactly as an equation does,
        // so it is namespaced by the same map (esm-libraries-spec §4.7.5).
        cloned.map_bound_references(&mut |expr| ns.expr(expr));
        match var.var_type {
            // The two maps are NOT a partition (esm-libraries-spec §4.7.5
            // step 4). `observed_variables` is the §6.3.1 CLASSIFICATION —
            // every unknown an equation DEFINES, at either LHS spelling —
            // while `state_variables` is the SOLVED-FOR VECTOR. So:
            //
            //   * an ODE state and an algebraic unknown are solved for and
            //     nothing defines them by name, so `state_vars` only (the
            //     consumers that integrate this bucket already tolerate an
            //     unknown with no derivative equation — `dae.rs` handles it);
            //   * an INLINEABLE observed (the strict `y ~ f(…)` a bare-variable
            //     LHS defines) is eliminated by substitution and contributes no
            //     buffer, so `observed_vars` only;
            //   * an ARRAYED definition (`y[i] ~ f(i)`) is BOTH. §6.3.1 makes it
            //     observed, and it materializes into a buffer its consumers
            //     index rather than being inlined, so the solver must allocate
            //     it. Filing it in one map or the other loses half of that,
            //     exactly as filing an algebraic unknown outside
            //     `state_variables` did before 45fa534a0.
            VariableType::Unknown => {
                declared_unknowns.insert(namespaced.clone());
                let dotted =
                    !class.is_ode_state(var_name) && names.dotted.defined.contains(&namespaced);
                if (class.is_observed(var_name) || dotted)
                    && !names.dotted.differentiated.contains(&namespaced)
                {
                    if !class.is_inlined(var_name) && !names.dotted.bare.contains(&namespaced) {
                        state_vars.insert(namespaced.clone(), cloned.clone());
                    }
                    observed_vars.insert(namespaced, cloned);
                } else {
                    state_vars.insert(namespaced, cloned);
                }
            }
            // EVERY parameter lands in `parameters`, whatever its cadence.
            // esm-spec §6.3.1: `brownian_parameters` / `discrete_parameters` /
            // `sampled_parameters` / `constant_parameters` PARTITION the
            // parameters, so a wiener-updated entry is a parameter that ALSO
            // appears in the Brownian subset — see [`flattened_classification`].
            VariableType::Parameter => {
                parameters.insert(namespaced, cloned);
            }
        }
    }

    let equations: Vec<FlatEq> = ns
        .equations(&model.equations, &names.coordinates)
        .into_iter()
        .map(|eq| {
            FlatEq::authored(
                eq,
                TermOrigin::Component {
                    component: system_name.to_string(),
                },
            )
        })
        .collect();

    let continuous_events = model
        .continuous_events
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|e| namespace_continuous_event(e, system_name, &sub_keys, &locals, refs, independent))
        .collect();
    let discrete_events = model
        .discrete_events
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|e| namespace_discrete_event(e, system_name, &sub_keys, &locals, refs, independent))
        .collect();

    // The component's guesses, namespaced in the same scope as the equations.
    let mut guesses: IndexMap<String, Expr> = IndexMap::new();
    let mut guess_names: Vec<&String> = model.guesses.iter().flatten().map(|(k, _)| k).collect();
    guess_names.sort();
    for name in guess_names {
        let raw = &model.guesses.as_ref().expect("a guess")[name];
        if let Ok(e) = serde_json::from_value::<Expr>(raw.clone()) {
            guesses.insert(format!("{system_name}.{name}"), ns.expr(&e));
        }
    }

    let mut block = SystemBlock {
        name: system_name.to_string(),
        state_vars,
        parameters,
        observed_vars,
        declared_unknowns,
        equations,
        guesses,
        continuous_events,
        discrete_events,
        subsystem_keys: sub_keys.clone(),
        species: HashSet::new(),
        intermediates: HashSet::new(),
    };

    // NESTED SUBSYSTEMS (esm-spec §6.2). A subsystem is an ordinary model
    // mounted under a key, lowered with the compound prefix
    // `<parent>.<key>` and FOLDED INTO the parent block — the flattened
    // system has no separate component for it, exactly as the Python oracle's
    // `_collect_model` recursion + `_ComponentSystem.merge` produce. Rust
    // ignored `subsystems` entirely, which silently dropped every nested
    // variable, parameter, and equation from the flattened system
    // (`tests/scoping/bare_reference_resolution.esm` lost `NO2_photo` and its
    // ODE, leaving an `ic` equation pointing at a state that did not exist).
    //
    // Order matters and is the oracle's: the parent's own tables first, the
    // subsystems' appended in declaration order.
    //
    // A `{ "ref": … }` entry is not a subsystem to lower: reference resolution
    // runs before flattening, so one still unresolved contributes nothing.
    for (sub_name, sub_model) in model.inline_subsystems() {
        let sub_block =
            build_model_block(&format!("{system_name}.{sub_name}"), sub_model, refs, names)?;
        block.state_vars.extend(sub_block.state_vars);
        block.declared_unknowns.extend(sub_block.declared_unknowns);
        block.parameters.extend(sub_block.parameters);
        block.observed_vars.extend(sub_block.observed_vars);
        block.equations.extend(sub_block.equations);
        block.guesses.extend(sub_block.guesses);
        block.continuous_events.extend(sub_block.continuous_events);
        block.discrete_events.extend(sub_block.discrete_events);
    }

    Ok(block)
}

fn build_reaction_block(
    system_name: &str,
    rs: &ReactionSystem,
    refs: Option<&crate::flatten_refs::ComponentRefs>,
    names: &DocumentNames,
) -> Result<SystemBlock, FlattenError> {
    let independent = names.independent.as_str();
    let mut state_vars = IndexMap::new();
    let mut parameters = IndexMap::new();
    let mut declared_unknowns = indexmap::IndexSet::new();

    // Document order (see [`build_model_block`]).
    for (species_name, species) in &rs.species {
        let namespaced = format!("{system_name}.{species_name}");
        // Reservoir species (`constant: true`, §7.4): held fixed, no ODE
        // (`lower_reactions_to_equations` skips its equation), so it is a
        // PARAMETER whose value is the species' `default`, not a state. It still
        // resolves as a concentration factor wherever a rate law references it.
        // Mirrors the Julia reference (namespacing.jl `_collect_reaction_system!`,
        // `target = sp.constant === true ? params : states`).
        let var = ModelVariable {
            var_type: if species.constant == Some(true) {
                VariableType::Parameter
            } else {
                VariableType::Unknown
            },
            units: species.units.clone(),
            default: species.default.map(InlineValue::Scalar),
            description: species.description.clone(),
            ..Default::default()
        };
        if species.constant == Some(true) {
            parameters.insert(namespaced, var);
        } else {
            declared_unknowns.insert(namespaced.clone());
            state_vars.insert(namespaced, var);
        }
    }

    // The §6.3 value model travels with the parameter, exactly as it does out
    // of [`build_model_block`]. `update` above all: it is the only channel
    // binding a parameter to a data source (esm-spec §5.4), so dropping it here
    // would flatten a data-driven parameter into a constant — and it is the
    // SOLE seed of the DISCRETE cadence class (CONFORMANCE_SPEC §5.7.2).
    for (param_name, param) in &rs.parameters {
        let namespaced = format!("{system_name}.{param_name}");
        parameters.insert(
            namespaced,
            ModelVariable {
                var_type: VariableType::Parameter,
                units: param.units.clone(),
                default: param.default.map(InlineValue::Scalar),
                description: param.description.clone(),
                default_units: param.default_units.clone(),
                shape: param.shape.clone(),
                distribution: param.distribution.clone(),
                update: param.update.clone(),
                ..Default::default()
            },
        );
    }

    // Declared local names for the §5.5.6 `join` gate: a reaction system's
    // species and parameters. Mirrors Julia `_collect_reaction_system!`.
    let sub_keys: HashSet<String> = rs
        .subsystems
        .as_ref()
        .map(|subs| subs.keys().cloned().collect())
        .unwrap_or_default();
    let locals: HashSet<String> = rs
        .species
        .keys()
        .chain(rs.parameters.keys())
        .chain(sub_keys.iter())
        .cloned()
        .collect();

    let lowered = crate::reactions::lower_reactions_to_equations(&rs.reactions, &rs.species)?;
    // A rate or constraint binds referenced operators' added parameters in
    // the reaction system's scope (esm-spec §9.6.4 rule 7).
    let mut ns = Namespacer::new(system_name, &sub_keys, &locals, independent).with_refs(refs);
    let equations: Vec<Equation> = ns.equations(
        lowered
            .iter()
            .chain(rs.constraint_equations.iter().flatten()),
        &names.coordinates,
    );

    let own = rs.species.keys().map(|sp| format!("{system_name}.{sp}"));
    let species = own.filter(|sp| state_vars.contains_key(sp)).collect();
    let mut observed_vars = IndexMap::new();
    if rs
        .constraint_equations
        .as_ref()
        .is_some_and(|eqs| !eqs.is_empty())
    {
        let class = crate::classification::Classification::from_parts(&state_vars, &equations);
        state_vars.retain(|name, var| {
            if class.is_observed(name) {
                observed_vars.insert(name.clone(), var.clone());
                !class.is_inlined(name)
            } else {
                true
            }
        });
    }

    let equations = equations
        .into_iter()
        .map(|eq| {
            FlatEq::authored(
                eq,
                TermOrigin::Component {
                    component: system_name.to_string(),
                },
            )
        })
        .collect();

    // A reaction system's events are carried on the same footing as a model's:
    // the schema gives `ReactionSystem` the same `continuous_events` /
    // `discrete_events` blocks, and Python, Go and TypeScript all lift them.
    // Dropping them here made `reject_unsupported_features` blind to an event a
    // reaction system owns, so the compiled system ran the document without it
    // (issues #264, #356).
    let continuous_events = rs
        .continuous_events
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|e| namespace_continuous_event(e, system_name, &sub_keys, &locals, refs, independent))
        .collect();
    let discrete_events = rs
        .discrete_events
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|e| namespace_discrete_event(e, system_name, &sub_keys, &locals, refs, independent))
        .collect();

    let mut block = SystemBlock {
        name: system_name.to_string(),
        state_vars,
        parameters,
        observed_vars,
        declared_unknowns,
        equations,
        guesses: IndexMap::new(),
        continuous_events,
        discrete_events,
        subsystem_keys: sub_keys.clone(),
        species,
        intermediates: HashSet::new(),
    };
    for (sub_name, sub_system) in rs.inline_subsystems() {
        let sub_block = build_reaction_block(
            &format!("{system_name}.{sub_name}"),
            sub_system,
            refs,
            names,
        )?;
        block.state_vars.extend(sub_block.state_vars);
        block.declared_unknowns.extend(sub_block.declared_unknowns);
        block.parameters.extend(sub_block.parameters);
        block.equations.extend(sub_block.equations);
        block.continuous_events.extend(sub_block.continuous_events);
        block.species.extend(sub_block.species);
        block.discrete_events.extend(sub_block.discrete_events);
    }
    Ok(block)
}

/// Dot-prefix every un-namespaced variable reference in `expr` with
/// `system_name`. Variables already containing a `.` are left alone so that
/// cross-system references (e.g. an equation explicitly referencing
/// `GEOSFP.T` in a `SimpleOzone` equation) survive unchanged. The independent
/// variable `t` is never namespaced — it's a global symbol the evaluator
/// resolves to the current time, not a component-scoped name.
///
/// Array nodes (`faq`/`makearray`/`integral`/…) carry their
/// body in out-of-band fields (`expr`, `filter`, `lower`, `upper`, `values`,
/// `axes`) plus structural metadata (`output_idx`, `ranges`, `reduce`,
/// `semiring`, `shape`, …). Every such field is preserved and the
/// expression-bearing ones are recursively namespaced, so a discretized
/// `faq` survives coupling. Loop-index symbols introduced by an enclosing
/// `faq` (`output_idx` + `ranges` keys) or `integral`
/// (`int_var`) are component-local — the array interpreter resolves them
/// positionally against `loop_binds`, never against the variable registry — so
/// they are excluded from namespacing within that node's scope (ess-14f.8).
///
/// The ONE structural field that is not merely preserved is `join`
/// (CONFORMANCE_SPEC §5.5.6): a `join.overlap`'s `src_env`/`tgt_env` envelope
/// factors, and a `join.on` key column, are *variable references that happen to
/// be encoded as plain strings rather than as `Expr::Variable` children* — the
/// value-invention materializer resolves each one against the variable registry
/// (`vi_join_index_sym` → `ctx.variables`, `broad_phase::envelope_vectors` →
/// `ctx.const_arrays`), which after flattening is the NAMESPACED registry. They
/// are therefore namespaced by [`namespace_join_names`], under the same
/// declared-local gate Julia's `_namespace_join` uses, so a name that is a loop
/// symbol or a document-scoped index set passes through untouched.
#[cfg(test)]
fn namespace_expr(
    expr: &Expr,
    system_name: &str,
    subsys: &HashSet<String>,
    locals: &HashSet<String>,
) -> Expr {
    Namespacer::new(system_name, subsys, locals, "t").expr(expr)
}

/// One component's namespacing, remembered per shared subtree. A loaded document shares structurally identical subtrees
/// ([`crate::intern`]); the namespacer answers each shared node once per
/// enclosing loop-symbol scope and hands every other occurrence the same
/// result, so the flattened system shares exactly what the document shared.
/// Without it each occurrence is rebuilt, and an expanded discretization that
/// repeats one subtree in every cell holds one copy per cell.
struct Namespacer<'a> {
    system_name: &'a str,
    subsys: &'a HashSet<String>,
    locals: &'a HashSet<String>,
    /// The reference rewrites of the component this scope belongs to
    /// ([`crate::flatten_refs::ComponentRefs`]): every reference binds its
    /// definition's added parameters to the same names, which this
    /// namespacing then scopes; a name its body binds as a loop symbol is
    /// not scoped in its bindings; and its name follows the registry rename.
    refs: Option<&'a crate::flatten_refs::ComponentRefs>,
    /// Each distinct set of enclosing loop symbols, by id; id 0 holds only
    /// the independent variable.
    scopes: Vec<HashSet<String>>,
    scope_ids: HashMap<Vec<String>, usize>,
    /// The scope an equation starts in: scope 0, or in an initialization
    /// equation the scope that adds the conventional coordinates.
    root: usize,
    /// The coordinates the equations read as written (esm-spec §4.9.1).
    /// Empty outside them. They are not in `scopes`, so a loop named after its
    /// index set still opens a scope of its own.
    coordinates: HashSet<String>,
    /// (node address, scope id) → (the node, its namespaced form). The node
    /// itself is held so its address cannot be reused while the memo lives.
    memo: HashMap<(*const ExpressionNode, usize), (Expr, Expr)>,
    /// Share each marked argument across calls before namespacing it.
    marked: HashMap<*const ExpressionNode, (Expr, Expr)>,
}

impl<'a> Namespacer<'a> {
    /// The namespacer of component `system_name`. The document's
    /// independent variable is global, so it is in scope everywhere, as a
    /// loop symbol is where its binder reaches.
    fn new(
        system_name: &'a str,
        subsys: &'a HashSet<String>,
        locals: &'a HashSet<String>,
        independent: &str,
    ) -> Self {
        Namespacer {
            system_name,
            subsys,
            locals,
            refs: None,
            scopes: vec![HashSet::from([independent.to_string()])],
            scope_ids: HashMap::from([(vec![independent.to_string()], 0)]),
            root: 0,
            coordinates: HashSet::new(),
            marked: HashMap::new(),
            memo: HashMap::new(),
        }
    }

    /// This namespacer with the reference rewrites `refs`.
    fn with_refs(mut self, refs: Option<&'a crate::flatten_refs::ComponentRefs>) -> Self {
        self.refs = refs;
        self
    }

    fn expr(&mut self, expr: &Expr) -> Expr {
        self.rooted(expr, self.root)
    }

    /// The whole expression `expr` in `scope`. The lift's loop goes around
    /// all of it, so a stencil's loop symbol is one outside the stencil too.
    fn rooted(&mut self, expr: &Expr, scope: usize) -> Expr {
        let mut loops = HashSet::new();
        self.stencil_loops(expr, false, &mut HashSet::new(), &mut loops);
        let scope = self.extend_scope(scope, loops.into_iter().collect());
        self.scoped(expr, scope)
    }

    /// `equations` namespaced. A coordinate stays as written (esm-spec
    /// §4.9.1): a name of `coordinates`, or in an initialization equation a
    /// conventional one, that the component does not declare.
    fn equations<'e>(
        &mut self,
        equations: impl IntoIterator<Item = &'e Equation>,
        coordinates: &HashSet<String>,
    ) -> Vec<Equation> {
        self.set_coordinates(coordinates - self.locals);
        let conventional: Vec<String> = crate::structural::CONVENTIONAL_COORDINATE_NAMES
            .into_iter()
            .filter(|name| !self.locals.contains(*name))
            .map(str::to_string)
            .collect();
        let mut out = Vec::new();
        for eq in equations {
            if crate::initialization::is_initialization_equation(eq) {
                self.root = self.extend_scope(0, conventional.clone());
            }
            // A right-hand side that reads the loops of an indexed left-hand
            // side is written out in them (esm-libraries-spec §4.7.5 step 2),
            // so that a later step may move it to another equation.
            let lhs = self.lhs(&eq.lhs, &eq.rhs);
            let rhs = self.rhs(&eq.lhs, &eq.rhs);
            out.push(Equation {
                rhs: crate::binders::in_left_hand_frame(&lhs, &rhs).into_owned(),
                lhs,
                comment: eq.comment.clone(),
            });
            self.root = 0;
        }
        self.set_coordinates(HashSet::new());
        out
    }

    /// Change which names are coordinates. A remembered form may hold one, so
    /// nothing is remembered across the change.
    fn set_coordinates(&mut self, names: HashSet<String>) {
        if names != self.coordinates {
            self.memo.clear();
            self.coordinates = names;
        }
    }

    /// An equation's left-hand side `lhs`. In a bare-index definition
    /// `index(V, k…) ~ faq{k…}(…)` the right-hand side's `output_idx` binds
    /// the subscripts (esm-spec §6.3.1), so they are loop symbols and stay as
    /// written; `V` is a variable whatever its name. A right-hand side that
    /// is a reference binds what its expansion binds (§9.6.4 rule 2), and a
    /// subscript name the component does not declare can only be a loop symbol.
    fn lhs(&mut self, lhs: &Expr, rhs: &Expr) -> Expr {
        let Expr::Operator(node) = lhs else {
            return self.expr(lhs);
        };
        if node.op != "index" || node.args.is_empty() {
            return self.expr(lhs);
        }
        let mut symbols: Vec<String> = Vec::new();
        let array = match self.refs {
            Some(refs) => refs.operators.expanded_root(rhs),
            None => std::borrow::Cow::Borrowed(rhs),
        };
        if let Expr::Operator(body) = array.as_ref()
            && crate::faq::is_faq_op(&body.op)
        {
            body.for_each_binder(Binders::OUTPUT_IDX, |n| symbols.push(n.to_string()));
        }
        for_each_symbol_position(node, &HashMap::new(), &mut |n| {
            if !self.locals.contains(n) {
                symbols.push(n.to_string());
            }
        });
        let scope = self.extend_scope(self.root, symbols);
        let mut out = (**node).clone();
        out.args = std::iter::once(self.lhs(&node.args[0], rhs))
            .chain(node.args[1..].iter().map(|s| self.scoped(s, scope)))
            .collect();
        Expr::operator(out)
    }

    /// An equation's right-hand side `rhs`. A `faq` left-hand side (the
    /// indexed form, `faq{expr: D(index(u, i))} ~ rhs`) binds its loop
    /// symbols over the right-hand side too, so they stay unqualified there.
    fn rhs(&mut self, lhs: &Expr, rhs: &Expr) -> Expr {
        let scope = match lhs {
            Expr::Operator(node) if crate::faq::is_faq_op(&node.op) => {
                self.child_scope(self.root, node)
            }
            _ => self.root,
        };
        self.rooted(rhs, scope)
    }

    /// The scope `parent` extended by the loop symbols `node` binds.
    fn child_scope(&mut self, parent: usize, node: &ExpressionNode) -> usize {
        let mut names: Vec<String> = Vec::new();
        node.for_each_binder(Binders::SCOPE, |n| names.push(n.to_string()));
        self.extend_scope(parent, names)
    }

    /// Collect into `loops` the loop symbols of the operator `makearray`s in
    /// `e`: the names their values read in a subscript, which the pointwise
    /// lift binds later (esm-libraries-spec §4.7.5 step 2), and those passed to
    /// a reference that reads them so. `inside` says that `e` is in a value.
    /// Each shared subtree is visited once inside and once outside.
    fn stencil_loops(
        &self,
        e: &Expr,
        inside: bool,
        seen: &mut HashSet<(*const ExpressionNode, bool)>,
        loops: &mut HashSet<String>,
    ) {
        let Expr::Operator(node) = e else { return };
        if !seen.insert((std::sync::Arc::as_ptr(node), inside)) {
            return;
        }
        if node.op == crate::operator_refs::APPLY_OP || (inside && node.op == "index") {
            loops.extend(self.undeclared_symbols(node));
        }
        let inside = inside
            || (node.op == "makearray" && node.output_idx.as_ref().is_none_or(Vec::is_empty));
        node.for_each_child(&mut |c| self.stencil_loops(c, inside, seen, loops));
    }

    /// The names at `node`'s symbol positions ([`for_each_symbol_position`])
    /// that the component does not declare. A declared name is a variable, and
    /// so is a dotted one.
    fn undeclared_symbols(&self, node: &ExpressionNode) -> Vec<String> {
        let added = self.refs.and_then(|r| r.bind_added(node));
        let none = HashMap::new();
        let symbols = self.refs.map_or(&none, |r| &r.symbols);
        let mut names = Vec::new();
        for_each_symbol_position(added.as_ref().unwrap_or(node), symbols, &mut |n| {
            if !n.contains('.') && !self.locals.contains(n) {
                names.push(n.to_string());
            }
        });
        names
    }

    /// The scope `parent` extended by `names`.
    fn extend_scope(&mut self, parent: usize, names: Vec<String>) -> usize {
        let added: Vec<String> = names
            .into_iter()
            .filter(|n| !self.scopes[parent].contains(n))
            .collect();
        if added.is_empty() {
            return parent;
        }
        let mut key: Vec<String> = self.scopes[parent].iter().cloned().collect();
        key.extend(added);
        key.sort();
        key.dedup();
        if let Some(&id) = self.scope_ids.get(&key) {
            return id;
        }
        let id = self.scopes.len();
        self.scopes.push(key.iter().cloned().collect());
        self.scope_ids.insert(key, id);
        id
    }

    fn scoped(&mut self, expr: &Expr, scope: usize) -> Expr {
        let Expr::Operator(node) = expr else {
            if matches!(expr, Expr::Variable(name) if self.coordinates.contains(name)) {
                return expr.clone();
            }
            return namespace_leaf(expr, self.system_name, &self.scopes[scope], self.subsys);
        };
        let key = (std::sync::Arc::as_ptr(node), scope);
        if let Some((_, out)) = self.memo.get(&key) {
            return out.clone();
        }
        let out = self.node(node, scope);
        self.memo.insert(key, (expr.clone(), out.clone()));
        out
    }

    /// The root of the expansion of `node`, when `node` is a reference that no
    /// one spelling of a name it binds could stand for (esm-spec §9.6.4 rule
    /// 2). The body may read that name both as its own loop symbol and as the
    /// site's variable (esm-spec §4.3, "Shadowing"), or in a field that stays as
    /// written (an `integral`'s `var`, a `ranges` `from`) besides an operand. A
    /// name a `join` spells takes the prefix of a local as an operand does, so
    /// one spelling serves both and the reference stays.
    fn apart_from_reference(&mut self, node: &ExpressionNode, scope: usize) -> Option<Expr> {
        let refs = self.refs?;
        let r = crate::operator_refs::reference_node(node)?;
        let ops = &refs.operators;
        let instance = ops.instance(&r).ok()?;
        let field_only = |p: &String| {
            refs.literal
                .get(r.name)
                .is_some_and(|ps| ps.contains_key(p))
        };
        let renamed =
            |n: &str| !n.contains('.') && n != VAR_PLACEHOLDER && !self.scopes[scope].contains(n);
        let captures: HashSet<&str> = refs
            .captures
            .get(r.name)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .filter(|n| renamed(n) && self.locals.contains(*n))
            .collect();
        let as_written = ops.registry().as_written_params(r.name);
        let in_field = instance.instance_params.iter().any(|p| match r.binding(p) {
            Some(Expr::Variable(n)) => {
                let one_spelling = self.locals.contains(n) && !captures.contains(n.as_str());
                renamed(n) && !field_only(p) && (as_written.contains(p) || !one_spelling)
            }
            _ => false,
        });
        // Without a captured name the instance's reads are not needed: they
        // take an instance of every reference below it.
        let in_part = || {
            let (reads, binders) = instance.reads_with_captures(ops);
            reads.free.iter().any(|n| captures.contains(n.as_str()))
                || binders.iter().any(|(p, everywhere)| {
                    let mut found = false;
                    if let Some(value) = r.binding(p) {
                        crate::flatten_refs::for_each_bare_name(value, &mut |n| {
                            found |= captures.contains(n) && !everywhere.contains(n);
                        });
                    }
                    found
                })
        };
        (in_field || (!captures.is_empty() && in_part())).then(|| {
            // Still an application to the elementwise lift, which tells the
            // arrays the call was given from those its definition computes
            // (esm-spec §9.6.11), at each call in turn where a body is a call.
            let mut root = Expr::operator(node.clone());
            while let Some(call) = crate::operator_refs::reference(&root) {
                let mut bindings = call.bindings.clone();
                for value in bindings.values_mut() {
                    let Expr::Operator(n) = value else { continue };
                    if n.template_argument.is_some() {
                        continue;
                    }
                    let (_, marked) =
                        self.marked
                            .entry(std::sync::Arc::as_ptr(n))
                            .or_insert_with(|| {
                                let mut copy = (**n).clone();
                                copy.template_argument = Some(1);
                                (Expr::Operator(n.clone()), Expr::operator(copy))
                            });
                    *value = marked.clone();
                }
                let instance = ops.instance(&call).ok()?;
                root = instance.bound_body(&crate::operator_refs::Reference {
                    bindings: &bindings,
                    ..call
                });
            }
            if let Expr::Operator(n) = &mut root {
                let n = std::sync::Arc::make_mut(n);
                n.template_origin = Some(r.name.to_string());
                // The last call may return its marked binding directly.
                n.template_argument = node.template_argument.or(n.template_argument);
            }
            Some(root)
        })?
    }

    fn node(&mut self, node: &ExpressionNode, scope: usize) -> Expr {
        let system_name = self.system_name;
        let locals = self.locals;
        // A reference binds its definition's added parameters to the same
        // names here, so the namespacing below scopes them to this site
        // (esm-spec §9.6.4 rule 7).
        let refs = self.refs;
        if let Some(expanded) = self.apart_from_reference(node, scope) {
            return self.scoped(&expanded, scope);
        }
        let bound_owned;
        let node = match refs.and_then(|r| r.bind_added(node)) {
            Some(n) => {
                bound_owned = n;
                &bound_owned
            }
            None => node,
        };
        // The loop symbols this node introduces are bound in its body,
        // filter and bound expressions: `ranges` keys cover both the output
        // and contracted indices of an `faq`, and an `integral` binds its
        // `int_var`.
        let mut child = self.child_scope(scope, node);
        if crate::faq::is_faq_op(&node.op) {
            // The index sets it lists in `args` (esm-libraries-spec §4.7.5 step 2).
            child = self.extend_scope(child, self.undeclared_symbols(node));
        }
        // A name a reference binds that its body binds as a loop symbol is
        // that loop symbol where the body reads it, not a variable here.
        if node.op == crate::operator_refs::APPLY_OP
            && let Some(cap) = refs
                .zip(node.name.as_ref())
                .and_then(|(r, n)| r.captures.get(n))
        {
            child = self.extend_scope(child, cap.iter().cloned().collect());
        }

        // Every expression-bearing child, through the crate's one child
        // walker (`ExpressionNode::map_children`), which clones the node first
        // and so keeps every structural and metadata field.
        let mut out = node.map_children(&mut |c| self.scoped(c, child));

        // `wrt`, `dim` and an `integral`'s `var` name axes, not variables, so
        // they stay as written (esm-spec §4.7 "Transitivity").
        //
        // `join` carries variable references as plain strings (§5.5.6); the
        // names inside it follow the registry they resolve against. The
        // binder set is THIS node's own loop symbols, not the enclosing
        // scope: a join column is resolved against this node's `ranges`, so
        // its own binders are the exact shadowing set, and keeping the set
        // node-local lets every binding implement the rule without threading
        // a scope.
        if let Some(join) = &node.join {
            let binders: HashSet<&str> = node.binders(Binders::LOOP).into_iter().collect();
            if let Some(ns) = namespace_join_names(join, &binders, system_name, locals) {
                out.join = Some(ns);
            }
        }
        // A bare name bound to a parameter the body spells only in a scalar
        // field stays as written: it names an axis or an index set there. One
        // bound to a parameter nothing reads takes the prefix of a local.
        if out.op == crate::operator_refs::APPLY_OP
            && let Some(lit) = refs
                .zip(node.name.as_ref())
                .and_then(|(r, n)| r.literal.get(n))
            && let (Some(ob), Some(b)) = (node.bindings.as_ref(), out.bindings.as_mut())
        {
            for (p, spelled) in lit {
                if let Some(Expr::Variable(v)) = ob.get(p)
                    && !v.contains('.')
                    && (*spelled || !locals.contains(v))
                {
                    b.insert(p.clone(), Expr::Variable(v.clone()));
                }
            }
        }
        // The reference follows its component's registry rename.
        if out.op == crate::operator_refs::APPLY_OP
            && let Some(n) = refs
                .zip(out.name.as_ref())
                .and_then(|(r, n)| r.rename.get(n))
        {
            out.name = Some(n.clone());
        }
        Expr::operator(out)
    }
}

/// A leaf's namespaced form: the §6.4 `_var` placeholder is global, a name
/// in `bound` (a loop symbol, or the document's independent variable) is
/// left alone, a dotted reference is already
/// qualified unless its head is a local subsystem, and any other name takes
/// the component's prefix.
fn namespace_leaf(
    expr: &Expr,
    system_name: &str,
    bound: &HashSet<String>,
    subsys: &HashSet<String>,
) -> Expr {
    match expr {
        Expr::Variable(name) => {
            if name == VAR_PLACEHOLDER || bound.contains(name) {
                Expr::Variable(name.clone())
            } else if name.contains('.') {
                let head = name.split('.').next().unwrap_or("");
                if subsys.contains(head) {
                    Expr::Variable(format!("{system_name}.{name}"))
                } else {
                    Expr::Variable(name.clone())
                }
            } else {
                Expr::Variable(format!("{system_name}.{name}"))
            }
        }
        other => other.clone(),
    }
}

/// Dot-prefix the plain-string names carried by a node's `join` clauses
/// (CONFORMANCE_SPEC §5.5.6). Applies the SAME rule [`namespace_expr_scoped`]
/// applies to an `Expr::Variable`, gated on `locals` — the component's own
/// declared variable names plus its subsystem keys:
///
/// * a name this node BINDS as a loop symbol (an `output_idx` entry or a
///   `ranges` key) is left alone — **even when a local variable of the same
///   name is declared**. Index symbols are local to the enclosing `faq`
///   and shadow any coincident variable name (esm-spec §4.3: "a given string
///   can be a variable reference in most contexts but serves as an index symbol
///   inside `faq.output_idx`, `faq.expr`, and `faq.ranges` keys"), and an `on` key column is resolved against THIS node's ranges
///   ([`crate::value_invention`]'s `vi_join_index_sym`, the interpreter's
///   `join_sym_for_key`) — so prefixing a shadowed symbol makes it resolve to
///   nothing. This check comes FIRST for that reason;
/// * otherwise a bare name that IS a declared local variable gets the prefix;
/// * a dotted name whose head is a local subsystem gets the prefix;
/// * anything else — a document-scoped index set named by an `on` key column
///   (§5.3), an already-qualified cross-component reference — is left alone.
///
/// Mirrors Julia `namespacing.jl::_namespace_join`. Returns `None` when nothing
/// changed, so a join-free (or fully external) node is byte-identical.
fn namespace_join_names(
    join: &[JoinClause],
    binders: &HashSet<&str>,
    system_name: &str,
    locals: &HashSet<String>,
) -> Option<Vec<JoinClause>> {
    let ns = |n: &String| -> String {
        if binders.contains(n.as_str()) {
            n.clone()
        } else if let Some((head, _)) = n.split_once('.') {
            if locals.contains(head) {
                return format!("{system_name}.{n}");
            }
            n.clone()
        } else if locals.contains(n) {
            format!("{system_name}.{n}")
        } else {
            n.clone()
        }
    };
    // The clause's loop symbols are binders, not references, and are left
    // alone. A resolved `on` gate's data columns are namespaced by the same
    // rule (resolution runs after flattening, so the gate is normally `None` —
    // it is covered so the two orders agree).
    let out: Vec<JoinClause> = join.iter().map(|c| c.map_reference_names(ns)).collect();
    (out != join).then_some(out)
}

fn namespace_continuous_event(
    mut event: ContinuousEvent,
    system_name: &str,
    subsys: &HashSet<String>,
    locals: &HashSet<String>,
    refs: Option<&crate::flatten_refs::ComponentRefs>,
    independent: &str,
) -> ContinuousEvent {
    let mut ns = Namespacer::new(system_name, subsys, locals, independent).with_refs(refs);
    event.conditions = event.conditions.into_iter().map(|c| ns.expr(&c)).collect();
    event.affects = event
        .affects
        .into_iter()
        .map(|mut a| {
            a.lhs = namespace_affect_target(&a.lhs, system_name, subsys);
            a.rhs = ns.expr(&a.rhs);
            a
        })
        .collect();
    if let Some(neg) = event.affect_neg.take() {
        event.affect_neg = Some(
            neg.into_iter()
                .map(|mut a| {
                    a.lhs = namespace_affect_target(&a.lhs, system_name, subsys);
                    a.rhs = ns.expr(&a.rhs);
                    a
                })
                .collect(),
        );
    }
    event
}

fn namespace_discrete_event(
    mut event: DiscreteEvent,
    system_name: &str,
    subsys: &HashSet<String>,
    locals: &HashSet<String>,
    refs: Option<&crate::flatten_refs::ComponentRefs>,
    independent: &str,
) -> DiscreteEvent {
    use crate::types::DiscreteEventTrigger;
    let mut ns = Namespacer::new(system_name, subsys, locals, independent).with_refs(refs);
    event.trigger = match event.trigger {
        DiscreteEventTrigger::Condition { expression } => DiscreteEventTrigger::Condition {
            expression: ns.expr(&expression),
        },
        other => other,
    };
    if let Some(affects) = event.affects.take() {
        event.affects = Some(
            affects
                .into_iter()
                .map(|mut a| {
                    a.lhs = namespace_affect_target(&a.lhs, system_name, subsys);
                    a.rhs = ns.expr(&a.rhs);
                    a
                })
                .collect(),
        );
    }
    event
}

/// An event a component declares, namespaced by [`namespaced_component_events`].
pub(crate) enum ComponentEvent {
    Continuous(ContinuousEvent),
    Discrete(DiscreteEvent),
}

/// Every event `model` declares, and every event of its inline subsystems at
/// any depth, each with the dotted path of the component that declared it and
/// namespaced exactly as [`build_model_block`] namespaces that component's
/// equations: the model's own (continuous, then discrete, each in declaration
/// order), then each subsystem's in declaration order, depth first.
///
/// Strip-and-expose (API_SPEC §5.8) reads the events directly to retain their
/// declaring component paths alongside the namespaced events.
pub(crate) fn namespaced_model_events(
    path: &str,
    model: &Model,
    independent: &str,
    out: &mut Vec<(String, ComponentEvent)>,
) {
    let sub_keys: HashSet<String> = model
        .subsystems
        .as_ref()
        .map(|subs| subs.keys().cloned().collect())
        .unwrap_or_default();
    let locals: HashSet<String> = model
        .variables
        .keys()
        .cloned()
        .chain(sub_keys.iter().cloned())
        .collect();
    for e in model.continuous_events.iter().flatten() {
        out.push((
            path.to_string(),
            ComponentEvent::Continuous(namespace_continuous_event(
                e.clone(),
                path,
                &sub_keys,
                &locals,
                None,
                independent,
            )),
        ));
    }
    for e in model.discrete_events.iter().flatten() {
        out.push((
            path.to_string(),
            ComponentEvent::Discrete(namespace_discrete_event(
                e.clone(),
                path,
                &sub_keys,
                &locals,
                None,
                independent,
            )),
        ));
    }
    for (key, sub) in model.inline_subsystems() {
        namespaced_model_events(&format!("{path}.{key}"), sub, independent, out);
    }
}

/// [`namespaced_model_events`] for a reaction system: its species, its
/// parameters and its subsystem keys are its local names (esm-spec §10.7, as
/// Julia's and Python's flatten scope a reaction system), and its subsystems
/// are reaction systems.
pub(crate) fn namespaced_reaction_events(
    path: &str,
    rs: &ReactionSystem,
    independent: &str,
    out: &mut Vec<(String, ComponentEvent)>,
) {
    let sub_keys: HashSet<String> = rs
        .subsystems
        .as_ref()
        .map(|subs| subs.keys().cloned().collect())
        .unwrap_or_default();
    let locals: HashSet<String> = rs
        .species
        .keys()
        .chain(rs.parameters.keys())
        .cloned()
        .chain(sub_keys.iter().cloned())
        .collect();
    for e in rs.continuous_events.iter().flatten() {
        out.push((
            path.to_string(),
            ComponentEvent::Continuous(namespace_continuous_event(
                e.clone(),
                path,
                &sub_keys,
                &locals,
                None,
                independent,
            )),
        ));
    }
    for e in rs.discrete_events.iter().flatten() {
        out.push((
            path.to_string(),
            ComponentEvent::Discrete(namespace_discrete_event(
                e.clone(),
                path,
                &sub_keys,
                &locals,
                None,
                independent,
            )),
        ));
    }
    for (key, sub) in rs.inline_subsystems() {
        namespaced_reaction_events(&format!("{path}.{key}"), sub, independent, out);
    }
}

/// The operator-model placeholder (esm-spec §6.4). A GLOBAL sentinel, not a
/// component-scoped name: `operator_compose` substitutes it with each matching
/// ODE state of the TARGET system, so prefixing it with the operator model's
/// own namespace destroys the very name the substitution looks for. Treated
/// exactly like the independent variable `t` everywhere namespacing happens.
///
/// `pub(crate)` because the load-time gate that REJECTS a binder shadowing it
/// (`parse::reject_reserved_index_symbols`) must name the same sentinel: the
/// scoping rule here and the rejection there are two halves of one contract.
pub(crate) const VAR_PLACEHOLDER: &str = "_var";

/// An affect's target, namespaced: a bare name is the component's own, a
/// dotted name whose head is one of its subsystem keys is a subsystem-local
/// reference (prefixed, exactly as [`namespace_expr`] prefixes the same name
/// when an expression reads it), any other dotted name is already qualified,
/// and the `_var` placeholder is global (esm-spec §6.4).
fn namespace_affect_target(name: &str, system_name: &str, subsys: &HashSet<String>) -> String {
    if name == VAR_PLACEHOLDER {
        return name.to_string();
    }
    match name.split_once('.') {
        Some((head, _)) if !subsys.contains(head) => name.to_string(),
        _ => format!("{system_name}.{name}"),
    }
}

/// Scan an expression-tree RHS and reject any unlowered rewrite-target operator
/// (esm-spec §4.2 / §9.6.8) with the uniform [`FlattenError::UnloweredOperator`]
/// (`unlowered_operator`) code.
///
/// The tier decision is delegated wholesale to [`crate::op_registry`], the
/// single source of truth for the operator vocabulary — this gate keeps NO
/// hand-maintained op-name list of its own. A node the registry classifies
/// [`crate::op_registry::OpError::Unlowered`] is a rewrite target: `integral`,
/// a SPATIAL `D` (a `D` whose `wrt` is a spatial axis rather than the time
/// variable `"t"`), or ANY op not in the evaluable core — an unregistered user
/// discretization op (`godunov_hamiltonian`) included, with no privileged
/// status. The structural equation-LHS `D(u, t)` stays
/// evaluable-core and is untouched. A rewrite rule must lower these to a stencil
/// before evaluation; this format ships no such rules (they live in
/// EarthSciDiscretizations).
///
/// Malformed-CORE problems (a wrong arity, an inverted `makearray` region) are
/// not this gate's concern — the compile / eval stages report those with their
/// own diagnostics — so only the `Unlowered` classification is surfaced here.
fn reject_spatial_operators(expr: &Expr) -> Result<(), FlattenError> {
    match expr {
        Expr::Number(_) | Expr::Integer(_) | Expr::Variable(_) => Ok(()),
        Expr::Operator(node) => {
            if let Err(crate::op_registry::OpError::Unlowered { op }) =
                crate::op_registry::check_node(node)
            {
                return Err(FlattenError::UnloweredOperator { op });
            }
            // Recurse through the crate's ONE canonical child-walker so the gate
            // sees operators hidden in EVERY expression-bearing sidecar field
            // (`aggregate.expr` bodies, `filter` predicates, integral `lower`/
            // `upper` bounds, `makearray.values`, `key`, `axes`, `bindings`) and
            // not merely `args` — an `args`-only walk let a spatial op
            // buried in a sidecar escape the gate entirely. The first offender's
            // `FlattenError::UnloweredOperator` diagnostic propagates unchanged.
            node.try_for_each_child(&mut |child| reject_spatial_operators(child))
        }
    }
}

/// Extract the dependent variable name from an `LHS = D(X, t)` pattern.
/// Returns `None` for any other LHS shape.
///
/// "Time derivative" is decided by [`crate::op_registry::is_rewrite_target_derivative`]
/// so that esm-spec §4.2's default applies: an ABSENT `wrt` MEANS `t`. Testing
/// `wrt != Some("t")` instead made a `D(X)` LHS invisible to the conflicting-
/// derivative check and to the pointwise lift (EarthSciAST#407).
pub(crate) fn extract_ddt_dependent(lhs: &Expr) -> Option<String> {
    let Expr::Operator(node) = lhs else {
        return None;
    };
    if node.op != "D" {
        return None;
    }
    if crate::op_registry::is_rewrite_target_derivative(node) {
        return None;
    }
    if node.args.len() != 1 {
        return None;
    }
    match &node.args[0] {
        Expr::Variable(name) => Some(name.clone()),
        _ => None,
    }
}

/// Apply a single coupling entry to the per-system blocks, mutating
/// `coupling_rules_applied` with a human-readable description. `index` is the
/// entry's position in the coupling sequence after `coupling_import`
/// expansion: an expression the entry writes itself carries
/// `{"coupling": index}` (esm-libraries-spec §4.7.5).
/// The esm-spec §10.4 reference rules of a `variable_map` expression
/// transform, checked on the AUTHORED node: it MUST reference the entry's
/// `from` (an `apply_operator`'s `bindings` values are children, so a `from`
/// passed to a definition counts), and every name it reads that is not a loop
/// symbol it binds and not the independent variable MUST be fully scoped.
fn check_expression_transform(
    node: &ExpressionNode,
    from: &str,
    to: &str,
    index: usize,
    independent: &str,
) -> Result<(), FlattenError> {
    let pointer = || format!("/coupling/{index}/transform");
    if !node.any_child(&mut |e| crate::expression::contains(e, from)) {
        return Err(FlattenError::VariableMapExpressionMissingFrom {
            from: from.to_string(),
            to: to.to_string(),
            pointer: pointer(),
        });
    }
    match unscoped_coupling_names(&Expr::operator(node.clone()), independent)
        .into_iter()
        .next()
    {
        Some(name) => Err(FlattenError::VariableMapTransformUnscopedReference {
            from: from.to_string(),
            to: to.to_string(),
            name,
            pointer: pointer(),
        }),
        None => Ok(()),
    }
}

/// The names a coupling expression — a `variable_map` expression transform
/// (esm-spec §10.4) or a `couple` connector equation's `expression` (§10.3,
/// which follows the same rule) — reads that the rule does not admit: bare
/// (not `System.var`), not a loop symbol the expression binds, and not the
/// independent variable. Sorted and deduplicated, so `validate()` and flatten
/// report the same first name.
pub(crate) fn unscoped_coupling_names(expr: &Expr, independent: &str) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    crate::binders::for_each_free_name(expr, Binders::SCOPE, &mut |name| {
        if !name.contains('.') && name != independent {
            names.insert(name.to_string());
        }
    });
    names.into_iter().collect()
}

#[allow(clippy::too_many_arguments)]
fn apply_coupling_entry(
    entry: &CouplingEntry,
    index: usize,
    per_system: &mut Vec<SystemBlock>,
    coupling_rules_applied: &mut Vec<String>,
    outcome: &mut CouplingOutcome,
    parameter_sources: &IndexMap<String, ParameterSource>,
    index_sets: &IndexMap<String, crate::types::IndexSet>,
    operators: &crate::operator_refs::Instances,
    independent: &str,
    joined: bool,
) -> Result<(), FlattenError> {
    let merged_renames = &mut outcome.merged_variable_renames;
    match entry {
        CouplingEntry::OperatorCompose {
            systems,
            translate,
            require_match,
            description,
            ..
        } => {
            // Step 3's placeholder expansion runs first, so the expanded
            // equations are ordinary direct matches.
            if let Some((a, b)) = composed_pair(systems, per_system) {
                let models = &mut outcome.operator_models;
                let known = outcome.operators.as_ref().unwrap_or(operators);
                let expansion = placeholder::expand_entry(a, b, per_system, models, known)?;
                outcome.expansions.extend(expansion);
                let lifted = models.lifted_definitions();
                if !lifted.is_empty() {
                    let mut all = operators.registry().to_json();
                    all.extend(lifted);
                    let all = crate::operator_refs::OperatorRegistry::from_json(&all);
                    outcome.operators = Some(crate::operator_refs::Instances::new(all));
                }
            }
            let operators = outcome.operators.as_ref().unwrap_or(operators);
            let made = apply_operator_compose(
                systems,
                translate.as_ref(),
                *require_match,
                per_system,
                merged_renames,
                index_sets,
                operators,
            )?;
            let followed = placeholder::follow_merges(
                &mut outcome.expansions,
                &mut outcome.operator_models,
                &made,
                per_system,
            )?;
            compose_renames(merged_renames, made);
            compose_renames(merged_renames, followed);
            coupling_rules_applied.push(
                description
                    .clone()
                    .unwrap_or_else(|| format!("operator_compose({})", systems.join(" + "))),
            );
        }
        CouplingEntry::Couple {
            systems,
            connector,
            // Carried for round-trip only. The flattener acts on `lifting`
            // solely for `operator_compose` (the `"pointwise"` promotion in
            // `lift_pointwise_states`); on a `couple`/`variable_map` entry it
            // is emitted back unchanged, exactly as before this field was
            // typed — it used to be dropped at load, so no flattening
            // behaviour is being changed here.
            lifting: _,
            description,
        } => {
            // The connector's `from`/`to` are plain scoped-reference strings on
            // the entry, so a spelling an earlier merge deleted has to be
            // resolved here — nothing else reaches them (issue #230).
            let connector = retarget_connector(connector, merged_renames);
            apply_couple(systems, connector.as_ref(), index, per_system, independent)?;
            coupling_rules_applied.push(
                description
                    .clone()
                    .unwrap_or_else(|| format!("couple({})", systems.join(" <-> "))),
            );
        }
        CouplingEntry::VariableMap {
            from,
            to,
            transform,
            factor,
            // Round-trip only — see the note on the `Couple` arm above.
            lifting: _,
            description,
        } => {
            match transform {
                // Same by-name endpoints as the `couple` arm, and the sharper
                // half of the reach gap: a `from` naming a merged-away state
                // substitutes a DEAD name into every equation referencing the
                // mapped parameter, rather than merely failing to match
                // (issue #230). Only this arm substitutes, so only this arm
                // resolves — the expression arm's `contains` check below reads
                // the AUTHORED node, which still spells the authored `from`.
                VariableMapTransform::Named(_)
                    if from == to && factor.is_none_or(|factor| factor == 1.0) => {}
                VariableMapTransform::Named(_) => {
                    let resolved_to = resolve_renamed(to, merged_renames).to_string();
                    let source = parameter_sources.get(from);
                    let name = source.map_or(from.as_str(), |s| s.name.as_str());
                    let resolved_from = resolve_renamed(name, merged_renames);
                    let scales = source
                        .into_iter()
                        .flat_map(|s| s.scales.iter().copied())
                        .chain(*factor);
                    if !joined {
                        let replacement = scaled_name(resolved_from, scales.clone());
                        apply_variable_map(resolved_from, &resolved_to, replacement, per_system);
                    }
                    // A joined parameter has one source per state, which no
                    // consumer of a single name can be given.
                    let several = outcome.intermediates.made.contains_key(resolved_from);
                    if joined && several {
                        outcome.coupling_rewritten_names.insert(resolved_to);
                    } else if from != to {
                        let scale = scales.reduce(|a, b| a * b);
                        outcome
                            .bound_inputs
                            .insert(resolved_to.clone(), (resolved_from.to_string(), scale));
                        outcome.coupling_rewritten_names.insert(resolved_to);
                    }
                }
                // Expression transform (esm-spec §10.4): no substitution —
                // references to `to` stay intact and resolve to the observed
                // introduced in the collection phase. Validated here so a bad
                // entry fails before any rewriting: an expression transform
                // spells its own arithmetic (no `factor` slot) and MUST
                // reference the entry's `from` variable — the data-flow edge
                // the entry declares.
                VariableMapTransform::Expression(node) => {
                    if factor.is_some() {
                        return Err(FlattenError::VariableMapFactorWithExpression {
                            from: from.clone(),
                            to: to.clone(),
                        });
                    }
                    check_expression_transform(node, from, to, index, independent)?;
                }
            }
            coupling_rules_applied.push(description.clone().unwrap_or_else(|| {
                let factor_str = factor.map(|f| format!(" [factor={f}]")).unwrap_or_default();
                format!("variable_map({from} -> {to}, {transform}){factor_str}")
            }));
        }
        CouplingEntry::OperatorApply {
            operator,
            description,
        } => {
            coupling_rules_applied.push(
                description
                    .clone()
                    .unwrap_or_else(|| format!("operator_apply({operator})")),
            );
        }
        CouplingEntry::Callback {
            callback_id,
            description,
            ..
        } => {
            coupling_rules_applied.push(
                description
                    .clone()
                    .unwrap_or_else(|| format!("callback({callback_id})")),
            );
        }
        CouplingEntry::Event {
            event_type,
            name,
            description,
            ..
        } => {
            coupling_rules_applied.push(description.clone().unwrap_or_else(|| {
                format!(
                    "event({}: {})",
                    event_type,
                    name.as_deref().unwrap_or("unnamed")
                )
            }));
        }
        // `coupling_import` entries are expanded into concrete edges by
        // `flatten_with_options` before `flatten_impl` runs, so one never
        // reaches the rule-application step. Treat as a no-op for robustness.
        CouplingEntry::CouplingImport { .. } => {}
    }
    Ok(())
}

/// The variable an equation's left-hand side defines or differentiates, for
/// `operator_compose` matching (esm-libraries-spec §4.7.1 step 1): `x` for `x`
/// and `D(x, t)`, an element `x[k]` or `D(x[k], t)` of either, and either written
/// per element, `faq{k}(…)`. An algebraic constraint or an `ic` seed defines no
/// single variable, never takes part in a match, and is preserved by step 5.
pub(crate) fn compose_dependent(lhs: &Expr) -> Option<&str> {
    match lhs {
        Expr::Variable(name) => Some(name),
        Expr::Operator(node) if crate::faq::is_faq_op(&node.op) => {
            compose_dependent(node.expr.as_deref()?)
        }
        Expr::Operator(node) if matches!(node.op.as_str(), "D" | "index") => {
            compose_dependent(node.args.first()?)
        }
        _ => None,
    }
}

/// The `D` of a derivative equation's left-hand side `D(x)`, or of its per-cell
/// form `faq{k}(D(x[k]))`; `None` for any other left-hand side.
fn derivative_node(lhs: &Expr) -> Option<&ExpressionNode> {
    match lhs {
        Expr::Operator(node) if node.op == "D" => Some(node),
        Expr::Operator(node) if crate::faq::is_faq_op(&node.op) => {
            derivative_node(node.expr.as_deref()?)
        }
        _ => None,
    }
}

/// The one of A's equations at `positions`, all for the variable of `b_lhs`,
/// that B's equation is added to (esm-libraries-spec §4.7.1 step 3): the last
/// that writes the same elements in the same loops. Its position and the two
/// left-hand sides, each with its own loops.
fn sides_writing_the_same_cells(
    a_equations: &[FlatEq],
    positions: &[usize],
    b_side: Option<std::borrow::Cow<'_, Expr>>,
    shape: Option<&[String]>,
    index_sets: &IndexMap<String, crate::types::IndexSet>,
    operators: &crate::operator_refs::Instances,
) -> Option<(usize, Expr, Expr)> {
    use crate::region_cover::{same_cells, with_own_loops};
    let size = |set: &str| interval_size(index_sets, set);
    let b_side = b_side?;
    positions.iter().rev().find_map(|&i| {
        let a = &a_equations[i].eq;
        let a_side = with_own_loops(&a.lhs, &a.rhs, operators)?;
        same_cells(&a_side, &b_side, shape, &size)
            .then(|| (i, a_side.into_owned(), b_side.clone().into_owned()))
    })
}

/// The left-hand side of two merged equations for `target` (esm-libraries-spec
/// §4.7.1 step 4): the derivative one if there is one, A's when both or neither
/// are. When one of them is for a whole variable that declares a shape, so is the
/// merged one, `D(target)` or `target`: the other covers the same elements.
fn merged_lhs(a_lhs: Expr, b_lhs: Expr, target: &str, shaped: bool) -> Expr {
    use crate::region_cover::writes_whole_variable;
    let whole = shaped && (writes_whole_variable(&a_lhs) || writes_whole_variable(&b_lhs));
    let lhs = if derivative_node(&a_lhs).is_none() && derivative_node(&b_lhs).is_some() {
        b_lhs
    } else {
        a_lhs
    };
    if !whole {
        return lhs;
    }
    let target = Expr::Variable(target.to_string());
    match derivative_node(&lhs) {
        Some(derivative) => Expr::operator(ExpressionNode {
            args: vec![target],
            ..derivative.clone()
        }),
        None => target,
    }
}

/// The shape a component declares for `name`, when it declares one.
fn declared_shape(per_system: &[SystemBlock], name: &str) -> Option<Vec<String>> {
    per_system
        .iter()
        .find_map(|block| {
            [&block.state_vars, &block.observed_vars, &block.parameters]
                .into_iter()
                .find_map(|table| table.get(name))
        })?
        .shape
        .clone()
        .filter(|shape| !shape.is_empty())
}

/// Normalize an `operator_compose` `translate` map, **INVERTED** for matching
/// (esm-libraries-spec §4.7.1 step 2, esm-spec §10.2).
///
/// The authored direction is normative and is NOT symmetric: for
/// `"systems": [A, B]` every KEY names a variable of `A` and every VALUE names
/// a variable of `B`. Step 3 walks *B's* equations, so the matching loop needs
/// the map the other way round; this returns the inverse
/// `{b_name: (a_name, factor)}`.
///
/// Indexing the authored (A-keyed) map by B's dependent variable is the bug
/// this function exists to prevent — a correctly spelled `translate` map then
/// matches nothing at all and the whole coupling entry is a silent no-op.
///
/// A value is either a plain string (`"B.O3"`) or an object carrying the target
/// and an optional conversion factor (`{"var": "B.O3", "factor": 1e-9}`), the
/// schema's `TranslateTarget`. Anything else is ignored.
fn build_translate_map(
    translate: Option<&serde_json::Value>,
    a_system: &str,
    b_system: &str,
) -> HashMap<String, (String, f64)> {
    let mut out: HashMap<String, (String, f64)> = HashMap::new();
    let Some(obj) = translate.and_then(|v| v.as_object()) else {
        return out;
    };
    for (a_name, value) in obj {
        let a_q = qualify_translate_endpoint(a_name, a_system);
        match value {
            serde_json::Value::String(b_name) => {
                out.insert(qualify_translate_endpoint(b_name, b_system), (a_q, 1.0));
            }
            serde_json::Value::Object(spec) => {
                let b_name = spec.get("var").and_then(|v| v.as_str());
                let factor = spec.get("factor").and_then(|f| f.as_f64()).unwrap_or(1.0);
                if let Some(b_name) = b_name {
                    out.insert(qualify_translate_endpoint(b_name, b_system), (a_q, factor));
                }
            }
            _ => {}
        }
    }
    out
}

/// Put one `translate` endpoint into the NAMESPACED form the matcher uses
/// (esm-libraries-spec §4.7.1 step 2, esm-spec §10.2).
///
/// `translate` endpoints are authored in either form — bare (`"O3"`) or fully
/// scoped (`"ChemistrySystem.O3"`) — and §10.2 admits both, but matching runs
/// against the namespaced dependent variable of a flattened equation. An
/// endpoint left bare can therefore never match, which is why a correctly
/// spelled bare map was a silent no-op: the lookup missed, and the bare-name
/// fallback then searched A for B's short name and missed too.
///
/// A bare endpoint is qualified with the system it belongs to under §10.2's
/// direction rule — a KEY against `systems[0]`, a VALUE against `systems[1]`.
/// An endpoint that already carries a dot is left ALONE: it is either already
/// namespaced or names a subsystem path, and re-prefixing it would break it.
///
/// Only the BARE `_var` is exempt: it is a GLOBAL sentinel (esm-spec §6.4),
/// never namespaced. The placeholder spellings of a translate VALUE are exactly
/// `_var` and `B._var`, with `B` the edge's `systems[1]`; a dotted name is left
/// alone anyway, so `B._var` needs no case of its own. Any other `X._var` is an
/// ordinary name, which names nothing because `_var` is reserved, so it matches
/// nothing. `B._var` stays harmless (§10.2's redundancy invariant) because
/// placeholder expansion runs first (esm-libraries-spec §4.7.1) and turns that
/// equation into a DIRECT match, which takes precedence over this map.
pub(crate) fn qualify_translate_endpoint(name: &str, system: &str) -> String {
    if name.is_empty() || name == VAR_PLACEHOLDER || name.contains('.') || system.is_empty() {
        return name.to_string();
    }
    format!("{system}.{name}")
}

/// The places of the two different systems an `operator_compose` entry names;
/// `None` when it names no such pair.
fn composed_pair(systems: &[String], per_system: &[SystemBlock]) -> Option<(usize, usize)> {
    let place = |name: &String| per_system.iter().position(|b| b.name == *name);
    let (a, b) = (place(systems.first()?)?, place(systems.get(1)?)?);
    (a != b).then_some((a, b))
}

/// Every unknown of each component of `file` as its author wrote it, before any
/// coupling, in declaration order, and whether it is an ODE state: an equation
/// differentiates it, or it is a species that no equation determines.
pub(crate) fn component_unknowns(
    file: &EsmFile,
) -> Result<IndexMap<String, Vec<(String, bool)>>, FlattenError> {
    let (_, blocks) = collect_component_systems(file, &crate::flatten_refs::prepare(file))?;
    let mut derived = HashSet::new();
    let mut determined = HashSet::new();
    for FlatEq { eq, .. } in blocks.iter().flat_map(|block| &block.equations) {
        use crate::classification::{LhsFormRef, lhs_form_ref};
        if let LhsFormRef::Derivative(name) = lhs_form_ref(&eq.lhs) {
            derived.insert(name.to_string());
        } else if let Some(name) = compose_dependent(&eq.lhs) {
            determined.insert(name.to_string());
        } else if extract_ic_target(&eq.lhs).is_none() {
            // An algebraic constraint determines what it reads.
            for side in [&eq.lhs, &eq.rhs] {
                let side = serde_json::to_value(side).expect("an expression is JSON");
                crate::lift_over::names_in(&side, &mut determined);
            }
        }
    }
    let state = |block: &SystemBlock, name: &String| {
        derived.contains(name) || block.state_vars.contains_key(name) && !determined.contains(name)
    };
    Ok(blocks
        .iter()
        .map(|block| {
            let unknowns = block.declared_unknowns.iter();
            let unknowns = unknowns.map(|name| (name.clone(), state(block, name)));
            (block.name.clone(), unknowns.collect())
        })
        .collect())
}

/// Apply an `operator_compose` rule (esm-libraries-spec §4.7.1, all five
/// steps): merge system B's equations into system A by matching dependent
/// variables and summing right-hand sides.
///
/// For `"systems": [A, B]`, A is `systems[0]` and B is `systems[1]`. The five
/// steps run in order:
///
/// 1. **Extract dependent variables** — [`compose_dependent`].
/// 2. **Apply translations** — [`build_translate_map`] builds the INVERSE
///    (B → A) map the matching loop needs.
/// 3. **Match equations**, in the spec's precedence order: DIRECT first, then
///    TRANSLATION, then the bare-name fallback. Placeholder expansion
///    ([`placeholder::expand_entry`]) has already run, so an expanded
///    equation carries A's own variable name and is a DIRECT match.
///    Direct-first is load-bearing rather than cosmetic: consulting
///    `translate` first would let an A-keyed map hit spuriously on that
///    rewritten name and redirect the match to a target that does not exist,
///    turning a working composition into an over-determination error (§10.2's
///    redundancy invariant).
/// 4. **Combine matched equations** — A keeps its LHS, and the RHS becomes
///    `rhs_A + factor * rhs_B`. On a TRANSLATION match only, B's dependent
///    variable is rewritten to A's target throughout `rhs_B` first: a
///    `translate` pair names two spellings of the SAME quantity, and leaving
///    `rhs_B` in B's spelling would strand that variable as an unknown nothing
///    defines, because its own defining equation was just consumed. B's other
///    variables — its parameters, its observeds — keep their names. On a
///    direct or placeholder match the two names are already equal, so the
///    rewrite is the identity.
/// 5. **Preserve unmatched equations** — a B equation with no A counterpart
///    stays in B's block, in place and unchanged, and is REPORTED: an entry that
///    merges nothing at all, or only some of what B authored, prints
///    `operator_compose_no_merge` / `operator_compose_partial_merge`, and fails
///    outright when the entry declares `require_match`. Preserving an unmatched
///    equation quietly is what made "merged everything" and "merged nothing" the
///    same observable outcome.
///
/// This function previously merged only equations whose dependent variable was
/// byte-identical across two blocks. Because flattening namespaces every
/// variable (`A.O3` vs `B.O3`), that can essentially never happen, so it was a
/// total no-op: neither placeholder expansion nor `translate` was implemented
/// at all, and `translate` was destructured away unread.
fn apply_operator_compose(
    systems: &[String],
    translate: Option<&serde_json::Value>,
    require_match: Option<bool>,
    per_system: &mut [SystemBlock],
    renames: &IndexMap<String, String>,
    index_sets: &IndexMap<String, crate::types::IndexSet>,
    operators: &crate::operator_refs::Instances,
) -> Result<IndexMap<String, String>, FlattenError> {
    let Some((a_idx, b_idx)) = composed_pair(systems, per_system) else {
        return Ok(IndexMap::new());
    };

    // Step 2: the INVERSE (B -> A) translation map, both endpoints put into
    // NAMESPACED form first (`qualify_translate_endpoint`) — matching runs
    // against a flattened equation's namespaced dependent variable, so a bare
    // endpoint that is not qualified here can never match.
    // Both endpoints are rewritten off names an earlier merge in this document
    // already deleted: an earlier entry may have consumed either the A-side or
    // the B-side spelling this one names (issue #230).
    let translate: HashMap<String, (String, f64)> =
        build_translate_map(translate, &systems[0], &systems[1])
            .into_iter()
            .map(|(b_name, (a_name, factor))| {
                (
                    resolve_renamed(&b_name, renames).to_string(),
                    (resolve_renamed(&a_name, renames).to_string(), factor),
                )
            })
            .collect();

    // Step 1: A's equations, indexed by dependent variable. A variable written
    // region by region has several.
    let mut a_index: IndexMap<String, Vec<usize>> = IndexMap::new();
    for (i, FlatEq { eq, .. }) in per_system[a_idx].equations.iter().enumerate() {
        if let Some(dep) = compose_dependent(&eq.lhs)
            && !per_system[a_idx].intermediates.contains(dep)
        {
            a_index.entry(dep.to_string()).or_default().push(i);
        }
    }
    // Whole or unresolved sides need the full same_cells search.
    use crate::region_cover::{Region, lhs_region, with_own_loops};
    let size = |set: &str| interval_size(index_sets, set);
    let mut by_region = HashMap::new();
    'variable: for (dep, positions) in &a_index {
        if positions.len() < 2 {
            continue;
        }
        let mut buckets = HashMap::new();
        for &i in positions {
            let eq = &per_system[a_idx].equations[i].eq;
            let Some(lhs) = with_own_loops(&eq.lhs, &eq.rhs, operators) else {
                continue 'variable;
            };
            let Region::Box(region) = lhs_region(&lhs, &size) else {
                continue 'variable;
            };
            buckets.entry(region).or_insert_with(Vec::new).push(i);
        }
        by_region.insert(dep, buckets);
    }

    let b_equations = std::mem::take(&mut per_system[b_idx].equations);
    let mut surviving: Vec<FlatEq> = Vec::new();
    // `b_dep -> target_dep` for every match that RENAMED the dependent variable
    // (step 4's "the merged-away name does not survive"). Insertion-ordered so
    // the prune below is deterministic.
    let mut merged_away: IndexMap<String, String> = IndexMap::new();
    // Positions in A's equation vector this entry merged INTO, for the
    // reattribution below. Collected rather than acted on in place because
    // `a_index` indexes that vector POSITIONALLY and stays live until the last
    // B equation has been matched — relocating an equation mid-loop would
    // invalidate it.
    let mut merged_positions: HashSet<usize> = HashSet::new();
    // The subset of `merged_away` the BARE-NAME fallback produced. Its surviving
    // spelling is settled by ownership below, not by which side was `systems[0]`.
    let mut bare_matches: IndexMap<String, String> = IndexMap::new();
    // Step 5's merge tally: how many equations the operator side authored that
    // COULD match (one with no extractable dependent variable is not a
    // contribution and is exempt by construction), and which of them did not.
    let mut authored = 0_usize;
    let mut unmatched: Vec<String> = Vec::new();
    for b_fe in b_equations {
        let Some(b_dep) = compose_dependent(&b_fe.eq.lhs).map(str::to_string) else {
            surviving.push(b_fe);
            continue;
        };
        // An instance of an intermediate is not matched, counted or reported
        // (esm-spec §6.4).
        if per_system[b_idx].intermediates.contains(&b_dep) {
            surviving.push(b_fe);
            continue;
        }
        authored += 1;

        // Step 3, in precedence order: direct, then translation, then the
        // bare-name fallback.
        let mut target = b_dep.clone();
        let mut factor = 1.0_f64;
        let mut is_bare_match = false;
        if a_index.contains_key(&b_dep) {
            // Direct match: `target` is already right.
        } else if let Some((a_name, f)) = translate.get(&b_dep) {
            target = a_name.clone();
            factor = *f;
        } else {
            let short = b_dep.split_once('.').map(|(_, s)| s).unwrap_or(&b_dep);
            let suffix = format!(".{short}");
            if let Some(hit) = a_index.keys().find(|k| k.ends_with(&suffix)) {
                target = hit.clone();
                is_bare_match = true;
            }
        }

        // Step 5: no counterpart in A, so the equation stays in B untouched.
        let Some(positions) = a_index.get(&target) else {
            unmatched.push(b_dep);
            surviving.push(b_fe);
            continue;
        };

        // Step 3, "Per-cell equations": the equation of A that writes the same
        // elements in the same loops.
        let subs: HashMap<String, Expr> =
            std::iter::once((b_dep.clone(), Expr::Variable(target.clone()))).collect();
        let b_lhs = crate::substitute::substitute(&b_fe.eq.lhs, &subs);
        let b_side = with_own_loops(&b_lhs, &b_fe.eq.rhs, operators);
        let mut positions = positions.as_slice();
        if let (Some(buckets), Some(side)) = (by_region.get(&target), &b_side)
            && let Region::Box(region) = lhs_region(side, &size)
        {
            positions = buckets.get(&region).map_or(&[], Vec::as_slice);
        }
        let shape = declared_shape(per_system, &target);
        let Some((i, a_side, b_side)) = sides_writing_the_same_cells(
            &per_system[a_idx].equations,
            positions,
            b_side,
            shape.as_deref(),
            index_sets,
            operators,
        ) else {
            return Err(FlattenError::ConflictingDerivative {
                message: format!(
                    "operator_compose({} + {}): the equations of {} and {} for '{target}' are \
                     over different index ranges, so their right-hand sides cannot be added \
                     cell by cell (esm-libraries-spec §4.7.1). Write both over the same ranges, \
                     in the same axis order.",
                    systems[0], systems[1], systems[0], systems[1]
                ),
                species: vec![target],
            });
        };

        // Step 4. B's dependent variable is rewritten to A's target throughout
        // `rhs_B`. On a direct or placeholder match the two names are already
        // equal, so this is the identity and no renaming happens; it bites on a
        // TRANSLATION match (and on the bare-name fallback, which is a
        // translation by another route), where the two names are two spellings
        // of ONE quantity and B's own defining equation is being consumed right
        // here — leaving `rhs_B` in B's spelling would strand that variable as
        // an unknown nothing defines. ONLY the dependent variable moves; B's
        // parameters and observeds keep their names.
        //
        // B's contributions are APPENDED to A's, in order, origins unchanged
        // (esm-libraries-spec §4.7.5). A `translate` factor scales B's one
        // contribution; when B already carries several, they collapse into ONE
        // `factor * (b1 + b2 + …)` whose origins are the union: indivisible,
        // because distributing the factor would change the arithmetic.
        let mut b_contributions = b_fe.contributions;
        if target != b_dep {
            for c in &mut b_contributions {
                c.expr = crate::substitute::substitute(&c.expr, &subs);
            }
        }
        if factor != 1.0 {
            b_contributions = vec![Contribution {
                expr: Expr::operator(ExpressionNode {
                    op: "*".to_string(),
                    args: vec![Expr::Number(factor), fold_contributions(&b_contributions)],
                    ..Default::default()
                }),
                origins: union_origins(&b_contributions, None),
            }];
        }
        let a_fe = &mut per_system[a_idx].equations[i];
        let mut merged = std::mem::take(&mut a_fe.contributions);
        merged.extend(b_contributions);
        a_fe.set_contributions(merged);
        // Step 4: "the final equation for variable x has the original LHS:
        // D(x, t)", spelled in A's name (which the ownership rule below may
        // still retarget).
        per_system[a_idx].equations[i].eq.lhs =
            merged_lhs(a_side, b_side, &target, shape.is_some());
        merged_positions.insert(i);
        if target != b_dep {
            if is_bare_match {
                bare_matches.insert(b_dep.clone(), target.clone());
            }
            merged_away.insert(b_dep, target);
        }
    }
    per_system[b_idx].equations = surviving;

    report_operator_compose_merge(
        &systems[0],
        &systems[1],
        require_match,
        authored,
        &unmatched,
    )?;

    // §4.7.1 step 3, the bare-name fallback's OWNERSHIP rule. A bare-name match
    // asserts that A's `x` and B's `x` are one state under two spellings; the
    // surviving spelling is the OWNER's, not `systems[0]`'s, so that flipping
    // the entry's argument order cannot change which state name — and therefore
    // which INITIAL CONDITION — comes out the far side.
    let mut inverted: IndexMap<String, String> = IndexMap::new();
    for (b_dep, target) in &bare_matches {
        if bare_name_owner(per_system, &systems[0], &systems[1], b_dep, target)? == *b_dep {
            inverted.insert(target.clone(), b_dep.clone());
            merged_away.shift_remove(b_dep);
        }
    }
    if !inverted.is_empty() {
        // Retarget BEFORE the reattribution: the reattribution reads each merged
        // equation's dependent variable to decide whose block it belongs in, and
        // after this rewrite that variable is the owner's spelling. Running it
        // first would file the merged tendency under the name that just went away.
        retarget_merged_names(per_system, &inverted);
        for gone in inverted.keys() {
            let owner = gone.split_once('.').map(|(head, _)| head).unwrap_or(gone);
            if let Some(block) = per_system.iter_mut().find(|b| b.name == owner) {
                block.state_vars.shift_remove(gone);
                block.observed_vars.shift_remove(gone);
            }
        }
    }

    reattribute_merged_equations(a_idx, &merged_positions, per_system);

    // Step 4, second half: a RENAMING match — a translation match, or the
    // bare-name fallback, which is a name-based translation — has just consumed
    // B's defining equation for `b_dep`, so B's declaration of that name is left
    // constraining nothing. An unknown with no defining equation classifies as
    // ALGEBRAIC (esm-spec §6.3.1), so keeping it would hand the solver a state
    // with no constraint — a structurally singular system, which is exactly what
    // the rhs rewrite above exists to prevent; this prune is its other half.
    //
    // §10.2 says a `translate` pair names ONE physical quantity under two
    // spellings, so only A's spelling survives: every remaining reference is
    // retargeted at it FIRST, then the stranded declaration is dropped. The
    // retarget is DOCUMENT-WIDE, not B-local — a third system is free to
    // reference `B.x` by its scoped name, and pruning the declaration while
    // leaving that reference dangling would trade one broken system for another.
    if !merged_away.is_empty() {
        retarget_merged_names(per_system, &merged_away);
        for gone in merged_away.keys() {
            per_system[b_idx].state_vars.shift_remove(gone);
            per_system[b_idx].observed_vars.shift_remove(gone);
        }
    }

    // Everything this entry deleted, in one map, for the caller's running
    // document-wide rename (issue #230). `inverted` rides along because it is
    // the same operation pointed the other way — the loser of an ownership
    // decision is merged away exactly like the loser of a translation match.
    merged_away.extend(inverted);
    Ok(merged_away)
}

thread_local! {
    /// Active sink for [`capture_coupling_diagnostics`]. `None` — the default —
    /// means the warnings go to stderr, which is what a caller sees.
    static COUPLING_DIAGNOSTIC_SINK: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `f`, collecting the WARNING-level coupling diagnostics it emits instead
/// of printing them, and return them alongside its result.
///
/// The side-effect-free counterpart of the stderr stream, in the shape
/// [`crate::pushdown_rewrite::pushdown_diagnostics`] established for the
/// projection-pushdown residuals. It exists because a diagnostic nothing can
/// assert on is a diagnostic that rots: the shared
/// `tests/conformance/operator_compose_merge/` corpus compares diagnostic
/// OUTCOMES, and without this the Rust adapter could check the `require_match`
/// refusals but not the warnings they were promoted from.
///
/// The sink is thread-local, so concurrent test threads do not capture each
/// other's findings, and it is restored on the way out even if `f` returns an
/// error (`f` is not unwind-safe by contract — a panic inside it leaves the sink
/// installed for that thread, which only affects a thread that is already
/// unwinding).
pub fn capture_coupling_diagnostics<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    COUPLING_DIAGNOSTIC_SINK.with(|sink| *sink.borrow_mut() = Some(Vec::new()));
    let out = f();
    let collected =
        COUPLING_DIAGNOSTIC_SINK.with(|sink| sink.borrow_mut().take().unwrap_or_default());
    (out, collected)
}

/// Run `f` with its coupling warnings dropped, whatever sink is active: a trial
/// run reports nothing the run itself will report again.
fn without_coupling_warnings<T>(f: impl FnOnce() -> T) -> T {
    let outer = COUPLING_DIAGNOSTIC_SINK.with(|sink| sink.replace(Some(Vec::new())));
    let out = f();
    COUPLING_DIAGNOSTIC_SINK.with(|sink| sink.replace(outer));
    out
}

/// Emit one coupling warning: into the active capture sink if there is one,
/// otherwise to stderr with the `warning: ` prefix `pushdown_rewrite` uses.
fn emit_coupling_warning(message: String) {
    let captured = COUPLING_DIAGNOSTIC_SINK.with(|sink| {
        if let Some(buf) = sink.borrow_mut().as_mut() {
            buf.push(message.clone());
            true
        } else {
            false
        }
    });
    if !captured {
        eprintln!("warning: {message}");
    }
}

/// Is `dep` a STATE variable of the (partly flattened) blocks?
///
/// A state is the thing that carries an initial condition, which is the whole of
/// what a bare-name match decides between. An observed carries none.
fn is_state_var(per_system: &[SystemBlock], dep: &str) -> bool {
    let root = dep.split_once('.').map(|(h, _)| h).unwrap_or(dep);
    per_system
        .iter()
        .find(|b| b.name == root)
        .is_some_and(|b| b.state_vars.contains_key(dep) && !b.observed_vars.contains_key(dep))
}

/// Which spelling owns the quantity a bare-name match unified?
/// (esm-libraries-spec §4.7.1 step 3.)
///
/// A DIRECT match needs no decision (the two names are equal) and a `translate`
/// match is the author naming the surviving spelling explicitly. The BARE-NAME
/// fallback is the one that has to choose, and choosing `systems[0]` — what this
/// binding did before — makes an `operator_compose` entry mean different things
/// in its two argument orders: flipping `systems` silently swapped which state
/// name, and which INITIAL CONDITION, came out the far side.
///
/// Ownership follows the variable's own namespace, the direction step 4's
/// merged-equation reattribution already reaches in. The merge deletes one of
/// the two names, so the question is which of them the flattened system keeps:
///
/// * **Both are STATES** — each carries its own initial condition, and nothing
///   in the document says which one the merged tendency should integrate from.
///   Refused, because deciding it here is exactly the silent choice issue #195
///   is about. The author says what they mean with `translate`, which names the
///   surviving spelling outright, or with `require_match`.
/// * **Exactly one is a state** — the other carries no initial condition, so
///   there is nothing to lose by renaming onto the state. That one is the owner,
///   in either argument order.
/// * **Neither is** — no initial condition is at stake either way; the incumbent
///   (`systems[0]`'s spelling) stands, as before.
fn bare_name_owner(
    per_system: &[SystemBlock],
    a: &str,
    b: &str,
    b_dep: &str,
    target: &str,
) -> Result<String, FlattenError> {
    let b_state = is_state_var(per_system, b_dep);
    let a_state = is_state_var(per_system, target);
    if b_state && a_state {
        return Err(FlattenError::OperatorComposeAmbiguousBareName {
            a: a.to_string(),
            b: b.to_string(),
            b_dep: b_dep.to_string(),
            target: target.to_string(),
        });
    }
    Ok(if b_state {
        b_dep.to_string()
    } else {
        target.to_string()
    })
}

/// Report an `operator_compose` entry that merged nothing, or only some of what
/// the operator side authored (esm-libraries-spec §4.7.1 step 5).
///
/// Preserving an unmatched equation is correct — an operator system may
/// legitimately contribute states of its own — but preserving it SILENTLY leaves
/// "merged everything" and "merged nothing" indistinguishable, and both wrong
/// outcomes reachable from a document that is spec-valid and loads clean.
///
/// `require_match` is TRI-STATE, and the three states are three different things
/// an author can mean:
///
/// | `require_match` | zero merged                       | some but not all      |
/// |:----------------|:----------------------------------|:----------------------|
/// | `None`          | `operator_compose_no_merge` ERROR | partial-merge warning |
/// | `Some(true)`    | `operator_compose_require_match_unmatched` ERROR (both) ||
/// | `Some(false)`   | permitted, silently               | permitted, silently   |
///
/// ZERO merged is an error by default because such an entry is indistinguishable
/// from an entry that is not there. PARTIAL stays a warning because an operator
/// may legitimately contribute states of its own alongside the ones it does
/// merge, and the format cannot tell the two apart.
///
/// `require_match: false` is the explicit opt-out — the author declaring a
/// standalone-contributing operator. It is a DECLARATION, not a default: an
/// absent flag means "I have not said", which is why it is the case that errors.
///
/// The warning goes through [`emit_coupling_warning`] — stderr, the same channel
/// `pushdown_rewrite`'s residual diagnostics use, or the active
/// [`capture_coupling_diagnostics`] sink; the two refusals are real errors and
/// are returned.
fn report_operator_compose_merge(
    a: &str,
    b: &str,
    require_match: Option<bool>,
    authored: usize,
    unmatched: &[String],
) -> Result<(), FlattenError> {
    if authored == 0 || unmatched.is_empty() {
        return Ok(());
    }
    // The author has declared a standalone-contributing operator. Nothing to
    // report: an unmatched equation is what they said to expect.
    if require_match == Some(false) {
        return Ok(());
    }
    let merged = authored - unmatched.len();
    let names = unmatched.join(", ");
    if require_match == Some(true) {
        return Err(FlattenError::OperatorComposeRequireMatchUnmatched {
            a: a.to_string(),
            b: b.to_string(),
            merged,
            authored,
            unmatched: names,
        });
    }
    if merged == 0 {
        return Err(FlattenError::OperatorComposeNoMerge {
            a: a.to_string(),
            b: b.to_string(),
            authored,
            unmatched: names,
        });
    }
    emit_coupling_warning(format!(
        "operator_compose_partial_merge: operator_compose({a} + {b}) merged {merged} of \
         {authored} equations '{b}' authored; unmatched dependent variable(s): {names}. The \
         unmatched equations are preserved unchanged (esm-libraries-spec §4.7.1 step 5), so they \
         integrate DECOUPLED from '{a}'. Set `require_match: true` if they were meant to be \
         contributions, or `require_match: false` if they were not."
    ));
    Ok(())
}

/// Move each freshly merged equation into its dependent variable's block.
///
/// A composed tendency is no longer any single author's contribution, so
/// esm-libraries-spec §4.7.1 step 4 attributes it to the system that OWNS its
/// dependent variable rather than to the `systems[0]` that happened to carry
/// the surviving equation. Where A already IS that system — the ordinary
/// `["Chemistry", "Advection"]` spelling, and every fixture in the shared tree
/// before this one — the move is the identity and nothing changes.
///
/// Where it is NOT the identity is a document that CHAINS compose entries over
/// one state with the OPERATOR as A:
///
/// ```json
/// {"type": "operator_compose", "systems": ["Sink", "Chem"]}
/// {"type": "operator_compose", "systems": ["Src",  "Chem"]}
/// {"type": "operator_compose", "systems": ["Chem", "Adv"], "lifting": "pointwise"}
/// ```
///
/// with `Sink` and `Src` authoring `D(Chem.X, t) = …` directly. §4.7.1 permits
/// it and `reseact.esm` is built on it (deposition, then emission, then the
/// transport lift). Entry 1 consumes Chem's own equation and leaves the sum in
/// the `Sink` block; entry 2 then walks the `Src` and `Chem` blocks and cannot
/// see it. Both the composed tendency and Src's un-merged contribution survive
/// to assembly, which reports two systems defining `Chem.O3` — loud rather than
/// corrupt, but the document is spec-valid and must flatten. Relocating the
/// merge to the `Chem` block is what puts it back where the next entry looks for
/// it, in either role.
///
/// The per-system block is this binding's analogue of the reference
/// implementation's per-equation owner (Julia `coupling_apply.jl`, the
/// `new_owners[j] = _component_root(dep)` line): which block an equation sits in
/// is its SLOT OWNER, which decides what a later entry can see. It is not
/// provenance — who authored each summand travels in the equation's contribution
/// list, which moves with it (esm-libraries-spec §4.7.5).
///
/// POSITION. §4.7.5 step 4 makes document order normative, and a relocated
/// equation is APPENDED to the owner's block rather than inserted at the slot of
/// the B equation it consumed. Appending is what reproduces the reference order:
/// each merge trails the ones before it, so a species whose chain ends at a
/// later entry ends up after one whose chain ended earlier — `Chem.NO` (last
/// merged by entry 1) ahead of `Chem.O3` (last merged by entry 2) in the
/// document above. Inserting at the consumed equation's slot instead would
/// freeze both at Chem's original declaration order and disagree with every
/// other binding.
///
/// An equation whose dependent variable names no block of this document stays
/// where it is; there is nowhere to move it to.
fn reattribute_merged_equations(
    a_idx: usize,
    merged_positions: &HashSet<usize>,
    per_system: &mut [SystemBlock],
) {
    if merged_positions.is_empty() {
        return;
    }
    let a_name = per_system[a_idx].name.clone();
    let mut kept: Vec<FlatEq> = Vec::new();
    let mut moved: Vec<(String, FlatEq)> = Vec::new();
    let mut differentiated: Vec<(String, String)> = Vec::new();
    for (i, eq) in std::mem::take(&mut per_system[a_idx].equations)
        .into_iter()
        .enumerate()
    {
        let owner = if merged_positions.contains(&i) {
            compose_dependent(&eq.eq.lhs).map(|dep| {
                let root = dep.split_once('.').map_or(dep, |(root, _)| root);
                if derivative_node(&eq.eq.lhs).is_some() {
                    differentiated.push((root.to_string(), dep.to_string()));
                }
                root.to_string()
            })
        } else {
            None
        };
        match owner {
            Some(owner) if owner != a_name && per_system.iter().any(|blk| blk.name == owner) => {
                moved.push((owner, eq));
            }
            _ => kept.push(eq),
        }
    }
    per_system[a_idx].equations = kept;
    for (owner, eq) in moved {
        if let Some(blk) = per_system.iter_mut().find(|blk| blk.name == owner) {
            blk.equations.push(eq);
        }
    }
    for (owner, dep) in differentiated {
        if let Some(blk) = per_system.iter_mut().find(|blk| blk.name == owner) {
            blk.make_state(&dep);
        }
    }
}

/// Rewrite every reference to a merged-away dependent variable, EVERYWHERE
/// (esm-libraries-spec §4.7.1 step 4).
///
/// Applied after an `operator_compose` renaming match folds `B.x` into `A.y`:
/// the two spellings named one quantity, only `A.y` still exists, so every
/// equation side in the whole document is rewritten off the dead name. An
/// observed variable's defining expression is one of those equations (it is not
/// carried on the variable record), so this covers it too.
///
/// "Document-wide" is more than the equation pool, and the three surfaces below
/// are the rest of it (CONFORMANCE_SPEC §5.35). All three were namespaced at
/// COLLECTION — phase 1, before any coupling rule ran — so each still holds the
/// FULLY-QUALIFIED spelling this merge just deleted, and nothing downstream
/// rewrites it:
///
/// * **EVENTS.** An affect's `lhs` is a plain variable NAME, not an expression,
///   and it is exactly what a renaming merge deletes: an affect writing to an
///   unknown the flattened system does not declare is a silent wrong answer
///   rather than a refusal. A crossing condition, an affect RHS, an
///   `affect_neg`, and a discrete `condition` trigger's expression go with it.
/// * **`update` RULES.** A variable's parameter-update `when` / `expression`
///   slots are Expressions carried on the VARIABLE rather than in `equations`,
///   so no equation walk reaches them; a parameter that refreshes from `B.x`
///   would keep reading a state that no longer exists.
/// * **`join` SIDECARS.** Handled inside [`rename_join_names`] — see there.
///
/// (`field_ics` are classified out of `equations` after this runs, so they ride
/// along with the equations.)
fn retarget_merged_names(per_system: &mut [SystemBlock], renames: &IndexMap<String, String>) {
    if renames.is_empty() {
        return;
    }
    let subs: HashMap<String, Expr> = renames
        .iter()
        .map(|(from, to)| (from.clone(), Expr::Variable(to.clone())))
        .collect();
    let ren = |expr: &Expr| rename_names(expr, &subs, renames);
    for block in per_system.iter_mut() {
        for fe in block.equations.iter_mut() {
            fe.eq.lhs = ren(&fe.eq.lhs);
            fe.map_contributions(&ren);
        }
        for var in block
            .state_vars
            .values_mut()
            .chain(block.parameters.values_mut())
            .chain(block.observed_vars.values_mut())
        {
            var.for_each_expression_mut(&mut |expr| *expr = ren(expr));
            var.map_bound_references(&mut |expr| ren(expr));
        }
        for event in block.continuous_events.iter_mut() {
            rename_continuous_event_names(event, &subs, renames);
        }
        for event in block.discrete_events.iter_mut() {
            rename_discrete_event_names(event, &subs, renames);
        }
    }
    retarget_guesses(per_system, &ren, renames);
}

/// The guesses (esm-spec §6.2) off the names a merge deleted: each value
/// through `ren`, and each guess filed under a merged-away name re-keyed to the
/// name that survives, in its own block. A guess filed under the surviving name
/// itself, in any block, outranks one renamed onto it. Mirrors the Julia
/// reference `_map_guesses`.
fn retarget_guesses(
    per_system: &mut [SystemBlock],
    ren: &dyn Fn(&Expr) -> Expr,
    renames: &IndexMap<String, String>,
) {
    let mut moved: Vec<(usize, String, Expr)> = Vec::new();
    for (b, block) in per_system.iter_mut().enumerate() {
        if block.guesses.is_empty() {
            continue;
        }
        let mut kept = IndexMap::with_capacity(block.guesses.len());
        for (name, g) in std::mem::take(&mut block.guesses) {
            let g = ren(&g);
            match renames.get(&name) {
                Some(survivor) => moved.push((b, survivor.clone(), g)),
                None => {
                    kept.insert(name, g);
                }
            }
        }
        block.guesses = kept;
    }
    for (b, survivor, g) in moved {
        if per_system
            .iter()
            .any(|blk| blk.guesses.contains_key(&survivor))
        {
            continue;
        }
        per_system[b].guesses.insert(survivor, g);
    }
}

/// [`crate::substitute::substitute`], extended to a `join`'s plain strings.
///
/// The walker every merged-away retarget uses. `substitute` itself is left
/// alone: it is the general binding-substitution primitive, and a `join` string
/// cannot hold the arbitrary EXPRESSION a binding may supply. Mirrors Python
/// `flatten.py::rename_names`.
fn rename_names(
    expr: &Expr,
    subs: &HashMap<String, Expr>,
    renames: &IndexMap<String, String>,
) -> Expr {
    rename_join_names(&crate::substitute::substitute(expr, subs), renames)
}

/// One event's affect list, off the names a merge deleted.
///
/// Deliberately NOT [`crate::substitute::substitute_in_continuous_event`]: that
/// one maps EXPRESSIONS, and an affect's `lhs` is a plain variable NAME string.
/// The `lhs` is precisely what a renaming merge deletes.
fn rename_affect_names(
    affects: &mut [AffectEquation],
    subs: &HashMap<String, Expr>,
    renames: &IndexMap<String, String>,
) {
    for affect in affects {
        if let Some(survivor) = renames.get(&affect.lhs) {
            affect.lhs = survivor.clone();
        }
        affect.rhs = rename_names(&affect.rhs, subs, renames);
    }
}

/// A continuous event's conditions, affects and `affect_neg` (see
/// [`rename_affect_names`]).
fn rename_continuous_event_names(
    event: &mut ContinuousEvent,
    subs: &HashMap<String, Expr>,
    renames: &IndexMap<String, String>,
) {
    for condition in event.conditions.iter_mut() {
        *condition = rename_names(condition, subs, renames);
    }
    rename_affect_names(&mut event.affects, subs, renames);
    if let Some(neg) = event.affect_neg.as_mut() {
        rename_affect_names(neg, subs, renames);
    }
}

/// A discrete event's trigger and affects. Only a `condition` trigger carries an
/// expression; a periodic / times trigger is pure data.
fn rename_discrete_event_names(
    event: &mut DiscreteEvent,
    subs: &HashMap<String, Expr>,
    renames: &IndexMap<String, String>,
) {
    if let DiscreteEventTrigger::Condition { expression } = &mut event.trigger {
        *expression = rename_names(expression, subs, renames);
    }
    if let Some(affects) = event.affects.as_mut() {
        rename_affect_names(affects, subs, renames);
    }
}

fn sum_exprs(a: Expr, b: Expr) -> Expr {
    Expr::operator(ExpressionNode {
        op: "+".to_string(),
        args: vec![a, b],
        wrt: None,
        dim: None,
        ..Default::default()
    })
}

/// Apply a `couple` rule by injecting the connector equations (if any) into
/// a synthetic system block. The connector is an opaque JSON value in the
/// Rust type model — we look for an `equations` array of `{lhs, rhs}`
/// pairs, each of which may be a JSON-encoded [`Expr`].
///
/// Every expression a connector writes is authored by the entry, so its
/// contribution carries `{"coupling": index}` (esm-libraries-spec §4.7.5).
fn apply_couple(
    systems: &[String],
    connector: &serde_json::Value,
    index: usize,
    per_system: &mut Vec<SystemBlock>,
    independent: &str,
) -> Result<(), FlattenError> {
    let Some(eqs_json) = connector.get("equations").and_then(|e| e.as_array()) else {
        return Ok(());
    };
    let block_name = format!("couple({})", systems.join(","));
    let mut new_equations = Vec::new();
    let mut targets = None;
    for (eq_idx, eq_val) in eqs_json.iter().enumerate() {
        // esm-spec §10.3: a connector `expression` names what it reads the way
        // a variable_map transform does (§10.4); a bare name would reach the
        // flattened system naming nothing.
        let expression = eq_val.get("expression").map(Expr::deserialize);
        if let Some(Ok(expr)) = &expression
            && let Some(name) = unscoped_coupling_names(expr, independent)
                .into_iter()
                .next()
        {
            return Err(FlattenError::ConnectorExpressionUnscopedReference {
                systems: systems.join(","),
                name,
                pointer: format!("/coupling/{index}/connector/equations/{eq_idx}/expression"),
            });
        }
        // esm-spec §4.7.2 gives a connector equation TWO spellings, and a
        // document may mix them:
        //
        //   * EXPLICIT — `{lhs, rhs}` — a new equation of its own, collected
        //     into a synthetic `couple(...)` block below;
        //   * INJECTED — `{from, to, transform, expression}` — a source/sink
        //     TERM folded into the equation that already defines `to`.
        //
        // Only the explicit form was implemented, so every fixture using the
        // injected one hard-failed with `MalformedConnectorEquation`. That went
        // unnoticed because the spatial-operator refusal fired first on all
        // three corpus documents that carry it.
        if eq_val.get("lhs").is_some() || eq_val.get("rhs").is_some() {
            let lhs = parse_connector_side(eq_val, "lhs", systems)?;
            let rhs = parse_connector_side(eq_val, "rhs", systems)?;
            let eq = Equation {
                comment: None,
                lhs,
                rhs,
            };
            if let Some(targets) = &mut targets {
                ConnectorTargets::index_implicit_reads(targets, &eq);
            }
            new_equations.push(FlatEq::authored(
                eq,
                TermOrigin::Coupling { coupling: index },
            ));
        } else if eq_val.get("to").is_some() {
            let targets = targets.get_or_insert_with(|| {
                let mut targets = ConnectorTargets::new(per_system, eqs_json);
                for fe in &new_equations {
                    targets.index_implicit_reads(&fe.eq);
                }
                targets
            });
            inject_connector_term(eq_val, expression, systems, index, per_system, targets)?;
        } else {
            return Err(FlattenError::MalformedConnectorEquation {
                systems: systems.join(","),
                side: "lhs".to_string(),
            });
        }
    }
    if let Some(targets) = targets {
        // A new bare definition removes its unknown from the solved-for vector.
        // Retain the other states in declaration order in one pass per block.
        // The new observed takes its declared place (§4.7.5 step 4).
        for (block, names) in targets.promoted {
            let block = &mut per_system[block];
            block
                .state_vars
                .retain(|name, _| !names.contains(name.as_str()));
            let declared = &block.declared_unknowns;
            block
                .observed_vars
                .sort_by_cached_key(|name, _| declared.get_index_of(name));
        }
    }
    if !new_equations.is_empty() {
        per_system.push(SystemBlock {
            name: block_name,
            state_vars: IndexMap::new(),
            parameters: IndexMap::new(),
            observed_vars: IndexMap::new(),
            declared_unknowns: indexmap::IndexSet::new(),
            equations: new_equations,
            guesses: IndexMap::new(),
            continuous_events: Vec::new(),
            discrete_events: Vec::new(),
            subsystem_keys: HashSet::new(),
            species: HashSet::new(),
            intermediates: HashSet::new(),
        });
    }
    Ok(())
}

/// Connector lookups use the last equation of each form and the first block
/// declaring each unknown, in document order.
#[derive(Default)]
struct ConnectorTargets<'a> {
    tendencies: HashMap<&'a str, (usize, usize)>,
    definitions: HashMap<&'a str, (usize, usize)>,
    owners: HashMap<&'a str, usize>,
    promoted: HashMap<usize, HashSet<&'a str>>,
    replacement_targets: HashSet<&'a str>,
    implicit_reads: HashSet<&'a str>,
}

impl<'a> ConnectorTargets<'a> {
    fn new(per_system: &[SystemBlock], connectors: &'a [serde_json::Value]) -> Self {
        use crate::classification::{LhsFormRef, lhs_form_ref};

        // Borrow names from the connectors so the index can outlive mutations
        // to the equation pool and need only keep entries for requested targets.
        let wanted: HashSet<&str> = connectors
            .iter()
            .filter_map(|eq| eq.get("to")?.as_str())
            .collect();
        let mut targets = Self {
            replacement_targets: connectors
                .iter()
                .filter_map(|eq| {
                    (eq.get("transform")?.as_str()? == "replacement")
                        .then(|| eq.get("to")?.as_str())
                        .flatten()
                })
                .collect(),
            ..Self::default()
        };
        for (b, block) in per_system.iter().enumerate() {
            for (i, FlatEq { eq, .. }) in block.equations.iter().enumerate() {
                let (name, index) = match lhs_form_ref(&eq.lhs) {
                    LhsFormRef::Derivative(name) => (name, &mut targets.tendencies),
                    LhsFormRef::Bare(name) => (name, &mut targets.definitions),
                    LhsFormRef::Expression => {
                        targets.index_implicit_reads(eq);
                        continue;
                    }
                };
                if let Some(&target) = wanted.get(name) {
                    index.insert(target, (b, i));
                }
            }
            for name in block.state_vars.keys().chain(block.observed_vars.keys()) {
                if let Some(&target) = wanted.get(name.as_str()) {
                    targets.owners.entry(target).or_insert(b);
                }
            }
        }
        targets
    }

    fn index_implicit_reads(&mut self, eq: &Equation) {
        let explicit = match &eq.lhs {
            Expr::Variable(_) => true,
            Expr::Operator(node) => matches!(node.op.as_str(), "D" | "ic" | "index" | "faq"),
            Expr::Number(_) | Expr::Integer(_) => false,
        };
        if self.replacement_targets.is_empty() || explicit {
            return;
        }
        for expr in [&eq.lhs, &eq.rhs] {
            for name in crate::dependency::Reads::of(expr).all() {
                if let Some(&target) = self.replacement_targets.get(name.as_str()) {
                    self.implicit_reads.insert(target);
                }
            }
        }
    }
}

/// Fold one INJECTED connector equation — `{from, to, transform, expression}`
/// (esm-spec §4.7.2) — into the flattened system.
///
/// `from` / `to` are scoped references (`A.x`) and the `expression`'s own
/// references are, by contract, already fully scoped, so nothing is namespaced
/// here — the term is used verbatim, exactly as the Python oracle uses it.
///
/// The target's TENDENCY is its LAST `D(to, t)` equation and its DEFINITION its
/// LAST equation defining it, bare or indexed, in document order (esm-spec §10.3,
/// esm-libraries-spec §4.7.2). `transform` selects what the term does:
///
/// * `additive` (also an absent, empty or unrecognised transform) appends the
///   term to the tendency's contribution list, even when a definition comes
///   later; with no tendency it is
///   [`FlattenError::CoupleAdditiveNoTendency`];
/// * `multiplicative` scales the tendency, collapsing its list and the factor
///   into one contribution; with no tendency it is
///   [`FlattenError::CoupleMultiplicativeNoTendency`];
/// * `replacement` needs an unknown (state or observed) some component declares,
///   that has no tendency and that no implicit equation mentions, else
///   [`FlattenError::CoupleReplacementNotAlgebraic`]. A definition, bare
///   or indexed (§6.3.1), becomes `to ~ term`; an unknown with no definition gains `to ~ term` in
///   the declaring component and becomes an observed.
///
/// Every check is keyed on the equations as they stand, so an equation an
/// earlier connector equation created is visible to the next one.
fn inject_connector_term<'a>(
    eq_val: &'a serde_json::Value,
    expression: Option<Result<Expr, serde_json::Error>>,
    systems: &[String],
    index: usize,
    per_system: &mut [SystemBlock],
    targets: &mut ConnectorTargets<'a>,
) -> Result<(), FlattenError> {
    let Some(target) = eq_val.get("to").and_then(|v| v.as_str()) else {
        return Ok(());
    };

    let transform = eq_val.get("transform").and_then(|v| v.as_str());
    let tendency = targets.tendencies.get(target).copied();
    let owner = targets.owners.get(target).copied();
    let refusal = match transform {
        Some("replacement")
            if tendency.is_some() || owner.is_none() || targets.implicit_reads.contains(target) =>
        {
            Some(FlattenError::CoupleReplacementNotAlgebraic {
                target: target.to_string(),
            })
        }
        Some("replacement") => None,
        Some("multiplicative") if tendency.is_none() => {
            Some(FlattenError::CoupleMultiplicativeNoTendency {
                target: target.to_string(),
            })
        }
        _ if tendency.is_none() => Some(FlattenError::CoupleAdditiveNoTendency {
            target: target.to_string(),
        }),
        _ => None,
    };
    if let Some(err) = refusal {
        return Err(err);
    }

    // The term: the declared `expression`, or a bare reference to `from` when
    // the entry carries none.
    let term = match expression {
        Some(parsed) => parsed.map_err(|_| FlattenError::MalformedConnectorEquation {
            systems: systems.join(","),
            side: "expression".to_string(),
        })?,
        None => match eq_val.get("from").and_then(|v| v.as_str()) {
            Some(from) => Expr::Variable(from.to_string()),
            None => {
                return Err(FlattenError::MalformedConnectorEquation {
                    systems: systems.join(","),
                    side: "from".to_string(),
                });
            }
        },
    };

    let authored = Contribution {
        expr: term.clone(),
        origins: vec![TermOrigin::Coupling { coupling: index }],
    };

    if transform == Some("replacement") {
        // The definition written has a bare LHS, so its target is inlined even
        // if shaped.
        let b = owner.expect("checked above");
        let owner = &mut per_system[b];
        if let Some(var) = owner.state_vars.get(target).cloned() {
            owner.observed_vars.insert(target.to_string(), var);
            targets.promoted.entry(b).or_default().insert(target);
        }
        if let Some((b, i)) = targets.definitions.get(target).copied() {
            let definition = &mut per_system[b].equations[i];
            definition.set_contributions(vec![authored]);
            definition.eq.lhs = Expr::Variable(target.to_string());
            return Ok(());
        }
        let owner = &mut per_system[b];
        targets
            .definitions
            .insert(target, (b, owner.equations.len()));
        owner.equations.push(FlatEq {
            eq: Equation {
                comment: None,
                lhs: Expr::Variable(target.to_string()),
                rhs: term,
            },
            contributions: vec![authored],
            lifted: false,
        });
        return Ok(());
    }

    let (b, i) = tendency.expect("checked above");
    let fe = &mut per_system[b].equations[i];
    let contributions = if transform == Some("multiplicative") {
        // Non-additive: the existing list and the factor collapse into one
        // indivisible contribution whose origins are the union.
        vec![Contribution {
            expr: Expr::operator(ExpressionNode {
                op: "*".to_string(),
                args: vec![fe.body().clone(), term],
                ..Default::default()
            }),
            origins: union_origins(
                &fe.contributions,
                Some(TermOrigin::Coupling { coupling: index }),
            ),
        }]
    } else {
        // `additive`, absent, or unrecognised.
        let mut list = std::mem::take(&mut fe.contributions);
        list.push(authored);
        list
    };
    fe.set_contributions(contributions);
    Ok(())
}

/// Deserialize one side (`lhs` / `rhs`) of a `couple` connector equation as an
/// [`Expr`]. An absent side or a value that does not parse is a
/// [`FlattenError::MalformedConnectorEquation`] rather than a silent drop.
fn parse_connector_side(
    eq_val: &serde_json::Value,
    side: &str,
    systems: &[String],
) -> Result<Expr, FlattenError> {
    eq_val
        .get(side)
        .cloned()
        .and_then(|v| serde_json::from_value::<Expr>(v).ok())
        .ok_or_else(|| FlattenError::MalformedConnectorEquation {
            systems: systems.join(","),
            side: side.to_string(),
        })
}

/// Apply a named `variable_map` replacement throughout the component blocks.
/// The source name is also needed for the join fields that carry plain strings.
/// `name`, scaled by each factor that is not one, from the innermost.
fn scaled_name(name: &str, scales: impl Iterator<Item = f64>) -> Expr {
    scales.filter(|factor| *factor != 1.0).fold(
        Expr::Variable(name.to_string()),
        |value, factor| {
            Expr::operator(ExpressionNode {
                op: "*".to_string(),
                args: vec![Expr::Number(factor), value],
                ..Default::default()
            })
        },
    )
}

fn apply_variable_map(from: &str, to: &str, replacement: Expr, per_system: &mut [SystemBlock]) {
    // One single-target substitution map, reused across equations, observeds,
    // AND events through the canonical `crate::substitute` traversal (which
    // preserves every array-node metadata field via `map_children`). Hand-rolled
    // walkers previously drifted — the local `substitute_var` covered equations
    // and observeds but not events, so an event condition / affect RHS
    // referencing the removed `to` parameter kept a dangling reference.
    let subs: HashMap<String, Expr> = std::iter::once((to.to_string(), replacement)).collect();
    // The same single pair in the form the join renamer takes: a `join` names
    // its key columns and overlap envelope factors as plain STRINGS, which no
    // expression substitution can reach.
    let join_renames: IndexMap<String, String> =
        std::iter::once((to.to_string(), from.to_string())).collect();
    // A substitution changes an INPUT of a term, not its author: it applies
    // inside each contribution and adds no origin (esm-libraries-spec §4.7.5).
    for block in per_system.iter_mut() {
        for fe in &mut block.equations {
            fe.eq.lhs = crate::substitute::substitute(&fe.eq.lhs, &subs);
            fe.map_contributions(|e| {
                rename_join_names(&crate::substitute::substitute(e, &subs), &join_renames)
            });
        }
        // A `variable_map` also removes the mapped parameter from the system, so
        // it must reach every remaining Expression a VARIABLE carries — the
        // trigger and value expressions of a parameter `update` — otherwise one
        // keeps a dangling reference to the now-removed parameter and evaluates
        // to NaN. (An observed unknown's defining expression is an equation from
        // esm 1.0.0, already rewritten by the loop above.)
        for var in block
            .observed_vars
            .values_mut()
            .chain(block.parameters.values_mut())
        {
            var.for_each_expression_mut(&mut |expr| {
                *expr =
                    rename_join_names(&crate::substitute::substitute(expr, &subs), &join_renames);
            });
        }
        // A bound can reference the removed parameter from ANY variable, a
        // state included, so the bounds of all three maps are rewritten.
        for var in block
            .state_vars
            .values_mut()
            .chain(block.observed_vars.values_mut())
            .chain(block.parameters.values_mut())
        {
            var.map_bound_references(&mut |expr| crate::substitute::substitute(expr, &subs));
        }
        // ...and event conditions / affect RHS (continuous + discrete), for the
        // same reason: an event whose condition or affect referenced the removed
        // `to` parameter would otherwise keep a dangling reference. The event
        // helpers rewrite conditions, affect RHS, affect_neg RHS, and the trigger
        // expression, leaving affect LHS (a bare variable name) untouched.
        for ev in &mut block.continuous_events {
            *ev = crate::substitute::substitute_in_continuous_event(ev, &subs);
        }
        for ev in &mut block.discrete_events {
            *ev = crate::substitute::substitute_in_discrete_event(ev, &subs);
        }
        // ...and the guesses (esm-spec §6.2): a model with no time derivative
        // spells one as an initialization equation (MOSAIC Kelvin's
        // `aw ~ aw0`, `aw0` the target of a `param_to_var` map), which would
        // otherwise keep reading the removed parameter.
        for g in block.guesses.values_mut() {
            *g = rename_join_names(&crate::substitute::substitute(g, &subs), &join_renames);
        }
    }
}

/// True iff any node in `expr` carries a non-empty `join`.
fn contains_join(expr: &Expr) -> bool {
    match expr {
        Expr::Operator(node) => {
            node.join.as_ref().is_some_and(|j| !j.is_empty()) || node.any_child(&mut contains_join)
        }
        _ => false,
    }
}

/// Apply a rename MAP to every plain-string name a `join` clause carries
/// (CONFORMANCE_SPEC §5.5.6), the join-side companion of the `variable_map`
/// substitution above.
///
/// `crate::substitute` walks expression CHILDREN, so it cannot see these names;
/// but they are references in the same namespaced scope as everything else
/// (that is exactly what makes them namespaceable). A `param_to_var` /
/// `conversion_factor` map REMOVES `to` from the flattened parameter registry,
/// so a join still naming it points at a variable that no longer exists and
/// materialisation dies with `join references unknown variable`. Mirrors Julia
/// `coupling_apply.jl::_rename_join_names`.
///
/// The exact case this exists for: an overlap-gated value-invention producer
/// over a coupled rectangle buffer, where `tgt_env = [ISRM.src_W, …]` while an
/// `ISRM_SR.src_W -> ISRM.src_W` map has already removed `ISRM.src_W`.
///
/// Taken as a MAP rather than a single pair, because the same hazard reaches a
/// join from two directions: a `variable_map` deleting its consumer parameter
/// (one pair, [`apply_variable_map`]) and an `operator_compose` renaming match
/// deleting a dependent variable (a whole map,
/// esm-libraries-spec §4.7.1 step 4 / CONFORMANCE_SPEC §5.35).
fn rename_join_names(expr: &Expr, renames: &IndexMap<String, String>) -> Expr {
    // Scan BEFORE the rebuild: `map_children` clones, and this runs over every
    // equation of every block for every `variable_map` entry. Almost no model
    // carries a join, and those must stay free of an extra whole-tree copy on
    // top of the substitution's. The scan is once per tree, not per node — the
    // recursion below is the unguarded `rename_join_names_in`.
    if renames.is_empty() || !contains_join(expr) {
        return expr.clone();
    }
    rename_join_names_in(expr, renames)
}

fn rename_join_names_in(expr: &Expr, renames: &IndexMap<String, String>) -> Expr {
    let Expr::Operator(node) = expr else {
        return expr.clone();
    };
    let mut out = node.map_children(&mut |c| rename_join_names_in(c, renames));
    if let Some(join) = &node.join {
        let ren = |n: &String| -> String { renames.get(n).unwrap_or(n).clone() };
        out.join = Some(join.iter().map(|c| c.map_reference_names(ren)).collect());
    }
    Expr::operator(out)
}

/// Preflight (esm-spec §4.6 / §10.4): every `variable_map` endpoint must name
/// something the collected system carries — a state, a parameter, or an
/// observed, under its FULL dot path.
///
/// This is the resolution half of the entry, and until it existed both halves
/// failed silently. `apply_variable_map` substitutes `to` -> `from` whether or
/// not either name binds, and `apply_variable_map_removals` pops `to` with
/// `shift_remove`, whose `None` was discarded — so an endpoint that resolved
/// to nothing produced a flattened system that looked exactly like one where
/// the coupling had been applied and had simply had no effect. The two failure
/// modes reported in issue #198 are both this: a target that keeps its
/// declared default, and a source that leaves every rewritten consumer reading
/// a name no table binds (NaN at run time, not a diagnostic).
///
/// No exemption for a `from` whose owner is a `data_sources` key: a data source
/// is not a coupling endpoint (esm-spec §8), so a field it serves is reached
/// through the data-fed parameter that names it in `update.from`.
///
/// Deliberately NOT checked: whether a promoting transform's `to` is a
/// PARAMETER rather than an unknown. `tests/valid/scoped_refs_coupling.esm`
/// maps `param_to_var` onto a declared unknown, and tightening that is a
/// separate question from whether the endpoint resolves at all.
fn check_variable_map_endpoints(
    file: &EsmFile,
    per_system: &[SystemBlock],
    intermediates: &placeholder::Names,
    parameters: &HashSet<String>,
) -> Result<(), FlattenError> {
    let Some(entries) = &file.coupling else {
        return Ok(());
    };
    let mut known: HashSet<&str> = intermediates.instances().map(String::as_str).collect();
    known.extend(parameters.iter().map(String::as_str));
    for block in per_system {
        known.extend(block.state_vars.keys().map(String::as_str));
        known.extend(block.observed_vars.keys().map(String::as_str));
    }
    for entry in entries {
        let CouplingEntry::VariableMap { from, to, .. } = entry else {
            continue;
        };
        for (side, endpoint) in [("from", from), ("to", to)] {
            if endpoint.is_empty() || known.contains(endpoint.as_str()) {
                continue;
            }
            return Err(FlattenError::VariableMapUnresolvedEndpoint {
                from: from.clone(),
                to: to.clone(),
                side: side.to_string(),
                endpoint: endpoint.clone(),
            });
        }
    }
    Ok(())
}

/// Preflight (esm-spec §10.4): walk every `variable_map` coupling entry whose
/// transform is the named `identity` and raise [`FlattenError::DomainUnitMismatch`]
/// when the `from` and `to` variables both carry DECLARED, non-empty, and
/// DIFFERING unit strings. Mirrors Julia's `_check_variable_map_units`
/// (coupling_apply.jl): an `identity` map asserts the two ends are the same
/// quantity, so incompatible declared units are a modeling error.
/// `param_to_var` / `conversion_factor` / expression transforms are exempt (the
/// conversion is declared, or the mapping does not imply unit equivalence at the
/// site), and a missing or empty unit on either side is the valid (unchecked)
/// case.
/// Refuse the first `operator_compose` `translate` endpoint that names no
/// variable, through the same resolver `validate` uses
/// ([`crate::coupling::unresolved_translate_endpoints`]).
fn check_translate_endpoints(file: &EsmFile) -> Result<(), FlattenError> {
    let Some(coupling) = file.coupling.as_deref() else {
        return Ok(());
    };
    let mut system_refs = None;
    for (index, entry) in coupling.iter().enumerate() {
        let CouplingEntry::OperatorCompose {
            systems,
            translate: Some(translate),
            ..
        } = entry
        else {
            continue;
        };
        let system_refs =
            system_refs.get_or_insert_with(|| crate::validate::build_system_reference_map(file));
        if let Some(reference) =
            crate::coupling::unresolved_translate_endpoints(systems, Some(translate), system_refs)
                .into_iter()
                .next()
        {
            return Err(FlattenError::UnresolvedTranslateEndpoint {
                systems: systems.join(" + "),
                index,
                reference,
            });
        }
    }
    Ok(())
}

/// The `identity` units check (esm-spec §10.4). `authored` maps each instance of
/// an operator model's intermediate onto the declared name, which carries the
/// units.
fn check_variable_map_units(
    file: &EsmFile,
    authored: &IndexMap<String, String>,
) -> Result<(), FlattenError> {
    let units =
        |name: &String| lookup_variable_units(file, authored.get(name).unwrap_or(name).as_str());
    let Some(entries) = &file.coupling else {
        return Ok(());
    };
    for entry in entries {
        let CouplingEntry::VariableMap {
            from,
            to,
            transform,
            ..
        } = entry
        else {
            continue;
        };
        if transform.as_named() != Some("identity") {
            continue;
        }
        let (Some(source_units), Some(target_units)) = (units(from), units(to)) else {
            continue;
        };
        if source_units.is_empty() || target_units.is_empty() {
            continue;
        }
        if source_units != target_units {
            return Err(FlattenError::DomainUnitMismatch {
                variable: from.clone(),
                source_units,
                target_units,
            });
        }
    }
    Ok(())
}

/// Look up a dot-qualified variable's declared units across models, subsystems,
/// and reaction systems (species + parameters). Returns `None` when the
/// variable is missing or carries no declared units. Mirrors Julia's
/// `_lookup_variable_units` (coupling_apply.jl).
pub(crate) fn lookup_variable_units(file: &EsmFile, qualified: &str) -> Option<String> {
    let (root, tail) = qualified.split_once('.')?;
    if let Some(models) = &file.models
        && let Some(model) = models.get(root)
    {
        return lookup_model_units(model, tail);
    }
    if let Some(rsystems) = &file.reaction_systems
        && let Some(rsys) = rsystems.get(root)
    {
        return lookup_rsys_units(rsys, tail);
    }
    None
}

/// Resolve a variable's declared units within a [`Model`], recursing into
/// Model subsystems for nested names like `"Inner.T"`. A present variable's
/// units are returned as-is (possibly `None`); the subsystem recursion is only
/// tried when the variable is absent from this model's own `variables`.
fn lookup_model_units(model: &Model, name: &str) -> Option<String> {
    if let Some(var) = model.variables.get(name) {
        return var.units.clone();
    }
    if let Some((head, rest)) = name.split_once('.')
        && let Some(sub_model) = model.inline_subsystem(head)
    {
        return lookup_model_units(sub_model, rest);
    }
    None
}

/// Resolve a variable's declared units within a [`ReactionSystem`] — species
/// first, then parameters, then nested subsystems — mirroring Julia's
/// `_lookup_rsys_units`.
fn lookup_rsys_units(rsys: &ReactionSystem, name: &str) -> Option<String> {
    if let Some(sp) = rsys.species.get(name) {
        return sp.units.clone();
    }
    if let Some(p) = rsys.parameters.get(name) {
        return p.units.clone();
    }
    if let Some((head, rest)) = name.split_once('.')
        && let Some(sub_rsys) = rsys.inline_subsystem(head)
    {
        return lookup_rsys_units(sub_rsys, rest);
    }
    None
}

// ============================================================================
// Scoped-reference `ic` classification (esm-spec §11.4.1)
// ============================================================================

/// If `lhs` is `ic(target)` — an `ic` operator over a single variable argument —
/// return the target state name, else `None`. `pub(crate)` so the single-model
/// array-compile path ([`crate::simulate_array::ArrayCompiled::from_model_with_arrays`])
/// classifies `ic` equations identically to this flatten pass.
pub(crate) fn extract_ic_target(lhs: &Expr) -> Option<String> {
    let Expr::Operator(node) = lhs else {
        return None;
    };
    if node.op != "ic" || node.args.len() != 1 {
        return None;
    }
    match &node.args[0] {
        Expr::Variable(v) => Some(v.clone()),
        _ => None,
    }
}

// ============================================================================
// Pointwise spatial lift of merged state ODEs (esm-spec §10.5)
// ============================================================================
//
// Reaction ODE-gen and `operator_compose` both run at the AST level and IN THAT
// ORDER (reactions → generic `D(sp)=Σ terms`, then `operator_compose` merges each
// species' reaction ODE with the spatial operator's advection contribution). What
// operator_compose does NOT do is array-ify the result: the merged
// `D(sp) = <reaction in scalar sp> + <-u·makearray(D(sp, x))>` still has a SCALAR
// `sp` while its advection `makearray` indexes `sp` per grid cell. This pass
// performs the `lifting:"pointwise"` promotion — it wraps each such merged state
// ODE in a `faq` over the grid, indexing the bare reaction species per cell
// and each operator makearray per cell, so the reaction network runs pointwise on
// the grid through the existing array evaluator. Mirrors the Julia reference
// `_apply_pointwise_lift!` (flatten.jl).

/// Collect every `makearray` node reachable from `expr`, recursing through
/// [`ExpressionNode::for_each_child`] so no expression-bearing sidecar field
/// is missed; nodes land in its contractual pre-order.
/// Every `makearray` `expr` holds, with the frame it is read in, through the
/// references it makes (an operator written as a reference keeps its
/// `makearray` in the definition's body), in depth-first order.
fn collect_makearrays(
    refs: &crate::operator_refs::OperatorRegistry,
    expr: &Expr,
) -> Vec<(std::sync::Arc<ExpressionNode>, crate::operator_refs::Frame)> {
    let mut acc = Vec::new();
    refs.walk_through(expr, &crate::operator_refs::Frame::root(), &mut |n, fr| {
        if n.op == "makearray" {
            acc.push((std::sync::Arc::clone(n), fr.clone()));
        }
        true
    });
    acc
}

/// First `Variable` leaf name in an index-argument expression (the loop variable
/// of that index position), or `None` for a constant position. Read in
/// `frame`: a parameter leaf reads its binding, and a reference its body.
fn index_arg_loop(
    expr: &Expr,
    refs: &crate::operator_refs::OperatorRegistry,
    frame: &crate::operator_refs::Frame,
) -> Option<String> {
    match expr {
        Expr::Variable(v) => {
            let (x, fr) = frame.leaf(v);
            match x {
                Expr::Variable(n) => Some(n),
                other => index_arg_loop(&other, refs, &fr),
            }
        }
        Expr::Operator(node) if node.op == crate::operator_refs::APPLY_OP => {
            let (x, fr) = refs.denoted_root(node, frame)?;
            index_arg_loop(&x, refs, &fr)
        }
        Expr::Operator(node) => node
            .args
            .iter()
            .find_map(|a| index_arg_loop(a, refs, frame)),
        _ => None,
    }
}

/// Determine the ordered spatial loop variables of a lowered spatial operator by
/// reading an `index(<lifted species>, a1, …, aRank)` gather inside `ma` (read
/// in `frame`, through references) whose every position carries a loop
/// variable (the interior stencil). Returns the loop names in index-position
/// (dim) order, or `None`. The walk covers `args`, `expr` and `values` only.
fn detect_lift_loops(
    ma: &ExpressionNode,
    frame: &crate::operator_refs::Frame,
    lifted: &HashSet<String>,
    rank: usize,
    refs: &crate::operator_refs::OperatorRegistry,
) -> Option<Vec<String>> {
    use crate::operator_refs::Frame;
    struct W<'r> {
        lifted: &'r HashSet<String>,
        rank: usize,
        refs: &'r crate::operator_refs::OperatorRegistry,
        seen: HashSet<(usize, usize)>,
        out: Option<Vec<String>>,
    }
    impl W<'_> {
        fn expr(&mut self, e: &Expr, fr: &Frame) {
            if self.out.is_some() {
                return;
            }
            match e {
                Expr::Variable(v) => {
                    let (x, f2) = fr.leaf(v);
                    if !matches!(x, Expr::Variable(_)) {
                        self.expr(&x, &f2);
                    }
                }
                Expr::Operator(node) => {
                    if !self
                        .seen
                        .insert((std::sync::Arc::as_ptr(node) as usize, fr.id()))
                    {
                        return;
                    }
                    if node.op == crate::operator_refs::APPLY_OP {
                        if let Some(r) = crate::operator_refs::reference_node(node)
                            && let Some(def) = self.refs.resolve(&r)
                            && let Some(body) = &def.body
                        {
                            let inner = fr.enter(&r, def);
                            self.expr(body, &inner);
                        }
                        return;
                    }
                    self.node(node, fr);
                }
                _ => {}
            }
        }
        fn node(&mut self, node: &ExpressionNode, fr: &Frame) {
            if node.op == "index"
                && node.args.len() == self.rank + 1
                && let Some(Expr::Variable(a)) = node.args.first()
                && let (Expr::Variable(name), _) = fr.leaf(a)
                && self.lifted.contains(&name)
            {
                let loops: Option<Vec<String>> = node
                    .args
                    .iter()
                    .skip(1)
                    .map(|a| index_arg_loop(a, self.refs, fr))
                    .collect();
                if let Some(loops) = loops {
                    self.out = Some(loops);
                    return;
                }
            }
            for a in &node.args {
                self.expr(a, fr);
            }
            if let Some(e) = &node.expr {
                self.expr(e, fr);
            }
            if let Some(vs) = &node.values {
                for v in vs {
                    self.expr(v, fr);
                }
            }
        }
    }
    let mut w = W {
        lifted,
        rank,
        refs,
        seen: HashSet::new(),
        out: None,
    };
    for a in &ma.args {
        w.expr(a, frame);
    }
    if let Some(vs) = &ma.values {
        for v in vs {
            w.expr(v, frame);
        }
    }
    w.out
}

/// Per-dimension grid extent of a lowered spatial operator: the assembled
/// array's extent, the largest `stop` of its non-empty regions (esm-spec
/// §4.3.2). Empty when the regions have no extent (§9.7.6 folds every bound
/// to an integer before this pass runs).
fn makearray_extents(ma: &ExpressionNode) -> Vec<i64> {
    ma.regions
        .as_deref()
        .and_then(|r| crate::types::makearray_extent(r).ok())
        .unwrap_or_default()
}

/// The index set each lift dimension is NAMED by, or `None` per dimension.
///
/// Every operand an operator makearray gathers at the lift's own loops names an
/// index set at each position it declares a shape for: `index(u, i, j)` with
/// `u` on `[x, y]` says loop `i` runs over `x`. A name counts only when the
/// registry declares it with the dimension's extent as its size, which rejects
/// a staggered face array (`[x_nodes, y]`, one longer) gathered at the same
/// loops. A dimension with no such name, or with two different ones, is
/// `None`. A loop symbol repeated across dimensions (a diagonal gather) names
/// nothing. esm-libraries-spec §4.7.5, "Pointwise lift: index sets".
fn lift_axis_names(
    mas: &[(std::sync::Arc<ExpressionNode>, crate::operator_refs::Frame)],
    loops: &[String],
    extents: &[i64],
    var_shapes: &HashMap<String, Vec<String>>,
    index_sets: &IndexMap<String, IndexSet>,
    refs: &crate::operator_refs::OperatorRegistry,
) -> Vec<Option<String>> {
    let mut dim_of: HashMap<&str, Option<usize>> = HashMap::new();
    for (d, l) in loops.iter().enumerate() {
        let repeated = dim_of.contains_key(l.as_str());
        dim_of.insert(l.as_str(), if repeated { None } else { Some(d) });
    }
    let mut evidence: Vec<BTreeSet<String>> = vec![BTreeSet::new(); loops.len()];
    // Visits every expression-bearing child through the references the
    // makearray makes, so a gather under `filter`, `lower`, `upper`, … names
    // its dimension too.
    for (ma, frame) in mas {
        refs.walk_through(
            &Expr::Operator(std::sync::Arc::clone(ma)),
            frame,
            &mut |node, fr| {
                if node.op == "index"
                    && let Some(Expr::Variable(a)) = node.args.first()
                    && let (Expr::Variable(name), _) = fr.leaf(a)
                    && let Some(shape) = var_shapes.get(&name)
                    && shape.len() + 1 == node.args.len()
                {
                    for (p, axis) in shape.iter().enumerate() {
                        let Some(loop_name) = index_arg_loop(&node.args[p + 1], refs, fr) else {
                            continue;
                        };
                        let Some(Some(d)) = dim_of.get(loop_name.as_str()) else {
                            continue;
                        };
                        if index_sets.get(axis).and_then(|s| s.size) == Some(extents[*d]) {
                            evidence[*d].insert(axis.clone());
                        }
                    }
                }
                true
            },
        );
    }
    evidence
        .into_iter()
        .map(|names| {
            if names.len() == 1 {
                names.into_iter().next()
            } else {
                None
            }
        })
        .collect()
}

/// The index-set registry as the document declares it, before the lift adds
/// any `_liftdim<d>_<extent>` set, plus its names grouped by `size`. Built once
/// per [`apply_pointwise_lift`] call.
struct DeclaredIndexSets {
    sets: IndexMap<String, IndexSet>,
    by_size: HashMap<i64, Vec<String>>,
}

impl DeclaredIndexSets {
    fn new(sets: IndexMap<String, IndexSet>) -> Self {
        let mut by_size: HashMap<i64, Vec<String>> = HashMap::new();
        for (name, set) in &sets {
            if let Some(size) = set.size {
                by_size.entry(size).or_default().push(name.clone());
            }
        }
        Self { sets, by_size }
    }
}

/// The index set of every lift dimension (esm-libraries-spec §4.7.5,
/// "Pointwise lift: index sets"), registering a synthetic one where needed.
///
/// Dimension `d` (1-based in the name) is, in order: the index set its gathered
/// operands name ([`lift_axis_names`]); else the only index set the document
/// declares (`declared`, grouped by size) whose `size` is the extent; else
/// `_liftdim<d>_<extent>`, added to `index_sets` as an interval of that size if
/// it is not there yet.
#[allow(clippy::too_many_arguments)]
fn lift_index_sets(
    mas: &[(std::sync::Arc<ExpressionNode>, crate::operator_refs::Frame)],
    loops: &[String],
    extents: &[i64],
    var_shapes: &HashMap<String, Vec<String>>,
    declared: &DeclaredIndexSets,
    index_sets: &mut IndexMap<String, IndexSet>,
    species: &str,
    refs: &crate::operator_refs::OperatorRegistry,
) -> Result<Vec<String>, FlattenError> {
    let named = lift_axis_names(mas, loops, extents, var_shapes, &declared.sets, refs);
    let mut axes = Vec::with_capacity(extents.len());
    for (d, &extent) in extents.iter().enumerate() {
        if let Some(Some(name)) = named.get(d) {
            axes.push(name.clone());
            continue;
        }
        if let Some([only]) = declared.by_size.get(&extent).map(Vec::as_slice) {
            axes.push(only.clone());
            continue;
        }
        let synthetic = format!("_liftdim{}_{extent}", d + 1);
        match index_sets.get(&synthetic) {
            None => {
                index_sets.insert(
                    synthetic.clone(),
                    IndexSet {
                        kind: "interval".to_string(),
                        size: Some(extent),
                        records: None,
                        members: None,
                        from_faq: None,
                        member_factor: None,
                        of: None,
                        offsets: None,
                        values: None,
                    },
                );
            }
            Some(s) if s.size == Some(extent) => {}
            Some(_) => {
                return Err(FlattenError::DimensionPromotion {
                    message: format!(
                        "pointwise lift: species '{species}' needs the index set \
                         '{synthetic}' of size {extent} for grid dimension {}, but the \
                         document declares '{synthetic}' with a different size",
                        d + 1
                    ),
                });
            }
        }
        axes.push(synthetic);
    }
    Ok(axes)
}

/// The ops that restructure a WHOLE array (esm-spec §4.3.5). Inside a lifted
/// right-hand side there is no per-cell reading of their operands, so an
/// array operand beneath one is refused rather than gathered per cell.
const LIFT_WHOLE_ARRAY_OPS: [&str; 3] = ["reshape", "transpose", "concat"];

/// The grid a lifted equation is rewritten over: its loop variables, the index
/// set each loop runs over (positionally parallel to `loops`), and the species
/// being lifted (for diagnostics).
struct LiftGrid<'a> {
    loops: &'a [String],
    axes: &'a [String],
    species: &'a str,
}

/// How the pointwise lift reads the references a right-hand side makes.
struct CellRefs<'a, 'c, 'r> {
    refs: &'a crate::operator_refs::OperatorRegistry,
    ctx: &'c mut crate::elementwise_lift::EwContext<'r>,
    shapes: &'a HashMap<String, Vec<String>>,
}

/// Rewrite a scalar (merged reaction + operator) RHS into its per-cell form over
/// the lift grid. Each spatial-operator `makearray` becomes
/// `index(makearray, loops…)` (its region values already index per cell);
/// an array-valued `faq` over named index sets is read at the cell like a
/// variable over them; any other `faq` and an `index` carry their own indexing
/// and are left untouched.
///
/// A bare reference to a lifted species becomes `index(species, loops…)`. A
/// bare reference to a variable with a declared shape is gathered per cell by
/// index-set NAME (esm-spec §4.3.4), never by position
/// ([`lift_gather_shaped`]): each of its axes is read at the loop that runs
/// over that index set, so a `[lev]` profile in a `[lon, lat, lev]` lift is
/// `index(p, k)` and a `[lev, lat, lon]` field is `index(m, k, j, i)`.
///
/// Where the variable sits decides what happens when it shares NO index set
/// with the grid. Under an elementwise operator it must be read per cell, so
/// that is an error. As an argument of any other op it is consumed whole under
/// that op's contract and stays bare. The whole-array shape ops (`reshape`,
/// `transpose`, `concat`) have no per-cell reading at all, so any array
/// operand beneath one is an error.
fn lift_rhs_to_cell(
    expr: &Expr,
    arrayvars: &HashSet<String>,
    var_shapes: &HashMap<String, Vec<String>>,
    grid: &LiftGrid<'_>,
    elementwise: bool,
    cell: &mut CellRefs<'_, '_, '_>,
) -> Result<Expr, FlattenError> {
    match expr {
        Expr::Variable(name) if arrayvars.contains(name) => match var_shapes.get(name) {
            Some(shape) => lift_gather_shaped(name, shape, grid, elementwise),
            None => Ok(index_node(name, grid.loops)),
        },
        Expr::Variable(_) | Expr::Number(_) | Expr::Integer(_) => Ok(expr.clone()),
        Expr::Operator(node) => {
            if node.op == "makearray" {
                return Ok(index_makearray(node, grid.loops));
            }
            let array = node.op == "faq"
                && elementwise
                && crate::structural::producer_index_sets(node)
                    .is_some_and(|sets| !sets.is_empty());
            let applied =
                node.op == crate::operator_refs::APPLY_OP || node.template_origin.is_some();
            if applied || array {
                // An operator written as a reference denotes its
                // `makearray`: read per cell like one, and it stays a
                // reference. Any other reference is read at the cell as the
                // elementwise lift reads one (esm-spec §9.6.11): its
                // bindings by their parameters' roles. So is an array that a
                // `faq` computes: by its index sets.
                let root = cell
                    .refs
                    .denoted_root(node, &crate::operator_refs::Frame::root());
                if matches!(&root, Some((Expr::Operator(n), _)) if n.op == "makearray") {
                    return Ok(index_expr(expr, grid.loops));
                }
                let mut l = crate::elementwise_lift::Lift::new(
                    &mut *cell.ctx,
                    grid.axes,
                    grid.loops,
                    cell.shapes,
                    grid.species,
                );
                return l
                    .at_cell(expr, &Default::default(), false)
                    .map_err(|message| FlattenError::DimensionPromotion {
                        message: format!("pointwise lift: {message}"),
                    });
            }
            if matches!(node.op.as_str(), "index" | "faq") {
                return Ok(expr.clone());
            }
            if LIFT_WHOLE_ARRAY_OPS.contains(&node.op.as_str()) {
                if let Some(name) = first_array_operand(expr, arrayvars) {
                    return Err(FlattenError::DimensionPromotion {
                        message: format!(
                            "pointwise lift: '{name}' is an operand of '{}' in the \
                             right-hand side of species '{}'; '{}' consumes a whole \
                             array, so it has no per-cell reading on the lifted grid",
                            node.op, grid.species, node.op
                        ),
                    });
                }
                return Ok(expr.clone());
            }
            let inner = crate::op_registry::is_elementwise_node(node);
            let mut out = ExpressionNode::clone(node);
            out.args = node
                .args
                .iter()
                .map(|a| lift_rhs_to_cell(a, arrayvars, var_shapes, grid, inner, cell))
                .collect::<Result<_, _>>()?;
            Ok(Expr::operator(out))
        }
    }
}

/// The first bare variable reference in `expr` that names an array operand.
fn first_array_operand<'e>(expr: &'e Expr, arrayvars: &HashSet<String>) -> Option<&'e str> {
    match expr {
        Expr::Variable(name) if arrayvars.contains(name) => Some(name),
        Expr::Variable(_) | Expr::Number(_) | Expr::Integer(_) => None,
        Expr::Operator(node) => node
            .args
            .iter()
            .find_map(|a| first_array_operand(a, arrayvars)),
    }
}

/// Gather the shaped variable `name` at the current cell of the lift grid, by
/// index-set name (esm-spec §4.3.4).
///
/// Each declared axis is read at the loop whose index set it names, so a
/// SUBSET of the grid's index sets replicates along the others and a permuted
/// shape transposes. A shape identical to the grid's is the positional gather.
///
/// Refused, because no per-cell read would be right:
/// * an axis the grid is not shaped over, alongside axes it is (a staggered
///   `[lon, lat, lev_edge]` field), or in elementwise position at all;
/// * a shape that repeats an index set, or a grid that does, where the
///   variable's shape is not the grid's own: there is then no single loop for
///   the repeated name.
///
/// A variable sharing no index set with the grid, outside elementwise position,
/// stays bare: it is a whole-array argument of the enclosing op.
fn lift_gather_shaped(
    name: &str,
    shape: &[String],
    grid: &LiftGrid<'_>,
    elementwise: bool,
) -> Result<Expr, FlattenError> {
    if shape == grid.axes {
        return Ok(index_node(name, grid.loops));
    }
    let foreign: Vec<&String> = shape.iter().filter(|a| !grid.axes.contains(a)).collect();
    if foreign.len() == shape.len() && !elementwise {
        return Ok(Expr::Variable(name.to_string()));
    }
    let mismatch = |why: String| FlattenError::DimensionPromotion {
        message: format!(
            "pointwise lift: '{name}' (shape {shape:?}) cannot be read per cell on the \
             grid {:?} that species '{}' is lifted to: {why} (esm-spec §4.3.4)",
            grid.axes, grid.species
        ),
    };
    if let Some(axis) = foreign.first() {
        return Err(mismatch(format!(
            "the grid is not shaped over index set '{axis}'"
        )));
    }
    let mut args = Vec::with_capacity(shape.len() + 1);
    args.push(Expr::Variable(name.to_string()));
    for (d, axis) in shape.iter().enumerate() {
        if shape[..d].contains(axis) {
            return Err(mismatch(format!(
                "index set '{axis}' appears twice in its shape"
            )));
        }
        let mut at = grid.axes.iter().enumerate().filter(|(_, a)| *a == axis);
        let (p, _) = at.next().expect("a non-foreign axis is on the grid");
        if at.next().is_some() {
            return Err(mismatch(format!(
                "the grid runs over index set '{axis}' on more than one axis"
            )));
        }
        args.push(Expr::Variable(grid.loops[p].clone()));
    }
    Ok(Expr::operator(ExpressionNode {
        op: "index".to_string(),
        args,
        ..Default::default()
    }))
}

/// Build `index(name, loops…)`.
fn index_node(name: &str, loops: &[String]) -> Expr {
    let mut args = Vec::with_capacity(loops.len() + 1);
    args.push(Expr::Variable(name.to_string()));
    for l in loops {
        args.push(Expr::Variable(l.clone()));
    }
    Expr::operator(ExpressionNode {
        op: "index".to_string(),
        args,
        ..Default::default()
    })
}

/// Build `index(<makearray>, loops…)`, the makearray tagged with the grid's
/// loop symbols as its `output_idx`, in grid order, as every binding's lift
/// writes it (the flatten corpus pins the tag).
/// `index(e, loops…)`: `e`'s element at the current cell, positionally.
fn index_expr(e: &Expr, loops: &[String]) -> Expr {
    let mut args = Vec::with_capacity(loops.len() + 1);
    args.push(e.clone());
    args.extend(loops.iter().map(|l| Expr::Variable(l.clone())));
    Expr::operator(ExpressionNode {
        op: "index".to_string(),
        args,
        ..Default::default()
    })
}

fn index_makearray(ma: &ExpressionNode, loops: &[String]) -> Expr {
    let mut tagged = ma.clone();
    tagged.output_idx = Some(loops.to_vec());
    let mut args = Vec::with_capacity(loops.len() + 1);
    args.push(Expr::operator(tagged));
    for l in loops {
        args.push(Expr::Variable(l.clone()));
    }
    Expr::operator(ExpressionNode {
        op: "index".to_string(),
        args,
        ..Default::default()
    })
}

/// What [`plan_pointwise_lift`] reads and writes besides the equations.
struct PointwiseLift<'a> {
    /// Post-lift extents, keyed by lifted state.
    lifted_shapes: &'a mut IndexMap<String, Vec<i64>>,
    /// The flattened states; a lifted state's `shape` is set here.
    state_variables: &'a mut IndexMap<String, ModelVariable>,
    /// The flattened parameters and observeds, for the shape inference.
    parameters: &'a IndexMap<String, ModelVariable>,
    observed_variables: &'a IndexMap<String, ModelVariable>,
    /// Every declared shape, by namespaced name.
    var_shapes: &'a HashMap<String, Vec<String>>,
    /// The flattened index-set registry.
    index_sets: &'a mut IndexMap<String, IndexSet>,
    /// Components an `operator_compose` with a non-pointwise `lifting` names.
    no_operator_route: &'a HashSet<String>,
    /// Per component, the sources of the non-pointwise `variable_map`s into
    /// it, read as scalars when deciding its candidates.
    masks: &'a HashMap<String, HashSet<String>>,
    /// The flattened registry, typed: references are read through it.
    refs: &'a crate::operator_refs::OperatorRegistry,
}

/// How one lifted state's equation is rewritten: the index set of each grid
/// dimension and, for a state the operator route reached, the loop symbols
/// read off its `makearray` (`None`: fresh loops).
struct LiftPlan {
    axes: Vec<String>,
    loops: Option<Vec<String>>,
}

/// The states [`plan_pointwise_lift`] lifted, with their plans and their lift
/// index sets (the same sets, keyed for the shape inference).
struct LiftedStates {
    plans: HashMap<String, LiftPlan>,
    axes: HashMap<String, Vec<String>>,
}

/// The top-level component a flattened name belongs to: its first segment.
fn top_component(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

/// Each bare-LHS (`x = …`) definition's right-hand side, first one winning.
fn bare_definitions<'a>(
    equations: impl IntoIterator<Item = &'a Equation>,
) -> HashMap<&'a str, &'a Expr> {
    let mut defs: HashMap<&str, &Expr> = HashMap::new();
    for eq in equations {
        if let Expr::Variable(name) = &eq.lhs {
            defs.entry(name.as_str()).or_insert(&eq.rhs);
        }
    }
    defs
}

/// The frame that gives a whole-array indexed definition its axes (esm-spec
/// §6.3.1). A bare index takes its frame from the right-hand `faq`, read
/// through references. A `faq`-wrapped index takes it from the left.
fn indexed_observed_frame<'e>(
    equation: &'e Equation,
    operators: &crate::operator_refs::Instances,
) -> Option<(&'e str, &'e Expr)> {
    let Expr::Operator(lhs) = &equation.lhs else {
        return None;
    };
    let (index, frame) = match lhs.op.as_str() {
        "index" => (lhs, &equation.rhs),
        "faq" => {
            let Expr::Operator(index) = lhs.expr.as_deref()? else {
                return None;
            };
            (index, &equation.lhs)
        }
        _ => return None,
    };
    let array = operators.expanded_root(frame);
    let Expr::Operator(faq) = array.as_ref() else {
        return None;
    };
    if index.op != "index" || faq.op != "faq" {
        return None;
    }
    let (Expr::Variable(name), subscripts) = index.args.split_first()? else {
        return None;
    };
    let output = faq.output_idx.as_ref()?;
    let prefix = name.rfind('.').map_or("", |dot| &name[..=dot]);
    (subscripts.len() == output.len()
        && subscripts.iter().zip(output).all(|(subscript, axis)| {
            matches!(subscript, Expr::Variable(symbol)
                if symbol == axis || symbol.strip_prefix(prefix) == Some(axis.as_str()))
        }))
    .then_some((name.as_str(), frame))
}

/// The lift's shape inference (esm-libraries-spec §4.7.5, "Pointwise lift:
/// which states are lifted"): the ordered index sets an expression's value
/// spans under esm-spec §4.3.4 (empty: a scalar), or `None` when it cannot
/// decide.
///
/// Memoized over definitions, so the answer does not depend on the order the
/// equations are visited in; a definition cycle is undecided. This is not
/// [`ShapeInference`]: that one decides a single shape for a mixed-rank
/// `ifelse` and tracks the data-fed parameters it reads, while the lift
/// follows a structural `D`, reads a lifted state at its lift index sets and
/// a `faq` at the index sets it ranges over.
struct LiftShapes<'a, 'd> {
    parameters: &'d IndexMap<String, ModelVariable>,
    observed_variables: &'d IndexMap<String, ModelVariable>,
    state_variables: &'d IndexMap<String, ModelVariable>,
    defs: &'d HashMap<&'a str, &'a Expr>,
    lifted: &'d HashMap<String, Vec<String>>,
    masked: Option<&'d HashSet<String>>,
    memo: HashMap<String, Option<Vec<String>>>,
    /// The registry a reference resolves against.
    refs: &'d crate::operator_refs::OperatorRegistry,
    /// Template bindings in scope, innermost body last.
    params: Vec<LiftShapeBindings>,
    /// Inferred result axes, keyed by template bindings.
    instances: HashMap<AxesKey, Option<Vec<String>>>,
}

struct LiftShapeBindings {
    axes: HashMap<String, Option<Vec<String>>>,
    literals: InstanceLiterals,
}

/// A definition, its literal bindings, and the axes each parameter spans.
type AxesKey = (String, InstanceLiterals, Vec<(String, Option<Vec<String>>)>);

impl<'a, 'd> LiftShapes<'a, 'd> {
    fn new(
        parameters: &'d IndexMap<String, ModelVariable>,
        observed_variables: &'d IndexMap<String, ModelVariable>,
        state_variables: &'d IndexMap<String, ModelVariable>,
        defs: &'d HashMap<&'a str, &'a Expr>,
        lifted: &'d HashMap<String, Vec<String>>,
        masked: Option<&'d HashSet<String>>,
        refs: &'d crate::operator_refs::OperatorRegistry,
    ) -> Self {
        Self {
            parameters,
            observed_variables,
            state_variables,
            defs,
            lifted,
            masked,
            memo: HashMap::new(),
            refs,
            params: Vec::new(),
            instances: HashMap::new(),
        }
    }

    fn variable(&self, name: &str) -> Option<&'d ModelVariable> {
        self.state_variables
            .get(name)
            .or_else(|| self.observed_variables.get(name))
            .or_else(|| self.parameters.get(name))
    }

    fn name_axes(&mut self, name: &str) -> Option<Vec<String>> {
        if name == "t" || self.masked.is_some_and(|m| m.contains(name)) {
            return Some(Vec::new());
        }
        if let Some(axes) = self.lifted.get(name) {
            return Some(axes.clone());
        }
        if let Some(known) = self.memo.get(name) {
            return known.clone();
        }
        let var = self.variable(name)?;
        if let Some(shape) = &var.shape {
            return Some(shape.clone());
        }
        let Some(body) = self.defs.get(name).copied() else {
            return Some(Vec::new());
        };
        self.memo.insert(name.to_string(), None);
        let out = self.expr_axes(body);
        self.memo.insert(name.to_string(), out.clone());
        out
    }

    fn expr_axes(&mut self, expr: &Expr) -> Option<Vec<String>> {
        let node = match expr {
            Expr::Number(_) | Expr::Integer(_) => return Some(Vec::new()),
            Expr::Variable(name) => {
                if let Some(a) = self.params.last().and_then(|env| env.axes.get(name)) {
                    return a.clone();
                }
                return self.name_axes(name);
            }
            Expr::Operator(node) => node,
        };
        match node.op.as_str() {
            // A reference has the axes its expansion has: its definition's
            // body specializes literal fields such as `ranges.from`. Each
            // operand parameter stands for the axes its binding spans.
            crate::operator_refs::APPLY_OP => {
                let r = crate::operator_refs::reference_node(node)?;
                let def = std::sync::Arc::clone(self.refs.resolve(&r)?);
                let no_literals = InstanceLiterals::new();
                let outer = self.params.last().map_or(&no_literals, |env| &env.literals);
                let literals = def.instance_literals(&r, outer, self.refs);
                let mut env: Vec<(String, Option<Vec<String>>)> = Vec::new();
                for p in &def.params {
                    if let Some(b) = r.binding(p) {
                        let a = if def.is_literal_param(p) {
                            Some(Vec::new())
                        } else {
                            self.expr_axes(b)
                        };
                        env.push((p.clone(), a));
                    }
                }
                let key = (def.name.clone(), literals.clone(), env.clone());
                if let Some(a) = self.instances.get(&key) {
                    return a.clone();
                }
                let body = def.instance_body(&literals)?;
                self.params.push(LiftShapeBindings {
                    axes: env.into_iter().collect(),
                    literals,
                });
                let out = self.expr_axes(&body);
                self.params.pop();
                self.instances.insert(key, out.clone());
                out
            }
            "index" => {
                for sub in node.args.iter().skip(1) {
                    if !self.expr_axes(sub)?.is_empty() {
                        return None;
                    }
                }
                Some(Vec::new())
            }
            "faq" => crate::structural::producer_index_sets(node),
            "D" if is_structural_time_derivative(node) => self.expr_axes(&node.args[0]),
            // A number written as a node (a unit-bearing `const`, esm-spec
            // §4.8.5) and `true`/`false` are scalars. An array `const` is
            // anonymous: it has no index sets to align by.
            "const" => node
                .value
                .as_ref()
                .is_some_and(crate::ConstValue::is_number)
                .then(Vec::new),
            "true" | "false" => Some(Vec::new()),
            _ if crate::op_registry::is_elementwise_node(node) => {
                let mut out: Vec<String> = Vec::new();
                for a in &node.args {
                    for axis in self.expr_axes(a)? {
                        if !out.contains(&axis) {
                            out.push(axis);
                        }
                    }
                }
                Some(out)
            }
            _ => None,
        }
    }
}

/// Decide which states the pointwise lift lifts and onto which grid
/// (esm-libraries-spec §4.7.5, "Pointwise lift: which states are lifted"),
/// set each lifted state's `shape` and `lifted_shapes` entry, and register any
/// synthetic index set the operator route names. `None` when nothing is
/// lifted.
///
/// The operator route reads its grid off the `makearray` the merged equation
/// carries ([`lift_index_sets`]). Every other candidate's grid is the index
/// sets its right-hand side spans. A candidate lifts every scalar state of its
/// top-level component; all candidates of one component must name the same
/// index sets, or the document is refused.
fn plan_pointwise_lift(
    equations: &[FlatEq],
    lift: PointwiseLift<'_>,
) -> Result<Option<LiftedStates>, FlattenError> {
    let PointwiseLift {
        lifted_shapes,
        state_variables,
        parameters,
        observed_variables,
        var_shapes,
        index_sets,
        no_operator_route,
        masks,
        refs,
    } = lift;
    let is_scalar = |v: &ModelVariable| v.shape.as_ref().is_none_or(|s| s.is_empty());
    let defs = bare_definitions(equations.iter().map(|fe| &fe.eq));
    // The states the lift may touch: scalar, and not defined by a bare-LHS
    // equation.
    let states: Vec<String> = state_variables
        .iter()
        .filter(|(n, v)| {
            is_scalar(v) && !defs.contains_key(n.as_str()) && !observed_variables.contains_key(*n)
        })
        .map(|(n, _)| n.clone())
        .collect();
    let tendencies: Vec<(String, &Expr)> = equations
        .iter()
        .filter_map(|fe| {
            let target = extract_ddt_dependent(&fe.eq.lhs)?;
            state_variables
                .get(&target)
                .is_some_and(is_scalar)
                .then_some((target, &fe.eq.rhs))
        })
        .collect();

    // Only a set the document declares is matched by size; the lift's own
    // `_liftdim<d>_<extent>` sets are not.
    let declared = DeclaredIndexSets::new(index_sets.clone());
    // The operator route: a scalar state whose merged equation carries an
    // operator makearray (the advection contribution operator_compose added).
    let operator_route: HashSet<String> = tendencies
        .iter()
        .filter(|(target, rhs)| {
            if no_operator_route.contains(top_component(target)) {
                return false;
            }
            !collect_makearrays(refs, rhs).is_empty()
        })
        .map(|(target, _)| target.clone())
        .collect();
    let mut plans: HashMap<String, LiftPlan> = HashMap::new();
    let mut extents_of: HashMap<String, Vec<i64>> = HashMap::new();
    for (species, rhs) in &tendencies {
        if !operator_route.contains(species) || plans.contains_key(species) {
            continue;
        }
        let mas = collect_makearrays(refs, rhs);
        let first_ma = &*mas[0].0;
        let regions = match &first_ma.regions {
            Some(r) if !r.is_empty() => r,
            _ => continue,
        };
        let rank = regions[0].len();
        // Loop variables of the grid iteration, read from an interior stencil.
        let mut loops: Option<Vec<String>> = None;
        for (ma, frame) in &mas {
            loops = detect_lift_loops(ma, frame, &operator_route, rank, refs);
            if loops.is_some() {
                break;
            }
        }
        // No full-rank interior-stencil gather in any operator makearray → the
        // grid loop variables are unknown, so the merged reaction/operator ODE
        // cannot be array-ified onto the operator grid. Mirrors the Julia /
        // Python `DimensionPromotionError` message for this same case.
        let loops = loops.ok_or_else(|| FlattenError::DimensionPromotion {
            message: format!(
                "pointwise lift: could not determine the spatial loop variables \
                 for species '{species}' from its operator makearray"
            ),
        })?;
        let extents = makearray_extents(first_ma);
        let axes = lift_index_sets(
            &mas, &loops, &extents, var_shapes, &declared, index_sets, species, refs,
        )?;
        extents_of.insert(species.clone(), extents);
        plans.insert(
            species.clone(),
            LiftPlan {
                axes,
                loops: Some(loops),
            },
        );
    }

    type Candidates = IndexMap<String, Vec<(String, Vec<String>)>>;
    let as_set = |a: &[String]| a.iter().cloned().collect::<BTreeSet<String>>();
    let two_grids = |comp: &str, first: &str, grid: &[String], other: &str, axes: &[String]| {
        if as_set(axes) == as_set(grid) {
            return Ok(());
        }
        Err(FlattenError::DimensionPromotion {
            message: format!(
                "pointwise lift: component '{comp}' would be lifted onto two \
                 grids: state '{first}' onto {grid:?} and state '{other}' onto \
                 {axes:?}"
            ),
        })
    };
    // Operator-route plans, as opposed to the component grid a later pass gives.
    let operator_plans: HashMap<String, Vec<String>> = plans
        .iter()
        .map(|(s, p)| (s.clone(), p.axes.clone()))
        .collect();
    let state_vars: &IndexMap<String, ModelVariable> = state_variables;
    // Every candidate of every component `wanted` accepts, in equation order,
    // each read with the component's own states scalar and every other lifted
    // state at its lift index sets.
    let candidates_of =
        |lifted_axes: &HashMap<String, Vec<String>>, wanted: &dyn Fn(&str) -> bool| -> Candidates {
            // Each wanted component's view of the lifted states: every one but its own.
            let mut others: HashMap<&str, HashMap<String, Vec<String>>> = HashMap::new();
            for (target, _) in &tendencies {
                let comp = top_component(target);
                if wanted(comp) && !others.contains_key(comp) {
                    let view = lifted_axes
                        .iter()
                        .filter(|(s, _)| top_component(s) != comp)
                        .map(|(s, a)| (s.clone(), a.clone()))
                        .collect();
                    others.insert(comp, view);
                }
            }
            let mut found = Candidates::new();
            let mut inference: HashMap<&str, LiftShapes<'_, '_>> = HashMap::new();
            for (target, rhs) in &tendencies {
                let comp = top_component(target);
                if !wanted(comp) {
                    continue;
                }
                if let Some(axes) = operator_plans.get(target) {
                    found
                        .entry(comp.to_string())
                        .or_default()
                        .push((target.clone(), axes.clone()));
                    continue;
                }
                let shapes = inference.entry(comp).or_insert_with(|| {
                    LiftShapes::new(
                        parameters,
                        observed_variables,
                        state_vars,
                        &defs,
                        &others[comp],
                        masks.get(comp),
                        refs,
                    )
                });
                if let Some(axes) = shapes.expr_axes(rhs).filter(|a| !a.is_empty()) {
                    found
                        .entry(comp.to_string())
                        .or_default()
                        .push((target.clone(), axes));
                }
            }
            found
        };

    // Whole-component lift, to a fixpoint.
    let mut lifted_axes: HashMap<String, Vec<String>> = HashMap::new();
    let mut lifted_components: HashSet<String> = HashSet::new();
    // The candidate that gave each lifted component its grid.
    let mut grids: HashMap<String, (String, Vec<String>)> = HashMap::new();
    loop {
        let found = candidates_of(&lifted_axes, &|comp| !lifted_components.contains(comp));
        if found.is_empty() {
            break;
        }
        for (comp, candidates) in found {
            let (first, grid) = &candidates[0];
            for (other, axes) in &candidates[1..] {
                two_grids(&comp, first, grid, other, axes)?;
            }
            if as_set(grid).len() != grid.len() {
                return Err(FlattenError::DimensionPromotion {
                    message: format!(
                        "pointwise lift: state '{first}' would be lifted onto {grid:?}, \
                         which names one index set twice"
                    ),
                });
            }
            for state in states.iter().filter(|s| top_component(s) == comp) {
                if !plans.contains_key(state) {
                    let mut extents = Vec::with_capacity(grid.len());
                    for axis in grid {
                        let size = index_sets.get(axis).and_then(|s| s.size).ok_or_else(|| {
                            FlattenError::DimensionPromotion {
                                message: format!(
                                    "pointwise lift: state '{state}' would be lifted onto \
                                     index set '{axis}', which has no declared size"
                                ),
                            }
                        })?;
                        extents.push(size);
                    }
                    extents_of.insert(state.clone(), extents);
                    plans.insert(
                        state.clone(),
                        LiftPlan {
                            axes: grid.clone(),
                            loops: None,
                        },
                    );
                }
                lifted_axes.insert(state.clone(), plans[state].axes.clone());
            }
            grids.insert(comp.clone(), (first.clone(), grid.clone()));
            lifted_components.insert(comp);
        }
    }
    if lifted_axes.is_empty() {
        return Ok(None);
    }
    // A state can become a candidate only after its component was lifted, when
    // a later pass lifts a component it reads. Search the lifted components'
    // candidates once more with every lift final, so the answer does not depend
    // on which pass lifted what.
    for (comp, candidates) in candidates_of(&lifted_axes, &|comp| lifted_components.contains(comp))
    {
        let (first, grid) = &grids[&comp];
        for (other, axes) in &candidates {
            two_grids(&comp, first, grid, other, axes)?;
        }
    }
    // The lifted states live on the lift's index sets: each `shape` names them
    // and `lifted_shapes` records their sizes (esm-libraries-spec §4.7.5), so
    // a consumer need not re-infer either from the equations.
    for state in &states {
        if lifted_axes.contains_key(state) {
            lifted_shapes.insert(state.clone(), extents_of[state].clone());
            if let Some(var) = state_variables.get_mut(state) {
                var.shape = Some(plans[state].axes.clone());
            }
        }
    }
    plans.retain(|s, _| lifted_axes.contains_key(s));
    Ok(Some(LiftedStates {
        plans,
        axes: lifted_axes,
    }))
}

/// `n` loop symbols `_p0, _p1, …` that no name in `exprs` reads or binds, the
/// prefix lengthened by `_` until none does (esm-spec §9.6.11's rule).
fn fresh_lift_loops(exprs: &[&Expr], n: usize) -> Vec<String> {
    fn names(expr: &Expr, out: &mut HashSet<String>) {
        match expr {
            Expr::Variable(v) => {
                out.insert(v.clone());
            }
            Expr::Number(_) | Expr::Integer(_) => {}
            Expr::Operator(node) => {
                node.for_each_binder(Binders::LOOP, |n| {
                    out.insert(n.to_string());
                });
                node.for_each_child(&mut |c| names(c, out));
            }
        }
    }
    let mut used: HashSet<String> = HashSet::new();
    for e in exprs {
        names(e, &mut used);
    }
    let mut prefix = "_p".to_string();
    loop {
        let loops: Vec<String> = (0..n).map(|d| format!("{prefix}{d}")).collect();
        if loops.iter().all(|l| !used.contains(l)) {
            return loops;
        }
        prefix.insert(0, '_');
    }
}

/// Rewrite each lifted state's `D` equation into the two `faq` wrappers of
/// the pointwise lift, ranging each loop `{"from": <index set>}`. Inside it
/// every array operand is read per cell, a shaped one (a lifted state among
/// them) by index-set name ([`lift_rhs_to_cell`]).
///
/// Per-cell indexing applies inside each contribution; the `faq` wrapper goes
/// around their left-fold sum (esm-libraries-spec §4.7.5).
fn rewrite_lifted_equations(
    equations: &mut [FlatEq],
    lifted: &LiftedStates,
    read_shapes: &HashMap<String, Vec<String>>,
    refs: &crate::operator_refs::OperatorRegistry,
    registry: &mut IndexMap<String, serde_json::Value>,
    index_sets: &IndexMap<String, IndexSet>,
) -> Result<(), FlattenError> {
    let size = |name: &str| index_set_extent(index_sets, name);
    let mut ctx = crate::elementwise_lift::EwContext::with_sizes(registry, &size);
    let arrayvars: HashSet<String> = read_shapes.keys().cloned().collect();
    for fe in equations.iter_mut() {
        let Some(species) = extract_ddt_dependent(&fe.eq.lhs) else {
            continue;
        };
        let Some(plan) = lifted.plans.get(&species) else {
            continue;
        };
        let axes = &plan.axes;
        let loops = match &plan.loops {
            Some(loops) => loops.clone(),
            None => fresh_lift_loops(&[&fe.eq.lhs, &fe.eq.rhs], axes.len()),
        };
        // Grid ranges: each loop symbol over its dimension's index set.
        let mut ranges: HashMap<String, RangeSpec> = HashMap::new();
        for (loop_name, axis) in loops.iter().zip(axes) {
            ranges.insert(
                loop_name.clone(),
                RangeSpec::IndexSetRef {
                    from: axis.clone(),
                    of: None,
                },
            );
        }
        let idx_species = index_node(&species, &loops);
        let d_body = Expr::operator(ExpressionNode {
            op: "D".to_string(),
            args: vec![idx_species],
            wrt: Some("t".to_string()),
            ..Default::default()
        });
        let new_lhs = Expr::operator(ExpressionNode {
            op: "faq".to_string(),
            output_idx: Some(loops.clone()),
            ranges: Some(ranges.clone()),
            expr: Some(Box::new(d_body)),
            ..Default::default()
        });
        let wrapper = ExpressionNode {
            op: "faq".to_string(),
            output_idx: Some(loops.clone()),
            ranges: Some(ranges),
            ..Default::default()
        };
        fe.eq.lhs = new_lhs;
        fe.eq.rhs = Expr::operator(wrapper);
        fe.lifted = true;
        let grid = LiftGrid {
            loops: &loops,
            axes,
            species: &species,
        };
        let mut cell = CellRefs {
            refs,
            ctx: &mut ctx,
            shapes: read_shapes,
        };
        fe.try_map_contributions(|e| {
            lift_rhs_to_cell(e, &arrayvars, read_shapes, &grid, true, &mut cell)
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ddt, test_file, var};
    use crate::types::{Model, ModelVariable, VariableType};
    use std::collections::HashMap;

    #[test]
    fn written_out_calls_share_namespaced_arguments() {
        use serde_json::json;
        let call = |p: &str, w: serde_json::Value| json!({"op":"apply_operator","args":[],"name":"fan","bindings":{"p":p,"w":w}});
        let two = json!({"op":"*", "args":["p", {"op":"faq","args":[],"output_idx":[],
            "ranges":{"q":{"from":"lev"}},"expr":"p"}]});
        let doc = json!({"esm":"2.6.0","metadata":{"name":"sharing"},
        "index_sets":{"lev":{"kind":"interval","size":3}},
        "models":{"M":{"variables":{"q":{"type":"parameter","default":2},"y":{"type":"unknown"}},
                "equations":[{"lhs":"y","rhs":"q"}],
            "operators":{
                "fan":{"params":["p","w"],"body":{"op":"+","args":[two,"w"]}},
                "pair":{"params":["p","w"],"body":{"op":"+","args":[two,
                    call("p",json!("w")),call("p",json!("w"))]}}
            }}}});
        let file = crate::load_string(&doc.to_string()).unwrap();
        let registry = crate::flatten_refs::prepare(&file);
        let locals = HashSet::from(["q".to_string()]);
        let subsys = HashSet::new();
        let mut ns =
            Namespacer::new("M", &subsys, &locals, "t").with_refs(registry.component("models.M"));
        let mut rhs = json!("q");
        for _ in 0..8 {
            rhs =
                json!({"op":"apply_operator","args":[],"name":"pair","bindings":{"p":"q","w":rhs}});
        }
        let out = ns.expr(&serde_json::from_value(rhs).unwrap());
        assert!(matches!(out, Expr::Operator(n) if n.op == "+"));
        assert!(ns.memo.len() < 8 * 30, "{} visits", ns.memo.len());
    }

    #[test]
    fn test_flatten_empty_file_errors() {
        let err = flatten(&EsmFile::default()).unwrap_err();
        assert!(matches!(err, FlattenError::Empty));
    }

    #[test]
    fn test_flatten_single_model_namespaces_variables() {
        let mut vars = IndexMap::new();
        vars.insert(
            "x".to_string(),
            ModelVariable {
                default: Some(0.0.into()),
                ..var(VariableType::Unknown, Some("m"))
            },
        );
        vars.insert(
            "k".to_string(),
            ModelVariable {
                default: Some(1.0.into()),
                ..var(VariableType::Parameter, None)
            },
        );

        let mut models = IndexMap::new();
        models.insert(
            "sys".to_string(),
            Model {
                name: Some("System".to_string()),
                variables: vars,
                equations: vec![ddt("x", Expr::Variable("k".to_string()))],
                ..Default::default()
            },
        );

        let file = EsmFile {
            models: Some(models),
            ..Default::default()
        };

        let flat = flatten(&file).unwrap();
        assert_eq!(flat.independent_variables, vec!["t".to_string()]);
        assert!(flat.state_variables.contains_key("sys.x"));
        assert!(flat.parameters.contains_key("sys.k"));
        assert_eq!(flat.equations.len(), 1);
        assert_eq!(
            extract_ddt_dependent(&flat.equations[0].lhs).unwrap(),
            "sys.x"
        );
        assert_eq!(flat.equations[0].rhs, Expr::Variable("sys.k".to_string()));
        assert_eq!(flat.metadata.source_systems, vec!["sys".to_string()]);
    }

    // gt-vx74: `t` is the global independent variable and must stay bare
    // after flatten (never `sys.t`). Observed expressions in tests/simulation
    // fixtures — notably python_scipy_integration.esm's ExponentialDecay
    // analytical_solution — reference `t` directly, and the evaluator only
    // recognizes bare `t` as the independent variable.
    #[test]
    fn test_namespace_expr_preserves_bare_t() {
        let expr = Expr::operator(ExpressionNode {
            op: "*".to_string(),
            args: vec![
                Expr::Variable("decay_rate".to_string()),
                Expr::Variable("t".to_string()),
            ],
            ..Default::default()
        });
        let out = namespace_expr(&expr, "ExponentialDecay", &HashSet::new(), &HashSet::new());
        match out {
            Expr::Operator(node) => {
                assert_eq!(
                    node.args[0],
                    Expr::Variable("ExponentialDecay.decay_rate".to_string())
                );
                assert_eq!(node.args[1], Expr::Variable("t".to_string()));
            }
            _ => panic!("expected operator node"),
        }
    }

    // ---- Test helpers for the variable_map unit check + pointwise lift ----

    fn make_model(vars: Vec<(&str, ModelVariable)>, equations: Vec<Equation>) -> Model {
        let mut variables = IndexMap::new();
        for (name, v) in vars {
            variables.insert(name.to_string(), v);
        }
        Model {
            variables,
            equations,
            ..Default::default()
        }
    }

    fn param_to_var(from: &str, to: &str) -> CouplingEntry {
        CouplingEntry::VariableMap {
            from: from.to_string(),
            to: to.to_string(),
            transform: VariableMapTransform::Named("param_to_var".to_string()),
            factor: None,
            lifting: None,
            description: None,
        }
    }

    #[test]
    fn param_to_var_chain_resolves_in_both_orders() {
        let mut file: EsmFile = serde_json::from_value(serde_json::json!({
            "esm": "2.5.0",
            "metadata": {"name": "parameter replacement chain"},
            "models": {
                "Source": {
                    "variables": {"a": {"type": "unknown"}},
                    "equations": [{"lhs": "a", "rhs": 2}]
                },
                "Host": {
                    "variables": {"h": {"type": "parameter"}, "y": {"type": "unknown"}},
                    "equations": [{"lhs": "y", "rhs": "h"}]
                },
                "Consumer": {
                    "variables": {"h": {"type": "parameter"}, "y": {"type": "unknown"}},
                    "equations": [{"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": "h"}]
                }
            }
        }))
        .unwrap();
        let forward = param_to_var("Source.a", "Host.h");
        let onward = param_to_var("Host.h", "Consumer.h");

        for edges in [vec![forward.clone(), onward.clone()], vec![onward, forward]] {
            file.coupling = Some(edges);
            let flat = flatten(&file).unwrap();
            let consumer = flat
                .equations
                .iter()
                .find(|eq| extract_ddt_dependent(&eq.lhs).as_deref() == Some("Consumer.y"))
                .unwrap();
            assert_eq!(consumer.rhs, Expr::Variable("Source.a".to_string()));
            for removed in ["Host.h", "Consumer.h"] {
                assert!(!flat.parameters.contains_key(removed));
                assert_eq!(
                    flat.metadata.bound_inputs[removed],
                    ("Source.a".to_string(), None)
                );
            }
        }

        file.coupling = Some(vec![
            param_to_var("Consumer.h", "Host.h"),
            param_to_var("Host.h", "Consumer.h"),
        ]);
        assert!(matches!(
            flatten(&file),
            Err(FlattenError::VariableMapCycle { .. })
        ));
    }

    fn data_fed_param_to_var_chain_document() -> serde_json::Value {
        let mut doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/conformance/variable_map_data_fed/fixtures/shapeless_source_takes_target_shape.esm"
        ))
        .unwrap();
        doc["index_sets"]["rec"]["records"] = true.into();
        doc["data_sources"]["met_source"]["temporal"]["start"] = "2016-01-01T00:00:00Z".into();
        doc["models"]["Host"] = serde_json::json!({
            "variables": {"h": {"type": "parameter"}},
            "equations": []
        });
        doc
    }

    #[test]
    fn data_fed_param_to_var_chain_carries_the_array_shape_and_records() {
        let mut file: EsmFile =
            serde_json::from_value(data_fed_param_to_var_chain_document()).unwrap();
        let toward_host = param_to_var("Met.K", "Host.h");
        let onward_conversion = CouplingEntry::VariableMap {
            from: "Host.h".to_string(),
            to: "Box.F_k".to_string(),
            transform: VariableMapTransform::Named("conversion_factor".to_string()),
            factor: Some(1.0),
            lifting: None,
            description: None,
        };
        for onward in [param_to_var("Host.h", "Box.F_k"), onward_conversion] {
            for edges in [
                vec![toward_host.clone(), onward.clone()],
                vec![onward, toward_host.clone()],
            ] {
                file.coupling = Some(edges);
                let flat = flatten(&file).unwrap();
                assert_eq!(
                    flat.parameters["Met.K"].shape.as_deref().unwrap(),
                    ["rec", "x"]
                );
                assert_eq!(flat.loader_fields.len(), 1);
                assert_eq!(flat.loader_fields[0].name, "Met.K");
                assert_eq!(flat.loader_fields[0].records_per_sample, 2);
            }
        }
    }

    #[test]
    fn an_unknown_alias_does_not_pass_on_a_record_shape() {
        for (model, variable) in [("Host", "h"), ("Box", "F_k")] {
            let mut doc = data_fed_param_to_var_chain_document();
            doc["data_sources"]["met_source"]["temporal"] = serde_json::Value::Null;
            doc["models"][model]["variables"][variable]["type"] = "unknown".into();
            // Each unknown has its one equation, so the system balances
            // (esm-spec §4.9.4) and only the alias is under test.
            doc["models"]["Box"]["equations"] = serde_json::json!([
                {"lhs": {"op": "D", "args": ["c"], "wrt": "t"}, "rhs": 0}
            ]);
            doc["models"][model]["equations"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"lhs": variable, "rhs": 0}));
            let mut file: EsmFile = serde_json::from_value(doc).unwrap();
            file.coupling = Some(vec![
                param_to_var("Host.h", "Box.F_k"),
                param_to_var("Met.K", "Host.h"),
            ]);
            let flat = flatten(&file).unwrap();
            assert_eq!(flat.parameters["Met.K"].shape, None);
            assert_eq!(flat.loader_fields.len(), 1);
            assert_eq!(flat.loader_fields[0].name, "Met.K");
            assert_eq!(flat.loader_fields[0].records_per_sample, 1);
        }
    }

    /// Two models coupled by an `identity` variable_map from `src.T` (units
    /// `from_units`) onto the parameter `dst.temp` (units `to_units`).
    fn identity_map_file(from_units: Option<&str>, to_units: Option<&str>) -> EsmFile {
        let src = make_model(
            vec![("T", var(VariableType::Unknown, from_units))],
            vec![ddt("T", Expr::Number(0.0))],
        );
        let dst = make_model(
            vec![
                ("temp", var(VariableType::Parameter, to_units)),
                ("y", var(VariableType::Unknown, Some("K"))),
            ],
            vec![ddt("y", Expr::Variable("temp".to_string()))],
        );
        let mut models = IndexMap::new();
        models.insert("src".to_string(), src);
        models.insert("dst".to_string(), dst);

        EsmFile {
            models: Some(models),
            coupling: Some(vec![CouplingEntry::VariableMap {
                from: "src.T".to_string(),
                to: "dst.temp".to_string(),
                transform: VariableMapTransform::Named("identity".to_string()),
                factor: None,
                lifting: None,
                description: None,
            }]),
            ..Default::default()
        }
    }

    // C1: an `identity` variable_map bridging a K-unit source and a degC-unit
    // target (both declared, non-empty, differing) raises DomainUnitMismatch —
    // mirrors Julia's `_check_variable_map_units`.
    #[test]
    fn test_variable_map_identity_unit_mismatch_errors() {
        let file = identity_map_file(Some("K"), Some("degC"));
        match flatten(&file).unwrap_err() {
            FlattenError::DomainUnitMismatch {
                variable,
                source_units,
                target_units,
            } => {
                assert_eq!(variable, "src.T");
                assert_eq!(source_units, "K");
                assert_eq!(target_units, "degC");
            }
            other => panic!("expected DomainUnitMismatch, got {other:?}"),
        }
    }

    // C1: matching declared units under `identity` is the valid case — no error.
    #[test]
    fn test_variable_map_identity_matching_units_ok() {
        let file = identity_map_file(Some("K"), Some("K"));
        assert!(flatten(&file).is_ok());
    }

    // C1: an absent unit on either side is exempt (the unchecked valid case),
    // even when the other side declares one.
    #[test]
    fn test_variable_map_identity_missing_unit_ok() {
        assert!(flatten(&identity_map_file(None, Some("degC"))).is_ok());
        assert!(flatten(&identity_map_file(Some("K"), None)).is_ok());
    }

    // ---- variable_map endpoint resolution (esm-spec §4.6 / §10.4) ----------

    /// A wrapper model whose SUBSYSTEM owns the coupling target: `Src.T` feeds
    /// the parameter `Wrap.inner.gain`, which `Wrap.inner`'s own ODE reads.
    /// `to_endpoint` is spelled by the caller so a wrong path can be probed.
    fn subsystem_map_file(to_endpoint: &str) -> EsmFile {
        let src = make_model(
            vec![("T", var(VariableType::Unknown, Some("K")))],
            vec![ddt("T", Expr::Number(1.0))],
        );
        let inner = make_model(
            vec![
                ("gain", var(VariableType::Parameter, Some("K"))),
                ("x", var(VariableType::Unknown, Some("K"))),
            ],
            vec![ddt("x", Expr::Variable("gain".to_string()))],
        );
        let mut subsystems = IndexMap::new();
        subsystems.insert("inner".to_string(), crate::types::Subsystem::inline(inner));
        let wrap = Model {
            subsystems: Some(subsystems),
            ..Default::default()
        };

        let mut models = IndexMap::new();
        models.insert("Src".to_string(), src);
        models.insert("Wrap".to_string(), wrap);

        EsmFile {
            models: Some(models),
            coupling: Some(vec![CouplingEntry::VariableMap {
                from: "Src.T".to_string(),
                to: to_endpoint.to_string(),
                transform: VariableMapTransform::Named("param_to_var".to_string()),
                factor: None,
                lifting: None,
                description: None,
            }]),
            ..test_file()
        }
    }

    // A `to` endpoint reaching INTO a subsystem resolves by its FULL dot path:
    // the nested parameter is promoted away and the nested equation that read
    // it now reads the source. This is issue #198 item 1's first shape, and it
    // is the case a two-segment endpoint resolver cannot express.
    #[test]
    fn test_variable_map_into_subsystem_parameter_resolves() {
        let flat = flatten(&subsystem_map_file("Wrap.inner.gain")).expect("flattens");
        assert!(
            !flat.parameters.contains_key("Wrap.inner.gain"),
            "the nested target must be promoted away, got {:?}",
            flat.parameters.keys().collect::<Vec<_>>()
        );
        let rhs = &flat
            .equations
            .iter()
            .find(|e| {
                matches!(&e.lhs, Expr::Operator(n) if n.op == "D"
                && n.args.first() == Some(&Expr::Variable("Wrap.inner.x".to_string())))
            })
            .expect("the nested ODE survives")
            .rhs;
        assert_eq!(*rhs, Expr::Variable("Src.T".to_string()));
    }

    // The same edge spelled with a MISSING segment (`Wrap.gain` for a
    // parameter that lives at `Wrap.inner.gain`) resolves to nothing. It used
    // to flatten cleanly with the coupling silently dropped — the target kept
    // its declared default and nothing downstream could tell "applied" from
    // "ignored" (issue #198 item 1's third shape).
    #[test]
    fn test_variable_map_unresolved_to_endpoint_errors() {
        match flatten(&subsystem_map_file("Wrap.gain")).unwrap_err() {
            FlattenError::VariableMapUnresolvedEndpoint {
                side, endpoint, to, ..
            } => {
                assert_eq!(side, "to");
                assert_eq!(endpoint, "Wrap.gain");
                assert_eq!(to, "Wrap.gain");
            }
            other => panic!("expected VariableMapUnresolvedEndpoint, got {other:?}"),
        }
    }

    // A `from` that resolves to nothing is the NaN half: the substitution runs
    // regardless, so every consumer of `to` was rewritten to a name no table
    // binds and the run produced NaN rather than a diagnostic.
    #[test]
    fn test_variable_map_unresolved_from_endpoint_errors() {
        let mut file = subsystem_map_file("Wrap.inner.gain");
        if let Some(CouplingEntry::VariableMap { from, .. }) =
            file.coupling.as_mut().and_then(|c| c.first_mut())
        {
            *from = "Src.Nope.T".to_string();
        }
        match flatten(&file).unwrap_err() {
            FlattenError::VariableMapUnresolvedEndpoint { side, endpoint, .. } => {
                assert_eq!(side, "from");
                assert_eq!(endpoint, "Src.Nope.T");
            }
            other => panic!("expected VariableMapUnresolvedEndpoint, got {other:?}"),
        }
    }

    // C2: a pointwise-lift merged ODE whose operator makearray carries no
    // full-rank interior-stencil `index(...)` gather cannot resolve its grid
    // loop variables, and now surfaces DimensionPromotion (the reserved variant,
    // reused here for cross-binding parity) rather than the removed
    // PointwiseLiftFailed.
    #[test]
    fn test_pointwise_lift_failure_yields_dimension_promotion() {
        let makearray = Expr::operator(ExpressionNode {
            op: "makearray".to_string(),
            regions: Some(vec![vec![[
                crate::types::RegionBound::Int(1),
                crate::types::RegionBound::Int(3),
            ]]]),
            // Constant body — no `index(C, i)` interior stencil to read loops from.
            args: vec![Expr::Number(0.0)],
            ..Default::default()
        });
        let mut equations = vec![FlatEq::authored(
            ddt("C", makearray),
            TermOrigin::Component {
                component: "M".to_string(),
            },
        )];
        let mut lifted_shapes: IndexMap<String, Vec<i64>> = IndexMap::new();
        let mut state_variables: IndexMap<String, ModelVariable> = IndexMap::new();
        state_variables.insert("C".to_string(), var(VariableType::Unknown, None));
        let mut index_sets: IndexMap<String, IndexSet> = IndexMap::new();
        let lift = TestLift {
            lifted_shapes: &mut lifted_shapes,
            state_variables: &mut state_variables,
            var_shapes: &HashMap::new(),
            read_shapes: &HashMap::new(),
            index_sets: &mut index_sets,
        };
        let err = apply_pointwise_lift(&mut equations, lift).unwrap_err();
        match err {
            FlattenError::DimensionPromotion { message } => {
                assert!(message.contains("pointwise lift"), "message: {message}");
                assert!(message.contains("'C'"), "message: {message}");
            }
            other => panic!("expected DimensionPromotion, got {other:?}"),
        }
    }

    /// The lift's inputs as the unit tests below set them up: the declared
    /// shapes double as the operands read per cell.
    struct TestLift<'a> {
        lifted_shapes: &'a mut IndexMap<String, Vec<i64>>,
        state_variables: &'a mut IndexMap<String, ModelVariable>,
        var_shapes: &'a HashMap<String, Vec<String>>,
        read_shapes: &'a HashMap<String, Vec<String>>,
        index_sets: &'a mut IndexMap<String, IndexSet>,
    }

    /// Plan and rewrite the pointwise lift over `equations` alone, with no
    /// parameters, observeds or coupling entries.
    fn apply_pointwise_lift(
        equations: &mut [FlatEq],
        lift: TestLift<'_>,
    ) -> Result<(), FlattenError> {
        let empty: IndexMap<String, ModelVariable> = IndexMap::new();
        let refs = crate::operator_refs::OperatorRegistry::default();
        let plan = plan_pointwise_lift(
            equations,
            PointwiseLift {
                lifted_shapes: lift.lifted_shapes,
                state_variables: lift.state_variables,
                parameters: &empty,
                observed_variables: &empty,
                var_shapes: lift.var_shapes,
                index_sets: lift.index_sets,
                no_operator_route: &HashSet::new(),
                masks: &HashMap::new(),
                refs: &refs,
            },
        )?;
        let Some(lifted) = plan else {
            return Ok(());
        };
        let mut read_shapes = lift.read_shapes.clone();
        read_shapes.extend(lifted.axes.iter().map(|(k, v)| (k.clone(), v.clone())));
        rewrite_lifted_equations(
            equations,
            &lifted,
            &read_shapes,
            &refs,
            &mut IndexMap::new(),
            lift.index_sets,
        )
    }

    fn interval(size: i64) -> IndexSet {
        IndexSet {
            kind: "interval".to_string(),
            size: Some(size),
            records: None,
            members: None,
            from_faq: None,
            member_factor: None,
            of: None,
            offsets: None,
            values: None,
        }
    }

    // `lift_axis_names` walks every expression-bearing child through
    // `for_each_child`: a gather that sits only in an faq's `filter` (never
    // in `args`/`expr`/`values`) still names the dimension's index set.
    #[test]
    fn lift_axis_names_reads_a_gather_in_a_filter() {
        let gather = Expr::operator(ExpressionNode {
            op: "index".to_string(),
            args: vec![
                Expr::Variable("u".to_string()),
                Expr::Variable("i".to_string()),
            ],
            ..Default::default()
        });
        let filter = Expr::operator(ExpressionNode {
            op: ">".to_string(),
            args: vec![gather, Expr::Number(0.0)],
            ..Default::default()
        });
        let faq = Expr::operator(ExpressionNode {
            op: "faq".to_string(),
            expr: Some(Box::new(Expr::Number(1.0))),
            filter: Some(Box::new(filter)),
            output_idx: Some(vec![]),
            ..Default::default()
        });
        let ma = ExpressionNode {
            op: "makearray".to_string(),
            regions: Some(vec![vec![[
                crate::types::RegionBound::Int(1),
                crate::types::RegionBound::Int(3),
            ]]]),
            values: Some(vec![faq]),
            ..Default::default()
        };
        let var_shapes: HashMap<String, Vec<String>> =
            HashMap::from([("u".to_string(), vec!["x".to_string()])]);
        let mut index_sets: IndexMap<String, IndexSet> = IndexMap::new();
        index_sets.insert("x".to_string(), interval(3));
        // A second size-3 set, so the size fallback could not pick `x` alone.
        index_sets.insert("y".to_string(), interval(3));
        let mas = [(std::sync::Arc::new(ma), crate::operator_refs::Frame::root())];
        let named = lift_axis_names(
            &mas,
            &["i".to_string()],
            &[3],
            &var_shapes,
            &index_sets,
            &crate::operator_refs::OperatorRegistry::default(),
        );
        assert_eq!(named, vec![Some("x".to_string())]);
    }

    // A state that already declares a non-empty `shape` is not lifted: its
    // equation stays as written and its declared shape stands (Julia
    // `_pointwise_lifted_species`).
    #[test]
    fn pointwise_lift_skips_a_state_with_a_declared_shape() {
        let gather = Expr::operator(ExpressionNode {
            op: "index".to_string(),
            args: vec![
                Expr::Variable("C".to_string()),
                Expr::Variable("i".to_string()),
            ],
            ..Default::default()
        });
        let makearray = Expr::operator(ExpressionNode {
            op: "makearray".to_string(),
            regions: Some(vec![vec![[
                crate::types::RegionBound::Int(1),
                crate::types::RegionBound::Int(3),
            ]]]),
            values: Some(vec![gather]),
            ..Default::default()
        });
        let original = ddt("C", makearray);
        let mut equations = vec![FlatEq::authored(
            original.clone(),
            TermOrigin::Component {
                component: "M".to_string(),
            },
        )];
        let mut state_variables: IndexMap<String, ModelVariable> = IndexMap::new();
        state_variables.insert(
            "C".to_string(),
            ModelVariable {
                shape: Some(vec!["x".to_string()]),
                ..var(VariableType::Unknown, None)
            },
        );
        let mut lifted_shapes: IndexMap<String, Vec<i64>> = IndexMap::new();
        let mut index_sets: IndexMap<String, IndexSet> = IndexMap::new();
        index_sets.insert("x".to_string(), interval(3));
        let lift = TestLift {
            lifted_shapes: &mut lifted_shapes,
            state_variables: &mut state_variables,
            var_shapes: &HashMap::new(),
            read_shapes: &HashMap::new(),
            index_sets: &mut index_sets,
        };
        apply_pointwise_lift(&mut equations, lift).unwrap();
        assert!(lifted_shapes.is_empty());
        assert_eq!(
            state_variables["C"].shape,
            Some(vec!["x".to_string()]),
            "declared shape must stand"
        );
        assert_eq!(
            serde_json::to_value(&equations[0].eq).unwrap(),
            serde_json::to_value(&original).unwrap(),
            "the equation must not be lifted"
        );
    }

    /// Lift `D(C) = wrap(<2-D operator makearray over x × y>)`, with the
    /// declared index sets x (2), y (3) and z (4) and the given shaped
    /// variables, and return the lifted right-hand side's `faq` body.
    fn lift_2d(
        wrap: impl Fn(Expr) -> Expr,
        shapes: &[(&str, &[&str])],
    ) -> Result<serde_json::Value, FlattenError> {
        let v = |n: &str| Expr::Variable(n.to_string());
        let makearray = Expr::operator(ExpressionNode {
            op: "makearray".to_string(),
            regions: Some(vec![vec![
                [
                    crate::types::RegionBound::Int(1),
                    crate::types::RegionBound::Int(2),
                ],
                [
                    crate::types::RegionBound::Int(1),
                    crate::types::RegionBound::Int(3),
                ],
            ]]),
            values: Some(vec![Expr::operator(ExpressionNode {
                op: "index".to_string(),
                args: vec![v("C"), v("i"), v("j")],
                ..Default::default()
            })]),
            ..Default::default()
        });
        let mut equations = vec![FlatEq::authored(
            ddt("C", wrap(makearray)),
            TermOrigin::Component {
                component: "M".to_string(),
            },
        )];
        let mut state_variables: IndexMap<String, ModelVariable> = IndexMap::new();
        state_variables.insert("C".to_string(), var(VariableType::Unknown, None));
        let var_shapes: HashMap<String, Vec<String>> = shapes
            .iter()
            .map(|(n, sh)| (n.to_string(), sh.iter().map(|a| a.to_string()).collect()))
            .collect();
        let mut lifted_shapes: IndexMap<String, Vec<i64>> = IndexMap::new();
        let mut index_sets: IndexMap<String, IndexSet> = IndexMap::new();
        index_sets.insert("x".to_string(), interval(2));
        index_sets.insert("y".to_string(), interval(3));
        index_sets.insert("z".to_string(), interval(4));
        let lift = TestLift {
            lifted_shapes: &mut lifted_shapes,
            state_variables: &mut state_variables,
            var_shapes: &var_shapes,
            read_shapes: &var_shapes,
            index_sets: &mut index_sets,
        };
        apply_pointwise_lift(&mut equations, lift)?;
        assert_eq!(lifted_shapes["C"], vec![2, 3]);
        assert_eq!(
            state_variables["C"].shape,
            Some(vec!["x".into(), "y".into()])
        );
        let rhs = serde_json::to_value(&equations[0].eq.rhs).unwrap();
        assert_eq!(rhs["op"], "faq");
        Ok(rhs["expr"].clone())
    }

    /// `makearray / <operand>`.
    fn over(operand: Expr) -> impl Fn(Expr) -> Expr {
        move |ma| {
            Expr::operator(ExpressionNode {
                op: "/".to_string(),
                args: vec![ma, operand.clone()],
                ..Default::default()
            })
        }
    }

    fn gather(args: &[&str]) -> serde_json::Value {
        serde_json::json!({"op": "index", "args": args})
    }

    fn lift_message(err: FlattenError) -> String {
        match err {
            FlattenError::DimensionPromotion { message } => message,
            other => panic!("expected DimensionPromotion, got {other:?}"),
        }
    }

    // A variable that already lives on the lift grid (here an air mass `m` the
    // merged right-hand side divides by) is read per cell inside the lifted
    // body. Left bare it would be a whole-array read inside the per-cell `faq`.
    #[test]
    fn pointwise_lift_indexes_a_shaped_operand() {
        let body = lift_2d(over(Expr::Variable("m".into())), &[("m", &["x", "y"])]).unwrap();
        assert_eq!(body["args"][1], gather(&["m", "i", "j"]), "{body}");
    }

    // Operands align by index-set NAME (esm-spec §4.3.4): a lower-rank operand
    // is read at the loops of the index sets it declares and replicates along
    // the rest, rather than taking every loop positionally.
    #[test]
    fn pointwise_lift_gathers_a_lower_rank_operand_by_name() {
        let body = lift_2d(over(Expr::Variable("p".into())), &[("p", &["y"])]).unwrap();
        assert_eq!(body["args"][1], gather(&["p", "j"]), "{body}");
    }

    // A permuted shape transposes: `[y, x]` is read at `(j, i)`, not `(i, j)`.
    #[test]
    fn pointwise_lift_gathers_a_permuted_operand_by_name() {
        let body = lift_2d(over(Expr::Variable("m".into())), &[("m", &["y", "x"])]).unwrap();
        assert_eq!(body["args"][1], gather(&["m", "j", "i"]), "{body}");
    }

    // An axis the grid is not shaped over (a staggered or differently sized
    // index set) has no loop to read it at, so the lift refuses rather than
    // reading the wrong cell.
    #[test]
    fn pointwise_lift_refuses_an_operand_on_a_foreign_index_set() {
        for shape in [&["x", "z"][..], &["z"][..]] {
            let err = lift_2d(over(Expr::Variable("f".into())), &[("f", shape)]).unwrap_err();
            let message = lift_message(err);
            assert!(message.contains("'f'"), "{message}");
            assert!(message.contains("index set 'z'"), "{message}");
        }
    }

    // A whole-array shape op has no per-cell reading of its operand, so the
    // lift refuses instead of gathering one cell into it.
    #[test]
    fn pointwise_lift_refuses_an_operand_of_a_whole_array_op() {
        let reshaped = Expr::operator(ExpressionNode {
            op: "reshape".to_string(),
            args: vec![Expr::Variable("m".into())],
            shape: Some(vec![6]),
            ..Default::default()
        });
        let err = lift_2d(over(reshaped), &[("m", &["x", "y"])]).unwrap_err();
        let message = lift_message(err);
        assert!(
            message.contains("'m'") && message.contains("'reshape'"),
            "{message}"
        );
    }

    // Two `ic(x)` equations for the same state leave nothing to say which one
    // holds, so `field_ics` classification refuses (esm-libraries-spec §4.7.5
    // step 4).
    #[test]
    fn duplicate_field_ic_is_a_conflicting_derivative() {
        let ic_eq = |rhs: f64| {
            FlatEq::authored(
                Equation {
                    lhs: Expr::operator(ExpressionNode {
                        op: "ic".to_string(),
                        args: vec![Expr::Variable("Chem.c".to_string())],
                        ..Default::default()
                    }),
                    rhs: Expr::Number(rhs),
                    comment: None,
                },
                TermOrigin::Component {
                    component: "Chem".to_string(),
                },
            )
        };
        let mut parts = assemble_output(Vec::new());
        parts.equations = vec![ic_eq(1.0), ic_eq(2.0)];
        let err = extract_field_ics(&mut parts, &IndexMap::new()).unwrap_err();
        assert_eq!(err.code(), Some("conflicting_derivative"));
        match err {
            FlattenError::ConflictingDerivative { species, message } => {
                assert_eq!(species, vec!["Chem.c".to_string()]);
                assert!(
                    message.contains("more than one explicit initial condition"),
                    "message: {message}"
                );
            }
            other => panic!("expected ConflictingDerivative, got {other:?}"),
        }
    }

    // Bug F regression: the unlowered-operator gate must descend into
    // expression-bearing sidecar fields, not merely `args`. A spatial op
    // buried in an `aggregate.expr` body — unreachable from `args` — previously
    // escaped `reject_spatial_operators` entirely. It must now be rejected with
    // the byte-identical `UnloweredOperator` diagnostic.
    #[test]
    fn test_reject_spatial_operator_hidden_in_aggregate_body() {
        let d_y = Expr::operator(ExpressionNode {
            op: "D".to_string(),
            args: vec![Expr::Variable("u".to_string())],
            wrt: Some("y".to_string()),
            ..Default::default()
        });
        let aggregate = Expr::operator(ExpressionNode {
            op: "faq".to_string(),
            // Nothing reachable through `args`; the op lives only in `expr`.
            args: vec![],
            expr: Some(Box::new(d_y)),
            output_idx: Some(vec!["i".to_string()]),
            reduce: Some("+".to_string()),
            ..Default::default()
        });
        let err = reject_spatial_operators(&aggregate).unwrap_err();
        assert!(
            matches!(&err, FlattenError::UnloweredOperator { op } if op == "D"),
            "expected UnloweredOperator{{D}}, got {err:?}"
        );

        // A spatial `D` (wrt a spatial axis) hidden in a `filter` predicate is
        // likewise caught now that recursion goes through `for_each_child`.
        let spatial_d = Expr::operator(ExpressionNode {
            op: "D".to_string(),
            args: vec![Expr::Variable("u".to_string())],
            wrt: Some("x".to_string()),
            ..Default::default()
        });
        let filtered = Expr::operator(ExpressionNode {
            op: "faq".to_string(),
            args: vec![Expr::Variable("w".to_string())],
            filter: Some(Box::new(spatial_d)),
            reduce: Some("+".to_string()),
            ..Default::default()
        });
        let err = reject_spatial_operators(&filtered).unwrap_err();
        assert!(
            matches!(&err, FlattenError::UnloweredOperator { op } if op == "D"),
            "expected UnloweredOperator{{D}}, got {err:?}"
        );
    }

    // Bug E regression: `namespace_expr_scoped` must namespace variable
    // references inside an aggregate grouping `key` (a sidecar the previous
    // hand-rolled field enumeration omitted), while still honoring the bound
    // loop indices introduced by `output_idx`.
    #[test]
    fn test_namespace_expr_covers_aggregate_key() {
        let key = Expr::operator(ExpressionNode {
            op: "+".to_string(),
            args: vec![
                // A model variable — must be namespaced.
                Expr::Variable("region".to_string()),
                // A bound loop index — must stay bare.
                Expr::Variable("i".to_string()),
            ],
            ..Default::default()
        });
        let aggregate = Expr::operator(ExpressionNode {
            op: "faq".to_string(),
            args: vec![Expr::Variable("w".to_string())],
            output_idx: Some(vec!["i".to_string()]),
            key: Some(Box::new(key)),
            reduce: Some("+".to_string()),
            ..Default::default()
        });
        let locals = HashSet::from(["w".to_string(), "region".to_string()]);
        let out = namespace_expr(&aggregate, "sys", &HashSet::new(), &locals);
        match out {
            Expr::Operator(node) => {
                assert_eq!(node.args[0], Expr::Variable("sys.w".to_string()));
                let key = node.key.clone().expect("aggregate key preserved");
                match *key {
                    Expr::Operator(k) => {
                        assert_eq!(k.args[0], Expr::Variable("sys.region".to_string()));
                        assert_eq!(k.args[1], Expr::Variable("i".to_string()));
                    }
                    other => panic!("expected operator key, got {other:?}"),
                }
            }
            other => panic!("expected operator node, got {other:?}"),
        }
    }

    #[test]
    fn observed_named_axes_specializes_template_ranges_per_reference() {
        let apply = |axis: &str| {
            serde_json::json!({"op": "apply_operator", "args": [], "name": "forward",
                              "bindings": {"target": axis}})
        };
        let doc = serde_json::json!({
            "esm": "2.4.0",
            "metadata": {"name": "Template range axes"},
            "index_sets": {
                "rows": {"kind": "interval", "size": 2},
                "columns": {"kind": "interval", "size": 3}
            },
            "models": {"M": {
                "operators": {
                    "positions": {"params": ["axis"], "body": {
                        "op": "faq", "args": [], "output_idx": ["k"],
                        "ranges": {"k": {"from": "axis"}}, "expr": "k"
                    }},
                    "forward": {"params": ["target"], "body": {
                        "op": "apply_operator", "args": [], "name": "positions",
                        "bindings": {"axis": "target"}
                    }}
                },
                "variables": {
                    "row_positions": {"type": "unknown"},
                    "column_positions": {"type": "unknown"}
                },
                "equations": [
                    {"lhs": "row_positions", "rhs": apply("rows")},
                    {"lhs": "column_positions", "rhs": apply("columns")}
                ]
            }}
        });
        let file = crate::parse::load_string(&doc.to_string()).expect("loads");
        let axes = flatten(&file).expect("flattens").observed_named_axes();
        assert_eq!(axes["M.row_positions"], ["rows"]);
        assert_eq!(axes["M.column_positions"], ["columns"]);
    }

    #[test]
    fn observed_named_axes_reads_both_indexed_definition_frames() {
        let index = |name: &str| serde_json::json!({"op": "index", "args": [name, "k"]});
        let frame = |axis: &str, body: serde_json::Value| {
            serde_json::json!({"op": "faq", "args": [], "output_idx": ["k"],
                              "ranges": {"k": {"from": axis}}, "expr": body})
        };
        let doc = serde_json::json!({
            "esm": "2.4.0",
            "metadata": {"name": "Indexed observed axes"},
            "index_sets": {
                "rows": {"kind": "interval", "size": 2},
                "columns": {"kind": "interval", "size": 3}
            },
            "models": {"M": {
                "variables": {
                    "bare": {"type": "unknown"},
                    "wrapped": {"type": "unknown"},
                    "combined": {"type": "unknown"}
                },
                "equations": [
                    {"lhs": index("bare"), "rhs": frame("rows", serde_json::json!("k"))},
                    {"lhs": frame("columns", index("wrapped")), "rhs": 2},
                    {"lhs": "combined", "rhs": {"op": "+", "args": ["wrapped", "bare"]}}
                ]
            }}
        });
        let file = crate::parse::load_string(&doc.to_string()).expect("loads");
        let axes = flatten(&file).expect("flattens").observed_named_axes();
        assert_eq!(axes["M.bare"], ["rows"]);
        assert_eq!(axes["M.wrapped"], ["columns"]);
        assert_eq!(axes["M.combined"], ["columns", "rows"]);
    }

    /// esm-spec §4.3.4: an unshaped variable whose `ifelse` arms differ in
    /// rank is BUILT at the array arm's shape, and a chain through it is too.
    /// Neither the loaded document nor the flattened system records that
    /// shape (esm-libraries-spec §4.7.5: flatten changes only a lifted state's
    /// `shape`), so saving either writes none — as Julia's flattened system
    /// does not.
    #[test]
    fn flatten_keeps_an_unshaped_mixed_ifelse_unshaped() {
        let doc = serde_json::json!({
            "esm": "2.0.0",
            "metadata": {"name": "mixed_ifelse"},
            "index_sets": {"cell": {"kind": "interval", "size": 3}},
            "models": {"M": {
                "variables": {
                    "lev": {"type": "parameter", "default": 1.0},
                    "F": {"type": "parameter", "shape": ["cell"], "default": 1.5},
                    "X": {"type": "unknown"},
                    "Y": {"type": "unknown"},
                    "S": {"type": "unknown", "shape": []}
                },
                "equations": [
                    {"lhs": "X", "rhs": {"op": "ifelse", "args": [
                        {"op": "<", "args": ["lev", 2.0]},
                        {"op": "*", "args": ["F", 2.0]}, 0.0]}},
                    {"lhs": "Y", "rhs": {"op": "ifelse", "args": [
                        {"op": ">", "args": ["t", 2.0]}, "X", 0.0]}},
                    {"lhs": "S", "rhs": {"op": "ifelse", "args": [
                        {"op": "<", "args": ["lev", 2.0]}, "F", 0.0]}}
                ]
            }}
        });
        let file = crate::parse::load_string(&doc.to_string()).expect("loads");
        let flat = flatten(&file).expect("flattens");
        let shape = |n: &str| flat.observed_variables[n].shape.clone();
        assert_eq!(shape("M.X"), None);
        assert_eq!(shape("M.Y"), None);
        assert_eq!(shape("M.S"), Some(vec![]));
        // The shapes a build gives them.
        let mut model = crate::simulate_array::model_from_flattened(&flat);
        assert_eq!(model.variables["M.X"].shape, None);
        let index_sets: HashMap<String, IndexSet> = flat
            .index_sets
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let built = crate::simulate_array::apply_shape_rewrites(&mut model, &index_sets, None)
            .expect("promote");
        let cell = vec!["cell".to_string()];
        assert_eq!(built.built_axes("M.X"), Some(cell.as_slice()));
        assert_eq!(built.built_axes("M.Y"), Some(cell.as_slice()));
        assert_eq!(built.built_axes("M.S"), None);
        assert_eq!(model.variables["M.X"].shape.as_ref(), Some(&cell));
        assert_eq!(model.variables["M.Y"].shape.as_ref(), Some(&cell));
        // The flattened system round-trips through JSON with no `shape` on X/Y.
        let flat_json = serde_json::to_value(&flat).expect("serializes");
        for name in ["M.X", "M.Y"] {
            let shape = &flat_json["observed_variables"][name]["shape"];
            assert!(shape.is_null(), "{name}: {shape}");
        }
        let back: FlattenedSystem = serde_json::from_value(flat_json).expect("deserializes");
        assert_eq!(back.observed_variables["M.X"].shape, None);
        let saved: serde_json::Value =
            serde_json::from_str(&crate::serialize::to_json(&file).expect("saves")).unwrap();
        assert!(
            saved["models"]["M"]["variables"]["X"]
                .get("shape")
                .is_none()
        );
    }

    /// The merged registry holds every definition's body in the expression
    /// form serialization writes (CONFORMANCE §5.5.3.1), as the Julia
    /// binding's does: an integral number the source spells `2.0` is `2`.
    #[test]
    fn registry_bodies_have_canonical_numbers() {
        let doc = serde_json::json!({
            "esm": "2.4.0",
            "metadata": {"name": "canon"},
            "models": {"M": {
                "operators": {"halve": {"params": ["x"],
                    "body": {"op": "*", "args": [0.5, "x", 2.0, {"op": "-", "args": ["x", 0.0]}]}}},
                "variables": {"u": {"type": "unknown", "default": 1.0}},
                "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                    "rhs": {"op": "apply_operator", "args": [], "name": "halve",
                            "bindings": {"x": "u"}}}]
            }}
        });
        let file = crate::parse::load_string(&doc.to_string()).expect("loads");
        let flat = flatten(&file).expect("flattens");
        assert_eq!(
            flat.template_registry["halve"]["body"],
            serde_json::json!({"op": "*", "args": [0.5, "x", 2, {"op": "-", "args": ["x", 0]}]})
        );
    }
}
