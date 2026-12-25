//! Build-time error type shared by the simulate pipeline and the non-gated
//! `faq` / `join` resolution passes.
//!
//! [`CompileError`] lives in its own module rather than inside `simulate`
//! because `simulate` (and `simulate_array`) are `#[cfg(not(target_arch =
//! "wasm32"))]` — they pull in the native ODE backend. The `faq` and
//! `join` modules surface build-time resolution failures as `CompileError`
//! but are compiled on every target, including `wasm32-unknown-unknown`.
//! Keeping the type here lets those modules compile for WASM while `simulate`
//! re-exports it unchanged for the native API (`crate::simulate::CompileError`).

use crate::flatten::{FlattenError, FlattenedSystem};
use thiserror::Error;

/// Errors raised when building a compiled model from a flattened system.
#[derive(Error, Debug)]
pub enum CompileError {
    /// A model construct this evaluator cannot run: a continuous or discrete
    /// event, an implicit equation (an equation whose LHS is an expression
    /// rather than an unknown, `D(unknown)` or `ic(unknown)`), or a Wiener-noise
    /// parameter. esm-spec §9.6.6
    /// `unsupported_construct`.
    ///
    /// Refused at build rather than skipped: a model run without its event, or
    /// without its residual solved, reports a wrong answer, and nothing in that
    /// answer says a construct was dropped.
    #[error(
        "{code}: {construct} {detail} is not supported by the {evaluator}; \
         refusing the build rather than running the model without it (esm-spec §9.6.6)",
        code = crate::diagnostic::codes::UNSUPPORTED_CONSTRUCT
    )]
    UnsupportedConstruct {
        /// Which construct: [`CONTINUOUS_EVENT`], [`DISCRETE_EVENT`],
        /// [`IMPLICIT_EQUATION`], [`INDEXED_LHS`], [`SPLIT_DEFINITION`],
        /// [`STEPPED_RANGE`] or [`WIENER_NOISE`].
        construct: &'static str,
        /// Which evaluator refused it, e.g. `"Rust array evaluator"`.
        evaluator: &'static str,
        /// The offending instance: an event's name, or an equation's LHS.
        detail: String,
    },

    /// One unknown carries BOTH a derivative equation and a bare-LHS one
    /// (esm-spec §4.9.4 `equation_count_mismatch`).
    ///
    /// §4.9.4 counts an equation against the unknowns "whichever form its LHS
    /// takes", so `D(x) ~ f` beside `x ~ g` is two equations binding one
    /// unknown: the document is unbalanced, and `validate` reports exactly
    /// that. This crate used to tie-break in favour of the derivative, which
    /// integrates a system free of a constraint the file declares and reports
    /// the trajectory as the answer. The build is the other place that same
    /// document arrives, so it refuses under the same code.
    #[error(
        "{code}: unknown '{name}' is defined twice — by `{differential}` and by \
         `{algebraic}`. esm-spec §4.9.4 counts an equation whichever form its LHS \
         takes, so this system has one more equation than it has unknowns to bind; \
         keeping the derivative and dropping the constraint would run a model the \
         document does not describe. Remove one of the two definitions.",
        code = crate::diagnostic::codes::EQUATION_COUNT_MISMATCH
    )]
    DoublyDefinedUnknown {
        /// The unknown both equations define, spelled as the system spells it.
        name: String,
        /// The derivative equation, rendered `lhs ~ rhs`.
        differential: String,
        /// The competing bare-LHS equation, rendered `lhs ~ rhs`.
        algebraic: String,
    },

    /// The chosen compiler cannot run one of this document's rules
    /// (esm-spec §9.6.6 `compiler_refused_rule`, esm-libraries-spec §2.5.10).
    ///
    /// Raised at CONSTRUCTION, naming the compiler, the rule — an equation or
    /// an observed, component-qualified — the cadence tier the rule would have
    /// run at, and the DEEPEST decline reason reached while trying to lower
    /// it. A refusal, never a fallback: the compiler does not run that rule on
    /// a slower path, because a caller who asked for a compiled program and
    /// got a tree walk has no way to find that out.
    #[error(
        "{code}: compiler '{compiler}' cannot run the {tier}-cadence {kind} '{rule}': {reason}. \
         `native` is strict (esm-libraries-spec §2.5.10) — it refuses rather than demoting the \
         rule to the per-cell oracle; build with `compiler: Some(Compiler::Interpreter)` to run \
         this document on the reference evaluator",
        code = crate::diagnostic::codes::COMPILER_REFUSED_RULE
    )]
    CompilerRefusedRule {
        /// The vocabulary spelling of the compiler that refused.
        compiler: &'static str,
        /// `"observed"` or `"state derivative"`.
        kind: &'static str,
        /// The rule, component-qualified.
        rule: String,
        /// The cadence tier the rule would have run at: `"const"`,
        /// `"discrete"` or `"continuous"`.
        tier: &'static str,
        /// The deepest decline reason reached while trying to lower it.
        reason: String,
    },

    /// The flattened system contains a feature the v1 simulator does not support
    /// (e.g. a join over data-derived columns).
    #[error("Unsupported feature '{feature}': {message}")]
    UnsupportedFeatureError {
        /// Feature name (e.g. `"value-equality join over data-derived columns"`).
        feature: String,
        /// Why this is rejected and what to do about it.
        message: String,
    },

    /// The flattened system still carries a spatial independent variable — a
    /// spatial operator that was never discretized into a `faq` stencil.
    /// Discretized PDEs fold their spatial axis into array dimensions, leaving
    /// `independent_variables == ["t"]`, and simulate fine.
    #[error(
        "Unsupported dimensionality {independent_variables:?}: the simulator integrates systems whose only independent variable is time (independent_variables == [\"t\"]). A remaining spatial independent variable means a spatial operator was not discretized — apply the discretization template (an `operators` `match` rewrite) that lowers it to a `faq` stencil, then simulate. Discretized PDEs run natively in this backend."
    )]
    UnsupportedDimensionalityError {
        /// The actual independent variables found.
        independent_variables: Vec<String>,
    },

    /// The interpreter could not build a callable representation of the
    /// flattened equations.
    #[error("Interpreter build failed: {details}")]
    InterpreterBuildError {
        /// Human-readable failure description.
        details: String,
    },

    /// A build refusal that carries a diagnostic code, rendered exactly as
    /// [`CompileError::InterpreterBuildError`] is: `details` spells the code
    /// in its own text, and [`CompileError::code`] returns it.
    #[error("Interpreter build failed: {details}")]
    CodedBuildError {
        /// The diagnostic code (a `crate::diagnostic::codes` value, or a
        /// binding code such as `E_TREEWALK_JOIN_OVERLAP`).
        code: &'static str,
        /// Human-readable failure description.
        details: String,
    },

    /// A rewrite-target operator (a spatial / right-hand-side `D`, or a user
    /// op) survived the
    /// lowering fixpoint into an evaluation position (esm-spec §4.2 / §9.6.8).
    /// Such ops carry NO evaluator: a discretization `match` rewrite rule MUST
    /// lower them to a `faq` / `makearray` stencil before evaluation.
    /// The gate fires here — before evaluation, not at load — with the uniform
    /// `unlowered_operator` code that supersedes the former per-binding
    /// `UnreachableSpatialOperatorError` / `UnsupportedDimensionality` errors.
    /// Silently producing zeros (the previous behavior) would mask a broken
    /// pipeline. This format ships no discretization rules — they live in
    /// EarthSciDiscretizations.
    #[error(
        "unlowered_operator: rewrite-target operator '{op}'{why} reached evaluation without \
         being lowered to a stencil by a rewrite rule (esm-spec §4.2 / §9.6.8). Discretization \
         rules live in EarthSciDiscretizations, not this format."
    )]
    UnloweredOperatorError {
        /// The offending operator name (e.g. `"D"` or a user op's name).
        op: String,
        /// For an unresolved call of a defined operator, each definition of it
        /// in scope and why it was not eligible at this call, or that none is
        /// (a placeholder), as ` (…)` (esm-spec §9.6.6); empty otherwise.
        why: String,
    },

    /// An evaluable-core operator (esm-spec §4.2) applied to the wrong number
    /// of arguments — e.g. `atan2` with one argument, or `min` with fewer than
    /// two. The schema cannot express per-operator arity (`args` is
    /// `minItems: 0`), so this is the gate that keeps a malformed-but-
    /// schema-valid node out of the evaluators, where it would otherwise either
    /// panic on an out-of-bounds index or — worse — be silently assigned two
    /// different values by the per-cell oracle and the tape.
    /// See [`crate::op_registry`].
    #[error(
        "invalid_operator_arity: operator '{op}' takes {expected} argument(s), got {got} \
         (esm-spec §4.2)"
    )]
    InvalidOperatorArity {
        /// The offending operator name (e.g. `"atan2"`).
        op: String,
        /// How many arguments the node actually carried.
        got: usize,
        /// What the spec says the operator takes (e.g. `"exactly 2"`).
        expected: String,
    },

    /// A `makearray` node whose `regions` are malformed (esm-spec §4.3.2):
    /// ragged, or a bound pair inverted beyond the legal empty spelling
    /// `stop == start - 1` (`makearray_region_inverted`), or a non-empty
    /// region starting below position 1 (`makearray_region_out_of_range`).
    #[error("{code}: {reason} (esm-spec §4.3.2)")]
    MakearrayRegionInvalid {
        /// The diagnostic code.
        code: &'static str,
        /// What is wrong with the regions.
        reason: String,
    },

    /// A `broadcast` node whose `fn` field is absent or does not name a scalar
    /// operator (esm-spec §4.3.4). `broadcast` is the one op whose OPERATOR is
    /// data — the node says `broadcast`, the arithmetic is named by a sibling
    /// string — and nothing used to check that string, so a typo'd or missing
    /// `fn` was silently evaluated as `+` (issue #101).
    #[error("invalid_broadcast_fn: {reason}")]
    InvalidBroadcastFn {
        /// Why the `fn` is rejected.
        reason: String,
    },

    /// An evaluable-core operator (esm-spec §4.2) that this interpreter has no
    /// evaluation rule for reached the evaluator.
    ///
    /// These ops are legal in an AST but are *eliminated before* the per-cell
    /// evaluator ever runs: the build-time query op `distinct` is resolved by
    /// [`crate::value_invention`], and the form/lowering ops (`ic`, `enum`,
    /// `apply_expression_template`) are consumed by
    /// their respective lowering passes. One arriving at the evaluator means the
    /// pipeline is broken.
    ///
    /// It is reported rather than evaluated to a NaN sentinel: a silent NaN is
    /// indistinguishable from a legitimate numerical result and would propagate
    /// into the solution, whereas the pipeline stage that should have eliminated
    /// the op is the actual defect.
    ///
    /// Raised by the array runtime's build gate and by the single-expression
    /// [`crate::expression::evaluate`], whose scalar bindings additionally give
    /// the array / tensor ops no value. The invariant is the same
    /// either way: an unevaluable op is a diagnostic, never a number.
    #[error(
        "unevaluable_operator: operator '{op}' is an evaluable-core op with no evaluation rule \
         in the interpreter this model was built for — it must be eliminated by an earlier \
         pipeline stage (value invention, or a lowering pass), or the document built for a \
         runtime that evaluates it, before evaluation (esm-spec §4.2)"
    )]
    UnevaluableOperatorError {
        /// The offending operator name (e.g. `"distinct"`).
        op: String,
    },

    /// An expression ranges over a `kind: "derived"` index set whose
    /// value-invention producer could not be materialized at build (esm-spec
    /// §4.2 / §9.6.6). Refused rather than contracted as an empty range, which
    /// folds to the additive identity and reads as a plausible 0.
    #[error("{code}: {reason}")]
    ValueInventionRefused {
        /// `derived_index_set_unmaterialized`, `relational_node_in_continuous`
        /// when the producer reads live state, or `value_invention_key_out_of_range`
        /// when a `distinct` key or `join` column is NaN.
        code: &'static str,
        /// The index set, its producer, and why the producer could not run.
        reason: String,
    },

    /// `domain.element_type` names a precision this evaluator does not have.
    ///
    /// Reported rather than defaulted to binary64: a document that asks for a
    /// precision and silently gets a different one is the same class of defect
    /// as an `element_type` that is accepted and then ignored.
    #[error(
        "unsupported_element_type: domain.element_type '{element_type}' is not a precision this \
         evaluator implements — use \"Float64\" (the default) or \"Float32\" (esm-spec §11.3)"
    )]
    UnsupportedElementType {
        /// The offending `element_type` spelling.
        element_type: String,
    },

    /// A construct that cannot be evaluated in binary32 appears in a document
    /// declaring `domain.element_type: "Float32"`.
    ///
    /// The alternative — evaluating just that construct in binary64 — is a
    /// silent fallback: the document asked for one precision and part of the
    /// answer would be computed in another, with nothing in the result to say
    /// which part. So it is an error naming the construct.
    #[error(
        "float32_unsupported: {construct} cannot be evaluated under \
         `domain.element_type: \"Float32\"` — {reason}. Remove the construct, or evaluate the \
         document in Float64 (esm-spec §11.3)"
    )]
    Float32Unsupported {
        /// The offending construct, named (e.g. ``index set `cells` of size N``).
        construct: String,
        /// Why binary32 cannot carry it.
        reason: String,
    },

    /// A declared working precision reaches a construct this evaluator cannot
    /// carry it through (esm-spec §11.3.1, §4.7 "Working precision crosses a
    /// mount").
    ///
    /// Refused rather than evaluated in another precision: the declaration
    /// would otherwise be accepted and ignored.
    #[error("element_type_uncarried: {construct} — {reason} (esm-spec §11.3.1)")]
    ElementTypeUncarried {
        /// The construct whose declared precision cannot be carried.
        construct: String,
        /// Why this evaluator cannot carry it.
        reason: String,
    },

    /// One operator's operands carry DIFFERENT declared element types
    /// (`ModelVariable.element_type`, esm-spec §11.3.1).
    ///
    /// Refused rather than resolved by a usual-arithmetic-conversions rule,
    /// because every resolution is a silent answer to a question only the
    /// author can settle. Widening to the wider operand makes a quantity
    /// declared binary32 come out binary64 — the declaration ignored, with
    /// nothing in the result to say so. Narrowing to the narrower destroys the
    /// binary64 operand, which is the very corruption per-variable element
    /// types exist to prevent (a ten-digit key rounded to binary32 collides
    /// with its neighbours). So the mix is an error naming both variables. There
    /// is no conversion operator to route it through, so the hint is
    /// `precision::PRECISION_REMEDY`.
    #[error(
        "mixed_element_type: operator '{op}' mixes operands of different element types — \
         {lhs_name} is {lhs_type} and {rhs_name} is {rhs_type}. One operator cannot be both; \
         neither widening nor narrowing is silently applied. To fix it, {} (esm-spec §11.3.1)",
        crate::precision::PRECISION_REMEDY
    )]
    MixedElementType {
        /// The operator whose operands disagree (or `"equation"` for an
        /// equation whose right-hand side disagrees with its left-hand side).
        op: String,
        /// A variable supplying the first element type.
        lhs_name: String,
        /// That variable's element type.
        lhs_type: String,
        /// A variable supplying the conflicting element type.
        rhs_name: String,
        /// That variable's element type.
        rhs_type: String,
    },

    /// A BARE array-level expression whose operand is declared over an index
    /// set the result does not have (esm-spec §4.3.4).
    ///
    /// Operands of an array-level expression align by index-set NAME: an
    /// operand declared over a SUBSET of the result's index sets broadcasts
    /// along the ones it is missing. An operand carrying an index set the
    /// result does not carry has no axis to align to and no defensible value to
    /// take, so it is rejected rather than reinterpreted positionally — the
    /// positional flatten this replaces produced plausible, non-`NaN`,
    /// zero-padded garbage (issue #100).
    ///
    /// The shapes are fully known statically, so `validate()` reports the same
    /// defect as an `array_shape_mismatch` structural error before any build is
    /// attempted; this is the build-time backstop for a model compiled without
    /// being validated first.
    #[error(
        "array_shape_mismatch: operand '{operand}' of the array-level expression for '{result}' \
         is declared over index set '{axis}', which '{result}' (shape {result_axes:?}) does not \
         have — an operand's index sets must be a subset of the result's (esm-spec §4.3.4)"
    )]
    UnalignableArrayShape {
        /// The offending operand's variable name.
        operand: String,
        /// The index set the operand carries and the result does not.
        axis: String,
        /// The name of the array-level expression's result.
        result: String,
        /// The result's declared index sets, in declaration order.
        result_axes: Vec<String>,
    },

    /// A dependency cycle among the model's OBSERVED unknowns (esm-spec
    /// §4.9.6): each observed on the cycle is defined by an equation whose RHS
    /// names the next, so no evaluation order satisfies every definition.
    ///
    /// The equations decide this on their own, so `validate()` reports the same
    /// defect as an `observed_cycle` structural error before any build is
    /// attempted; this is the build-time backstop for a model compiled without
    /// being validated first — and it is the reason this variant exists at all.
    /// The ordering sweep used to *tolerate* an unorderable rule set, appending
    /// the stuck rules in declaration order so "the build still proceeds"; what
    /// actually proceeded was a materialization pass that read an observed with
    /// no value yet and reported `E_TREEWALK_UNBOUND_NAME` against whichever
    /// name it reached first — routinely an observed that is declared, defined
    /// and referenced perfectly well (issue #181).
    #[error(
        "observed_cycle: dependency cycle among observed variables: {}. Each is defined in \
         terms of the next, so no evaluation order satisfies every definition (esm-spec §4.9.6). \
         `esm validate` reports this cycle before any build.",
        cycle.join(" -> ")
    )]
    ObservedCycle {
        /// The observeds on the cycle, in traversal order, with the entry node
        /// repeated to close it (`["a", "b", "a"]`).
        cycle: Vec<String>,
    },

    /// A shaped parameter reached construction with no value: no `default`, no
    /// caller array, and — for one the document refreshes from a data source
    /// or a registered handler — no provider data either. esm-spec §10.10 makes
    /// "a parameter with neither a default nor a supplied value" an error when
    /// a problem is built. `detail` names what the document says feeds the
    /// parameter and how a caller supplies it.
    #[error("E_TREEWALK_MISSING_DATA: {detail}")]
    MissingData {
        /// The parameter, as the compiled model names it.
        parameter: String,
        /// The whole diagnostic after the code.
        detail: String,
    },

    /// An unknown that needs a starting value reached construction with none:
    /// no `default`, no initial condition or `ic` equation, and no caller `u0`
    /// (esm-spec §11.4).
    #[error("E_TREEWALK_MISSING_INITIAL_VALUE: {detail}")]
    MissingInitialValue {
        /// The first state slot with no starting value.
        slot: String,
        /// The whole diagnostic after the code.
        detail: String,
    },

    /// The convenience constructors flattened the input first; that step
    /// failed.
    #[error("Flatten failed: {0}")]
    Flatten(#[from] FlattenError),
}

/// `text` with every name under the namespace `ns` shown without it: the
/// `M.` of `M.x`, `M.sub.x` and `'M.x'`, and the `M"."` or `italic("M")"."`
/// of a printed expression's name, dropped wherever `M` begins a name (it follows no
/// identifier character and no `.`, and an identifier follows).
///
/// A one-model document is built under its model's namespace like any other,
/// and shown without it: what it reports names its variables as its author
/// wrote them (`unqualified` on [`CompileError`] and
/// [`crate::simulate::SimulateError`]).
pub(crate) fn unqualify_text(text: &str, ns: &str) -> String {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    if ns.is_empty() || !text.contains(ns) {
        return text.to_string();
    }
    // A printed expression spells a multi-letter namespace `italic("M")`.
    let italic = format!("italic(\"{ns}\")");
    let mut out = String::with_capacity(text.len());
    let mut prev: Option<char> = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let starts_name = !prev.is_some_and(|p| is_ident(p) || p == '.');
        // `M.x` as written, or `M"."x` as a printed expression spells it.
        if starts_name
            && let Some(after) = rest
                .strip_prefix(ns)
                .and_then(|r| r.strip_prefix('.').or_else(|| r.strip_prefix("\".\"")))
                .or_else(|| {
                    rest.strip_prefix(italic.as_str())
                        .and_then(|r| r.strip_prefix("\".\""))
                })
            && after.chars().next().is_some_and(is_ident)
        {
            rest = after;
            prev = Some('.');
            continue;
        }
        out.push(c);
        prev = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

impl CompileError {
    /// This error with every name under the namespace `ns` shown without it
    /// ([`unqualify_text`]).
    pub(crate) fn unqualified(self, ns: &str) -> Self {
        let u = |s: String| unqualify_text(&s, ns);
        let uv = |v: Vec<String>| v.into_iter().map(|s| unqualify_text(&s, ns)).collect();
        match self {
            CompileError::UnsupportedConstruct {
                construct,
                evaluator,
                detail,
            } => CompileError::UnsupportedConstruct {
                construct,
                evaluator,
                detail: u(detail),
            },
            CompileError::DoublyDefinedUnknown {
                name,
                differential,
                algebraic,
            } => CompileError::DoublyDefinedUnknown {
                name: u(name),
                differential: u(differential),
                algebraic: u(algebraic),
            },
            CompileError::CompilerRefusedRule {
                compiler,
                kind,
                rule,
                tier,
                reason,
            } => CompileError::CompilerRefusedRule {
                compiler,
                kind,
                rule: u(rule),
                tier,
                reason: u(reason),
            },
            CompileError::UnsupportedFeatureError { feature, message } => {
                CompileError::UnsupportedFeatureError {
                    feature,
                    message: u(message),
                }
            }
            CompileError::InterpreterBuildError { details } => {
                CompileError::InterpreterBuildError {
                    details: u(details),
                }
            }
            CompileError::CodedBuildError { code, details } => CompileError::CodedBuildError {
                code,
                details: u(details),
            },
            CompileError::MakearrayRegionInvalid { code, reason } => {
                CompileError::MakearrayRegionInvalid {
                    code,
                    reason: u(reason),
                }
            }
            CompileError::InvalidBroadcastFn { reason } => {
                CompileError::InvalidBroadcastFn { reason: u(reason) }
            }
            CompileError::ValueInventionRefused { code, reason } => {
                CompileError::ValueInventionRefused {
                    code,
                    reason: u(reason),
                }
            }
            CompileError::Float32Unsupported { construct, reason } => {
                CompileError::Float32Unsupported {
                    construct: u(construct),
                    reason: u(reason),
                }
            }
            CompileError::ElementTypeUncarried { construct, reason } => {
                CompileError::ElementTypeUncarried {
                    construct: u(construct),
                    reason: u(reason),
                }
            }
            CompileError::MixedElementType {
                op,
                lhs_name,
                lhs_type,
                rhs_name,
                rhs_type,
            } => CompileError::MixedElementType {
                op,
                lhs_name: u(lhs_name),
                lhs_type,
                rhs_name: u(rhs_name),
                rhs_type,
            },
            CompileError::UnalignableArrayShape {
                operand,
                axis,
                result,
                result_axes,
            } => CompileError::UnalignableArrayShape {
                operand: u(operand),
                axis,
                result: u(result),
                result_axes,
            },
            CompileError::ObservedCycle { cycle } => {
                CompileError::ObservedCycle { cycle: uv(cycle) }
            }
            CompileError::MissingData { parameter, detail } => CompileError::MissingData {
                parameter: u(parameter),
                detail: u(detail),
            },
            CompileError::MissingInitialValue { slot, detail } => {
                CompileError::MissingInitialValue {
                    slot: u(slot),
                    detail: u(detail),
                }
            }
            other @ (CompileError::UnsupportedDimensionalityError { .. }
            | CompileError::UnloweredOperatorError { .. }
            | CompileError::InvalidOperatorArity { .. }
            | CompileError::UnevaluableOperatorError { .. }
            | CompileError::UnsupportedElementType { .. }
            | CompileError::Flatten(_)) => other,
        }
    }
}

impl CompileError {
    /// The diagnostic code this refusal carries, or `None` for the uncoded
    /// build failures ([`CompileError::InterpreterBuildError`] and the
    /// unsupported-feature variants).
    pub fn code(&self) -> Option<&'static str> {
        use crate::diagnostic::codes;
        Some(match self {
            CompileError::UnsupportedConstruct { .. } => codes::UNSUPPORTED_CONSTRUCT,
            CompileError::DoublyDefinedUnknown { .. } => codes::EQUATION_COUNT_MISMATCH,
            CompileError::CompilerRefusedRule { .. } => codes::COMPILER_REFUSED_RULE,
            CompileError::UnloweredOperatorError { .. } => codes::UNLOWERED_OPERATOR,
            CompileError::InvalidOperatorArity { .. } => "invalid_operator_arity",
            CompileError::MakearrayRegionInvalid { code, .. } => code,
            CompileError::InvalidBroadcastFn { .. } => codes::INVALID_BROADCAST_FN,
            CompileError::UnevaluableOperatorError { .. } => codes::UNEVALUABLE_OPERATOR,
            CompileError::ValueInventionRefused { code, .. } => code,
            CompileError::CodedBuildError { code, .. } => code,
            CompileError::UnsupportedElementType { .. } => "unsupported_element_type",
            CompileError::Float32Unsupported { .. } => "float32_unsupported",
            CompileError::ElementTypeUncarried { .. } => codes::ELEMENT_TYPE_UNCARRIED,
            CompileError::MixedElementType { .. } => "mixed_element_type",
            CompileError::UnalignableArrayShape { .. } => codes::ARRAY_SHAPE_MISMATCH,
            CompileError::ObservedCycle { .. } => codes::OBSERVED_CYCLE,
            CompileError::MissingData { .. } => "E_TREEWALK_MISSING_DATA",
            CompileError::MissingInitialValue { .. } => "E_TREEWALK_MISSING_INITIAL_VALUE",
            CompileError::Flatten(e) => return e.code(),
            CompileError::UnsupportedFeatureError { .. }
            | CompileError::UnsupportedDimensionalityError { .. }
            | CompileError::InterpreterBuildError { .. } => return None,
        })
    }

    /// Shorthand constructor for [`CompileError::InterpreterBuildError`], the
    /// catch-all build failure, whose `{ details: format!(…) }` spelling is
    /// otherwise repeated at every raise site.
    pub fn build_err(details: impl Into<String>) -> Self {
        CompileError::InterpreterBuildError {
            details: details.into(),
        }
    }

    /// Shorthand constructor for [`CompileError::CodedBuildError`].
    pub fn coded_build_err(code: &'static str, details: impl Into<String>) -> Self {
        CompileError::CodedBuildError {
            code,
            details: details.into(),
        }
    }
}

/// [`CompileError::UnsupportedConstruct`]'s `construct` for a
/// `continuous_events` entry.
pub const CONTINUOUS_EVENT: &str = "continuous event";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for a `discrete_events`
/// entry.
pub const DISCRETE_EVENT: &str = "discrete event";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for an equation whose
/// LHS is an expression ([`crate::classification::LhsForm::Expression`]).
pub const IMPLICIT_EQUATION: &str = "implicit equation";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for a parameter whose
/// `update.kind` is `"wiener"`: it makes the document an SDE, which no Rust
/// evaluator integrates.
pub const WIENER_NOISE: &str = "Wiener noise";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for the truly
/// implicit part of an initialization system (esm-spec §11.4.3).
pub const INITIALIZATION_SYSTEM: &str = "initialization system";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for a stepped `faq`
/// range (`[start, step, stop]`, esm-spec §4.3.1) in a position where this
/// evaluator cannot give its symbol the stepped values.
pub const STEPPED_RANGE: &str = "stepped range";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for an unknown that
/// several equations define between them, each some of its cells (esm-spec
/// §4.9.4).
pub const SPLIT_DEFINITION: &str = "split definition";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for a definition whose
/// indexed left-hand side is not the whole unknown in order (esm-spec §6.3.1).
pub const INDEXED_LHS: &str = "indexed left-hand side";
/// The array runtime (`crate::simulate_array`), as a refusal names it.
pub const ARRAY_EVALUATOR: &str = "Rust array evaluator";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for a `variable_map`
/// whose `lifting` esm-spec §10.5 reserves.
pub const RESERVED_LIFTING: &str = "variable_map lifting";
/// [`CompileError::UnsupportedConstruct`]'s `construct` for a component whose
/// `lift_over` is recorded and not written into its equations.
pub const RECORDED_LIFT: &str = "recorded lift_over";
/// The `lifting` kinds esm-spec §10.5 reserves: no binding evaluates them yet,
/// so a build refuses them.
pub const RESERVED_LIFTINGS: [&str; 2] = ["mean", "integral"];

/// Refuse, with `unsupported_construct`, a flattened system one of whose
/// `variable_map` edges declares a reserved `lifting` (esm-spec §10.5). Flatten
/// substitutes such an edge's source unreduced, so building it would read the
/// raw array where the target expects its mean or integral: a wrong number with
/// no diagnostic.
pub fn refuse_reserved_lifting(flat: &FlattenedSystem) -> Result<(), CompileError> {
    match flat.metadata.reserved_liftings.first() {
        Some((from, to, kind)) => Err(CompileError::UnsupportedConstruct {
            construct: RESERVED_LIFTING,
            evaluator: ARRAY_EVALUATOR,
            detail: format!(
                "'{kind}' on the edge '{from}' -> '{to}' (reserved by esm-spec §10.5, not \
                 supported yet)"
            ),
        }),
        None => Ok(()),
    }
}

/// Refuse to build a flattened system that records a lift (esm-spec §4.7
/// "Evaluation per cell"): its equations are the host's alone, and one cell of
/// the lifted components is beside them, so a build of either as the whole
/// system would leave out a component or give one cell's value for all.
pub fn refuse_recorded_lifts(flat: &FlattenedSystem) -> Result<(), CompileError> {
    match flat.lifted.first() {
        Some(cell) => Err(recorded_lift(&cell.components.join("', '"), &cell.over)),
        None => Ok(()),
    }
}

/// [`refuse_recorded_lifts`] for a document.
pub(crate) fn refuse_lifted_mounts(file: &crate::EsmFile) -> Result<(), CompileError> {
    match file.lifted_mounts.first() {
        Some(lift) => Err(recorded_lift(&lift.component, &lift.over)),
        None => Ok(()),
    }
}

fn recorded_lift(components: &str, over: &[String]) -> CompileError {
    CompileError::UnsupportedConstruct {
        construct: RECORDED_LIFT,
        evaluator: ARRAY_EVALUATOR,
        detail: format!(
            "of '{components}' over {over:?}: build one cell from `FlattenedSystem::lifted`, or \
             the document `write_lifts` gives"
        ),
    }
}

/// The refusal of an event by `evaluator`: `construct` is [`CONTINUOUS_EVENT`]
/// or [`DISCRETE_EVENT`], and the message names the event.
pub fn event_refusal(
    construct: &'static str,
    evaluator: &'static str,
    name: Option<&str>,
) -> CompileError {
    CompileError::UnsupportedConstruct {
        construct,
        evaluator,
        detail: name.map_or_else(|| "(unnamed)".to_string(), |n| format!("'{n}'")),
    }
}

/// The refusal of a continuous event by `evaluator`, naming the event.
pub fn continuous_event_refusal(evaluator: &'static str, name: Option<&str>) -> CompileError {
    event_refusal(CONTINUOUS_EVENT, evaluator, name)
}

/// The refusal of a discrete event by `evaluator`, naming the event.
pub fn discrete_event_refusal(evaluator: &'static str, name: Option<&str>) -> CompileError {
    event_refusal(DISCRETE_EVENT, evaluator, name)
}

/// The first event `model` or any of its inline subsystems declares, a
/// continuous one before a discrete one: its construct ([`CONTINUOUS_EVENT`] or
/// [`DISCRETE_EVENT`]) and its name (`None` for an unnamed one). Mounting keeps
/// only a subsystem's variables and equations, and `flatten` does not lift a
/// subsystem's events into the flattened system, so no check on the flattened
/// event lists can see one.
pub(crate) fn first_event(model: &crate::types::Model) -> Option<(&'static str, Option<String>)> {
    first_event_in_tree(model, |m| {
        (m.continuous_events.as_deref(), m.discrete_events.as_deref())
    })
}

/// [`first_event`] over every model and reaction system in `file`, subsystems
/// included.
pub(crate) fn first_event_in_file(
    file: &crate::types::EsmFile,
) -> Option<(&'static str, Option<String>)> {
    let in_models = file
        .models
        .as_ref()
        .and_then(|models| models.values().find_map(first_event));
    in_models.or_else(|| {
        file.reaction_systems.as_ref().and_then(|systems| {
            systems.values().find_map(|rs| {
                first_event_in_tree(rs, |r| {
                    (r.continuous_events.as_deref(), r.discrete_events.as_deref())
                })
            })
        })
    })
}

/// The first event of `root` or of any subsystem below it, depth first, read
/// off each component by `events`.
fn first_event_in_tree<C: crate::types::HasSubsystems>(
    root: &C,
    events: impl Fn(
        &C,
    ) -> (
        Option<&[crate::types::ContinuousEvent]>,
        Option<&[crate::types::DiscreteEvent]>,
    ),
) -> Option<(&'static str, Option<String>)> {
    use crate::types::{TreeOrder, component_tree};
    component_tree(root, "", "", TreeOrder::Declared)
        .into_iter()
        .find_map(|node| {
            let (continuous, discrete) = events(node.component);
            if let Some(event) = continuous.and_then(|e| e.first()) {
                return Some((CONTINUOUS_EVENT, event.name.clone()));
            }
            discrete
                .and_then(|e| e.first())
                .map(|event| (DISCRETE_EVENT, event.name.clone()))
        })
}

/// The first equation that constrains its operands only implicitly, including a
/// time derivative of an expression (`D(a + b) ~ 3`), which credits no state. An
/// `ic` LHS is an initial condition, and a spatial-derivative LHS is a rewrite
/// target the `unlowered_operator` gate reports; neither is counted.
pub fn first_implicit_equation(
    equations: &[crate::types::Equation],
) -> Option<&crate::types::Equation> {
    use crate::classification::{LhsFormRef, lhs_form_ref};
    use crate::types::Expr;
    equations.iter().find(|eq| {
        // An initialization equation is not one (esm-spec §9.6.6): the
        // initialization system handles it.
        if crate::initialization::is_initialization_equation(eq) {
            return false;
        }
        let structural = matches!(
            &eq.lhs,
            Expr::Operator(n) if n.op == "partial"
                || (n.op == "D" && n.wrt.as_deref().is_some_and(|w| w != "t"))
        );
        !structural && matches!(lhs_form_ref(&eq.lhs), LhsFormRef::Expression)
    })
}

/// The first unknown carrying BOTH a derivative equation and a bare-LHS one,
/// with the two competing equations (esm-spec §4.9.4).
///
/// The search is over EQUATION SHAPES, not over any state/observed split: the
/// derivative side accepts every spelling [`crate::classification::lhs_form`]
/// unwraps to a [`LhsForm::Derivative`](crate::classification::LhsForm), while
/// the competing definition must be a BARE variable LHS. An indexed LHS
/// (`u[i] ~ …`) is deliberately not counted here — it writes one cell of `u`
/// rather than redefining the whole unknown — which keeps this to the shape
/// Python's `_assert_no_doubly_defined_state` refuses, so the two bindings
/// refuse the same documents.
///
/// Returns the FIRST such unknown in equation order, so the message is stable
/// for a document with several.
pub fn first_doubly_defined_unknown(
    equations: &[crate::types::Equation],
) -> Option<(String, &crate::types::Equation, &crate::types::Equation)> {
    use crate::classification::{LhsFormRef, lhs_form_ref};
    use crate::types::Expr;
    use std::collections::HashMap;

    let mut bare: HashMap<&str, &crate::types::Equation> = HashMap::new();
    for eq in equations {
        if let Expr::Variable(name) = &eq.lhs {
            bare.entry(name.as_str()).or_insert(eq);
        }
    }
    if bare.is_empty() {
        return None;
    }
    let mut differential: HashMap<&str, &crate::types::Equation> = HashMap::new();
    for eq in equations {
        if let LhsFormRef::Derivative(name) = lhs_form_ref(&eq.lhs) {
            differential.entry(name).or_insert(eq);
        }
    }
    equations.iter().find_map(|eq| {
        let LhsFormRef::Derivative(name) = lhs_form_ref(&eq.lhs) else {
            return None;
        };
        let diff = *differential.get(name)?;
        let alg = *bare.get(name)?;
        Some((name.to_string(), diff, alg))
    })
}

/// The refusal of the doubly-defined unknown [`first_doubly_defined_unknown`]
/// found, naming the unknown and both equations.
pub fn doubly_defined_unknown_refusal(
    name: &str,
    differential: &crate::types::Equation,
    algebraic: &crate::types::Equation,
) -> CompileError {
    let render = |eq: &crate::types::Equation| eq.to_string();
    CompileError::DoublyDefinedUnknown {
        name: name.to_string(),
        differential: render(differential),
        algebraic: render(algebraic),
    }
}

/// The refusal of an implicit equation by `evaluator`, naming the equation.
pub fn implicit_equation_refusal(
    evaluator: &'static str,
    equation: &crate::types::Equation,
) -> CompileError {
    CompileError::UnsupportedConstruct {
        construct: IMPLICIT_EQUATION,
        evaluator,
        detail: format!("`{equation}`"),
    }
}

/// The refusal of the first implicit equation of `model`, which the array
/// evaluator cannot solve, if it has one.
pub(crate) fn refuse_implicit_equation(
    model: &crate::types::Model,
    file: Option<&crate::types::EsmFile>,
) -> Option<CompileError> {
    let eq = first_implicit_equation(&model.equations)?;
    Some(
        unbound_subscript_refusal(eq, model, file)
            .unwrap_or_else(|| implicit_equation_refusal(ARRAY_EVALUATOR, eq)),
    )
}

/// The refusal of an equation whose left-hand side has a subscript that no
/// `faq` on that side binds: `unbound_index_symbol` (esm-spec §6.3.1), the
/// finding `validate` reports for it.
pub(crate) fn unbound_subscript_refusal(
    eq: &crate::types::Equation,
    model: &crate::types::Model,
    file: Option<&crate::types::EsmFile>,
) -> Option<CompileError> {
    let var = crate::structural::lhs_subject_name(&eq.lhs)?;
    let mut free = Vec::new();
    // Normalized models have resolved metaparameters and use t.
    let independent = file.map(crate::structural::independent_variable);
    let metaparams = file.and_then(|f| f.metaparameters.as_ref());
    let declared = |name: &str| {
        model.variables.contains_key(name)
            || name == independent.as_deref().unwrap_or("t")
            || metaparams.is_some_and(|m| m.get(name).is_some())
    };
    crate::structural::collect_free_lhs_subscripts(
        &eq.lhs,
        &Default::default(),
        &declared,
        &mut free,
    );
    // Flatten namespaces a free subscript (`k` becomes `Model.k`).
    let prefix = var.rfind('.').map_or("", |p| &var[..=p]);
    let sym = free.first()?;
    let sym = sym.strip_prefix(prefix).unwrap_or(sym);
    let code = crate::diagnostic::codes::UNBOUND_INDEX_SYMBOL;
    Some(CompileError::coded_build_err(
        code,
        format!(
            "{code}: the equation of '{var}' subscripts its left-hand side with \
             '{sym}', which no faq on that side binds (esm-spec §6.3.1)"
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_construct_carries_its_registered_code() {
        let e = discrete_event_refusal(ARRAY_EVALUATOR, Some("double"));
        assert_eq!(
            e.code(),
            Some(crate::diagnostic::codes::UNSUPPORTED_CONSTRUCT)
        );
        let msg = e.to_string();
        assert!(
            msg.starts_with(&format!(
                "{}:",
                crate::diagnostic::codes::UNSUPPORTED_CONSTRUCT
            )),
            "{msg}"
        );
        assert!(msg.contains("discrete event 'double'"), "{msg}");
        assert!(msg.contains(ARRAY_EVALUATOR), "{msg}");
    }

    /// A one-model document's names are shown without the model's name: as
    /// written, quoted, nested and printed, and only where the name begins.
    #[test]
    fn unqualify_text_drops_the_namespace_where_a_name_begins() {
        let u = |t: &str| unqualify_text(t, "M");
        assert_eq!(
            u("reads 'M.b', which reads M.sub.a"),
            "reads 'b', which reads sub.a"
        );
        assert_eq!(u("(dif M\".\"x)/(dif t) = M\".\"k"), "(dif x)/(dif t) = k");
        assert_eq!(
            u("NM.x and Other.M.x and M. alone"),
            "NM.x and Other.M.x and M. alone"
        );
        assert_eq!(
            unqualify_text("sin(italic(\"Box\")\".\"u_i)", "Box"),
            "sin(u_i)"
        );
    }
}
