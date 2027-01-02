//! Shared `{code, message}` diagnostic error for the load-time lowering
//! passes (expression templates / template imports, enum lowering).
//!
//! The `code` field is a STABLE cross-binding diagnostic identifier (e.g.
//! `operator_import_unknown_name`, `unknown_enum`) that the conformance
//! fixtures match on — bindings must agree on codes, while `message` prose is
//! binding-local. The per-pass public names (`ExpressionTemplateError`,
//! `EnumLoweringError`) are aliases of this one type so each pass keeps its
//! documented API surface without duplicating the struct and its impls.

/// A lowering-pass diagnostic: stable `code` plus human-readable `message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticError {
    /// Stable cross-binding diagnostic code (snake_case).
    pub code: &'static str,
    /// Human-readable description (binding-local prose).
    pub message: String,
}

impl std::fmt::Display for DiagnosticError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for DiagnosticError {}

/// Shorthand constructor used throughout the lowering passes.
pub(crate) fn err(code: &'static str, message: impl Into<String>) -> DiagnosticError {
    DiagnosticError {
        code,
        message: message.into(),
    }
}

/// Generates the diagnostic-code registry's two public faces from ONE
/// declaration list: the [`codes`] module of per-code `pub const`s (the form
/// raise sites reference — Rust-idiomatic, and checked at compile time) and
/// the enumerable [`ERROR_CODES`] `(name, value)` table (the form tests and
/// cross-binding vocabulary diffs iterate) — and the [`StructuralErrorCode`]
/// enum, one variant per entry marked `=> Variant`. One declaration per code
/// means the faces cannot drift apart.
macro_rules! diagnostic_code_registry {
    ($( $(#[$doc:meta])* $NAME:ident = $value:literal $(=> $Variant:ident)?; )+) => {
        /// Central registry of the diagnostic code STRINGS this binding emits on a
        /// [`DiagnosticError`] (the load-time lowering passes: §9.6 expression
        /// templates, §9.7 template-library and coupling-library imports, §9.3 enum
        /// lowering, §4.7 subsystem refs).
        ///
        /// Cross-binding contract — **these values must never change**. They are pinned
        /// by the shared conformance fixtures (`tests/invalid/expected_errors.json`)
        /// and mirrored by TypeScript's `ERROR_CODES`
        /// (`pkg/earthsci-ast-ts/src/errors.ts`) and Python's `ErrorCode` enum
        /// (`pkg/earthsci-ast-py/src/earthsci_ast/error_handling.py`). Every constant
        /// below equals, byte for byte, a literal that was already emitted somewhere in
        /// `src/`; this module only CENTRALIZES the references — it does not (and must
        /// not) change any emitted string. Adding a new diagnostic means adding an entry
        /// to the `diagnostic_code_registry!` list AND coordinating the value across
        /// every binding.
        ///
        /// Constant names are the SCREAMING_SNAKE_CASE form of the value (mirroring the
        /// TypeScript keys and the Python enum), so a reference reads as
        /// `codes::OPERATOR_IMPORT_UNKNOWN_NAME`.
        ///
        /// Scope: every diagnostic code string this binding emits, whichever error
        /// type carries it — [`DiagnosticError`], `StructuralError`
        /// (`crate::validate::StructuralErrorCode::to_string` is defined off these
        /// constants) and the `UnitWarning` finding kinds
        /// (`crate::units::UNIT_FINDING_*` are aliases of four of them). The one
        /// deliberate exclusion is the DAE lowering's Rust-local `E_*` names, which
        /// are not a cross-binding vocabulary — Julia excludes its `E_TREEWALK_*`
        /// names from `ERROR_CODES` for the same reason.
        ///
        /// [`ERROR_CODES`] is the enumerable form of this module, for tests and
        /// cross-binding vocabulary diffs; both are generated from the single
        /// `diagnostic_code_registry!` declaration list.
        pub mod codes {
            $( $(#[$doc])* pub const $NAME: &str = $value; )+
        }

        /// The [`codes`] registry in ENUMERABLE form: `(constant name, code string)`
        /// for every diagnostic code this binding emits, in declaration order
        /// (grouped by the pass that emits it, as the [`codes`] module is).
        ///
        /// The Rust twin of Julia's `ERROR_CODES` `NamedTuple`
        /// (`pkg/EarthSciAST.jl/src/error_codes.jl`), TypeScript's `ERROR_CODES`
        /// object (`pkg/earthsci-ast-ts/src/errors.ts`), Python's `ErrorCode` enum and
        /// Go's `codes.go`. The individual `pub const`s in [`codes`] are what raise
        /// sites reference — that is the Rust-idiomatic form, and it is checked at
        /// compile time. This table exists so the vocabulary can be *enumerated*:
        /// diffed against a peer binding, or asserted over in a test.
        ///
        /// **The code VALUES are a cross-binding contract and must never change.**
        /// Every entry equals, byte for byte, a literal this crate already emitted.
        /// Both this table and [`codes`] expand from the one
        /// `diagnostic_code_registry!` declaration list, so the table covers every
        /// constant by construction.
        ///
        /// By convention each name is the SCREAMING_SNAKE_CASE form of its value —
        /// the same convention the TypeScript keys and the Python enum members follow.
        /// `error_codes_are_well_formed` in this module enforces it.
        pub const ERROR_CODES: &[(&str, &str)] = &[
            $( (stringify!($NAME), codes::$NAME), )+
        ];

        /// The codes a structural validation finding carries
        /// ([`crate::validate::StructuralError::code`]): the registry entries
        /// marked `=> Variant`, one variant each.
        ///
        /// Serialized in `snake_case`, which is each code's own value, so the
        /// wasm-boundary JSON matches this type's [`std::fmt::Display`] output
        /// and the cross-binding contract in `tests/invalid/expected_errors.json`
        /// (e.g. `undefined_variable`, not the default PascalCase
        /// `UndefinedVariable`).
        #[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum StructuralErrorCode {
            $( $(
                #[doc = concat!("`", $value, "` ([`codes::", stringify!($NAME), "`]).")]
                $Variant,
            )? )+
        }

        impl StructuralErrorCode {
            /// The code's registry value.
            pub fn as_str(&self) -> &'static str {
                match self {
                    $( $( Self::$Variant => codes::$NAME, )? )+
                }
            }
        }

        impl std::fmt::Display for StructuralErrorCode {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

diagnostic_code_registry! {
    // ---- expression templates: §9.6 lowering (`lower_expression_templates.rs`)
    //      ----

    /// An `apply_expression_template` whose supplied bindings do not match the
    /// template's declared parameter list (missing, extra, or duplicated).
    OPERATOR_BINDINGS_MISMATCH = "operator_bindings_mismatch";
    /// A malformed `expression_templates` declaration — the single most-emitted
    /// code in this pass, covering every shape violation of the template
    /// declaration itself.
    OPERATOR_INVALID_DEFINITION = "operator_invalid_definition";
    /// A template body that (directly or transitively) applies itself.
    OPERATOR_RECURSIVE_BODY = "operator_recursive_body";
    /// An `apply_expression_template` naming a template the document does not
    /// declare (and no import supplies).
    OPERATOR_UNKNOWN_DEFINITION = "operator_unknown_definition";
    /// A template declaring a `min_spec_version` newer than this binding
    /// implements.
    OPERATOR_VERSION_TOO_OLD = "operator_version_too_old";
    /// A rewrite rule whose repeated application does not reach a fixed point.
    REWRITE_RULE_NONTERMINATING = "rewrite_rule_nonterminating";
    /// esm 2.4.0 (esm-spec §9.6.12 "Arity"): a call of a defined operator
    /// carries an operand count none of its definitions in scope takes.
    OPERATOR_ARITY_MISMATCH = "operator_arity_mismatch";
    /// A loop around a call binds the name of a declared variable that the
    /// definition's body spells (esm-spec §9.6.3 constraint 5).
    OPERATOR_FREE_NAME_CAPTURED = "operator_free_name_captured";
    /// A call passes a declared variable for a parameter that the definition's
    /// body reads inside a loop of that name (esm-spec §9.6.3 constraint 5).
    OPERATOR_ARGUMENT_CAPTURED = "operator_argument_captured";
    /// A call or another expression is passed for a parameter that fills a scalar
    /// field of the definition's body (esm-spec §9.6.3 constraint 5).
    OPERATOR_FIELD_BOUND_TO_CALL = "operator_field_bound_to_call";
    /// esm 2.4.0 (esm-spec §9.6.12 "Core names are reserved"): a definition
    /// whose `defines`, written or inferred, is a core operator's name.
    OPERATOR_DEFINES_CORE_OP = "operator_defines_core_op";
    /// esm 2.4.0 (esm-spec §9.6.12 "Units"): a definition's body unit
    /// disagrees with its unit expression (or the fixed unit expression of
    /// `partial` / `integral`). An error when the body's unit is determinable,
    /// a unit WARNING when it is not.
    DEFINITION_UNIT_MISMATCH = "definition_unit_mismatch" => DefinitionUnitMismatch;
    /// A WARNING, not an error: a document spells a field by its esm-2.3 name
    /// (`expression_templates`, `expression_template_imports`), read as its
    /// esm-2.4.0 name (`operators`, `operator_imports`) at the wire boundary
    /// (esm-spec §9.6.12 "Old names (no refusal)"). One warning per document.
    DEPRECATED_FIELD = "deprecated_field";
    /// Two sources define one state and nothing says which holds (esm-spec
    /// §11.4.3, esm-libraries-spec §4.7.5): two explicit initial conditions
    /// that set the same cell, or a reaction-generated and an explicit
    /// `D(x)` with no `operator_compose` merge.
    CONFLICTING_DERIVATIVE = "conflicting_derivative" => ConflictingDerivative;
    /// esm 2.5.0 (esm-spec §11.4.3 "Balance"): the initialization system is
    /// over- or under-determined, or no assignment of one equation to each
    /// unknown exists. At build; `validate` reports document-level
    /// over-determination only.
    IC_SYSTEM_UNBALANCED = "ic_system_unbalanced" => IcSystemUnbalanced;
    /// esm 2.5.0 (esm-spec §11.4.3 "Solving"): the solve of the initialization
    /// system did not converge or converged to a non-finite value. This
    /// binding has no nonlinear solver and never raises it.
    IC_SYSTEM_UNSOLVED = "ic_system_unsolved";
    /// esm 2.5.0 (esm-spec §4.2, `ic`): an `ic` whose argument is neither a
    /// variable reference nor `D` of one (`ic(index(u, i))`, `ic(a + b)`).
    /// Raised at load; an element's starting value is `index(ic(u), i)`.
    IC_INVALID_ARGUMENT = "ic_invalid_argument";
    /// A rewrite-target op (§4.2) reached evaluation or compilation without
    /// being lowered (esm-spec §9.6.6); refused through `OpError::Unlowered`.
    UNLOWERED_OPERATOR = "unlowered_operator";
    /// Template body expansion exceeded the depth budget (a runaway, but not
    /// provably self-recursive, expansion).
    OPERATOR_BODY_EXPANSION_TOO_DEEP = "operator_body_expansion_too_deep";
    /// A template `constraints` entry naming an index set absent from the
    /// document's `index_sets` registry.
    OPERATOR_CONSTRAINT_UNKNOWN_INDEX_SET = "operator_constraint_unknown_index_set";

    // ---- expression templates: the surviving registry at flatten ----

    /// Withdrawn refusal, kept as a stable code: a surviving
    /// `expression_templates` registry body naming a variable a coupling rule
    /// rewrote out of the flattened equations. Flatten now closes every carried
    /// body (esm-spec §10.7), so a body reads no component name and nothing
    /// raises this (CONFORMANCE_SPEC §5.35).
    OPERATOR_BODY_REFERENCES_COUPLING_REWRITTEN_VARIABLE =
        "operator_body_references_coupling_rewritten_variable";
    /// Projection-pushdown desugar post-condition (`pushdown_rewrite.rs`): a
    /// rect factor the rewrite must re-point onto the generated per-support
    /// cell gathers is named FREE in a definition body instead of bound at the
    /// call site (esm-spec §9.6.4 Option B / CONFORMANCE_SPEC §5.5.7). This
    /// binding raises it inside a build refusal's message.
    OPERATOR_BODY_REFERENCES_PUSHDOWN_REWRITTEN_VARIABLE =
        "operator_body_references_pushdown_rewritten_variable";

    // ---- templates: makearray structural folds (also emitted from
    //      `lower_expression_templates.rs` during template lowering) ----

    /// A `makearray` region whose `hi` bound precedes its `lo` bound.
    MAKEARRAY_REGION_INVERTED = "makearray_region_inverted";
    /// A non-empty `makearray` region that starts below position 1.
    MAKEARRAY_REGION_OUT_OF_RANGE = "makearray_region_out_of_range";
    /// An `interval` index set whose size is a negative integer.
    INDEX_SET_SIZE_NEGATIVE = "index_set_size_negative";

    // ---- template-library imports: §9.7 (`template_imports.rs`) ----

    /// An imported metaparameter name collides with a name already in scope.
    METAPARAMETER_NAME_CONFLICT = "metaparameter_name_conflict";
    /// A metaparameter bound to a value of the wrong type (or used where its
    /// declared type does not admit it).
    METAPARAMETER_TYPE_ERROR = "metaparameter_type_error";
    /// A metaparameter referenced by a template body with no binding in scope.
    METAPARAMETER_UNBOUND = "metaparameter_unbound";
    /// A cycle in the template-library import graph.
    OPERATOR_IMPORT_CYCLE = "operator_import_cycle";
    /// A `template_imports` entry resolving to a COUPLING library, which
    /// exports roles rather than templates.
    OPERATOR_IMPORT_IS_COUPLING_LIBRARY = "operator_import_is_coupling_library";
    /// A `template_imports` entry resolving to a document that is not a library
    /// at all.
    OPERATOR_IMPORT_NOT_LIBRARY = "operator_import_not_library";
    /// A `rebind` naming a metaparameter the imported library does not declare.
    OPERATOR_IMPORT_REBIND_UNKNOWN_NAME = "operator_import_rebind_unknown_name";
    /// A `rename` whose target name is already taken in the importing scope.
    OPERATOR_IMPORT_RENAME_COLLISION = "operator_import_rename_collision";
    /// A `rename` whose target is not a syntactically valid name.
    OPERATOR_IMPORT_RENAME_INVALID = "operator_import_rename_invalid";
    /// A `rename` naming a source the imported library does not export.
    OPERATOR_IMPORT_RENAME_UNKNOWN_NAME = "operator_import_rename_unknown_name";
    /// An explicit import `names` entry the library does not export.
    OPERATOR_IMPORT_UNKNOWN_NAME = "operator_import_unknown_name";
    /// A `template_imports` `ref` that does not resolve (missing file, remote
    /// URL, unreadable or unparseable document).
    OPERATOR_IMPORT_UNRESOLVED = "operator_import_unresolved";
    /// An imported library declaring a `min_spec_version` newer than this
    /// binding implements.
    OPERATOR_IMPORT_VERSION_TOO_OLD = "operator_import_version_too_old";
    /// A top-level `solver` block in a document declaring `esm` < 1.1.0
    /// (esm-spec §2.2.4, §2.2.5).
    SOLVER_VERSION_TOO_OLD = "solver_version_too_old";
    /// `solver.external` in a document declaring `esm` < 1.3.0 (esm-spec
    /// §2.2.4, §2.2.5).
    SOLVER_EXTERNAL_VERSION_TOO_OLD = "solver_external_version_too_old";
    /// A `solver.external` carrying an unexpanded `${` (esm-spec §2.2.6): it
    /// is never expanded. The message names `/solver/external` and quotes the
    /// string.
    SOLVER_EXTERNAL_UNRESOLVED = "solver_external_unresolved";
    /// `solver.time_span` in a document declaring `esm` < 1.3.0 (esm-spec
    /// §2.2.4, §2.2.5).
    SOLVER_TIME_SPAN_VERSION_TOO_OLD = "solver_time_span_version_too_old";
    /// A `solver.time_span` that is no interval (esm-spec §2.2.7): `end` not
    /// after `start`, a timestamp naming no calendar day, or an unreadable time
    /// origin. The message names `/solver/time_span` (and the origin's pointer
    /// when the origin is at fault).
    SOLVER_TIME_SPAN_INVALID = "solver_time_span_invalid";
    /// A relative tolerance below 2⁻²² for a Float32 state (esm-spec §11.3.2),
    /// or for binary32 state storage chosen by an external consumer (§11.3.3 P7).
    TOLERANCE_BELOW_WORKING_PRECISION = "tolerance_below_working_precision";
    /// An authored absolute bound accompanied by the default relative bound on a nonzero expectation.
    TOLERANCE_ABS_NOT_BINDING = "tolerance_abs_not_binding";
    /// A timestamp handed to the §2.2.7 clock accessor `timestamp_to_seconds`
    /// that is not in the `solver.time_span` bound form
    /// (`YYYY-MM-DDThh:mm:ss[.f]Z`).
    TIMESTAMP_MALFORMED = "timestamp_malformed";
    /// A timestamp handed to `timestamp_to_seconds` that is in the bound form
    /// but whose day is not in its month (esm-spec §2.2.7).
    TIMESTAMP_NO_CALENDAR_DAY = "timestamp_no_calendar_day";
    /// The time origin the §2.2.7 clock accessors read
    /// (`domain.temporal.reference_time`, else `start`) is present but is not
    /// an RFC 3339 date-time naming a calendar day. The message names its
    /// pointer.
    TIME_ORIGIN_INVALID = "time_origin_invalid";
    /// Declared `units` on an expression node in a document declaring `esm` <
    /// 1.2.0 (esm-spec §4.8.5).
    CONST_UNITS_VERSION_TOO_OLD = "const_units_version_too_old";
    /// `lb` or `ub` on a model variable in a document declaring `esm` < 2.1.0,
    /// or one in the expression form under `esm` < 2.7.0 (esm-spec §6.3.2).
    VARIABLE_BOUNDS_VERSION_TOO_OLD = "variable_bounds_version_too_old";
    /// A `gamma`, `loggamma`, `erf` or `erfc` node in a document declaring
    /// `esm` < 2.6.0 (esm-spec §4.2 "Version gate").
    SPECIAL_FUNCTION_VERSION_TOO_OLD = "special_function_version_too_old";
    /// An `inject` whose target names a data LOADER rather than a component.
    OPERATOR_INJECT_TARGET_IS_LOADER = "operator_inject_target_is_loader";
    /// An `inject` whose target resolves to something that is not a component.
    OPERATOR_INJECT_TARGET_NOT_COMPONENT = "operator_inject_target_not_component";
    /// An `inject` whose target names nothing in the importing document.
    OPERATOR_INJECT_TARGET_UNKNOWN = "operator_inject_target_unknown";
    /// A document carrying top-level `expression_templates` beside a component
    /// payload, which a template-library file never declares (esm-spec §9.7.1).
    OPERATOR_LIBRARY_ILLEGAL_PAYLOAD = "operator_library_illegal_payload";

    // ---- coupling libraries: §9.7 coupling-library imports
    //      (`coupling_imports.rs`) ----

    /// A coupling edge naming a role the library does not declare.
    COUPLING_EDGE_UNKNOWN_ROLE = "coupling_edge_unknown_role" => CouplingEdgeUnknownRole;
    /// A role `bind` target that is not a component.
    COUPLING_IMPORT_BIND_NOT_A_COMPONENT = "coupling_import_bind_not_a_component";
    /// A `coupling_imports` entry resolving to a document that is not a
    /// coupling library.
    COUPLING_IMPORT_NOT_LIBRARY = "coupling_import_not_library";
    /// A declared role left without a binding at the import site.
    COUPLING_IMPORT_ROLE_UNBOUND = "coupling_import_role_unbound";
    /// A `bind` naming a role the imported library does not declare.
    COUPLING_IMPORT_UNKNOWN_ROLE = "coupling_import_unknown_role";
    /// A `coupling_imports` `ref` that does not resolve.
    COUPLING_IMPORT_UNRESOLVED = "coupling_import_unresolved";
    /// A coupling library carrying payload a coupling library may not hold.
    COUPLING_LIBRARY_ILLEGAL_PAYLOAD = "coupling_library_illegal_payload" => CouplingLibraryIllegalPayload;
    /// A coupling library that itself declares an import (nesting is not
    /// permitted).
    COUPLING_LIBRARY_NESTED_IMPORT = "coupling_library_nested_import";
    /// A declared role that no coupling edge uses.
    COUPLING_ROLE_UNUSED = "coupling_role_unused" => CouplingRoleUnused;

    // ---- enums: §9.3 load-time enum lowering (`lower_enums.rs`) ----

    /// Two symbols of ONE enum map to the same integer (esm-spec §9.3). Raised
    /// on the `enums` block itself, whether or not an `enum` op names them.
    ENUM_DUPLICATE_VALUE = "enum_duplicate_value";
    /// An enum operator applied to an argument list its arity does not admit.
    ENUM_INVALID_ARGS = "enum_invalid_args";
    /// An enum construct survived lowering — nothing downstream can interpret
    /// it, so loading must fail rather than silently discard it.
    ENUM_LOWERING_RESIDUAL = "enum_lowering_residual";
    /// A malformed top-level `enums` block.
    INVALID_ENUMS_BLOCK = "invalid_enums_block";
    /// A reference to an enum the document does not declare.
    UNKNOWN_ENUM = "unknown_enum";
    /// A reference to a symbol the named enum does not declare.
    UNKNOWN_ENUM_SYMBOL = "unknown_enum_symbol";

    // ---- removed constructs: the wire boundary (`parse.rs`) ----

    /// A document uses an op (or the `function_tables` block) the format
    /// removed: `arrayop` at esm 0.8.0, and `aggregate`, `fn`, `table_lookup` with
    /// `function_tables`, `skolem`, `rank`, `intersect_polygon`,
    /// `polygon_intersection_area`, `argmin` and `argmax` at esm 2.0.0. Raised
    /// by name at load, before schema validation, naming the codemod.
    REMOVED_OP = "removed_op";
    /// A WARNING, not an error: a document spells a DEPRECATED op (esm-spec
    /// §4.2 "Deprecated ops") — `neg`, the word spelling of unary `-`, or
    /// `pow`, the word spelling of `^` (or `neg` as a `broadcast` `fn`). The
    /// wire boundary rewrites each to its replacement and reports this once
    /// per document, naming every rewritten node.
    DEPRECATED_OP = "deprecated_op";
    /// A WARNING, not an error: a model declares `"system_kind": "pde"`,
    /// deprecated at esm 2.4.0 (esm-spec §6.3.1). The value is ignored — the
    /// model is treated as its derived kind and never reports
    /// `system_kind_mismatch` for it — and the field is kept as written. One
    /// warning per document, naming every such model by JSON pointer.
    DEPRECATED_SYSTEM_KIND = "deprecated_system_kind";
    /// A Markdown or Typst source text is not an ESM document: an unknown
    /// word, an ambiguous juxtaposition, an unbalanced delimiter, an unclosed
    /// display, container or directive, and every other malformed input the
    /// document readers refuse (CONFORMANCE §5.58). A removed operator in the
    /// text is `removed_op` instead.
    PARSE_ERROR = "parse_error";
    /// A document spells `faq` while declaring esm below 1.1.0, where `faq`
    /// arrives (esm-spec §2.2.4).
    FAQ_VERSION_TOO_OLD = "faq_version_too_old";

    // ---- subsystem refs: §4.7 reference resolution (`ref_loading.rs`) ----
    //
    // `unresolved_subsystem_ref` and `ambiguous_subsystem_ref` are the
    // canonical cross-binding names, pinned by
    // `tests/invalid/expected_errors.json` (`subsystem_ref_not_found.esm`,
    // `subsystem_ref_ambiguous.esm`).

    /// A subsystem `{ "ref": ... }` that does not resolve: a missing file, a
    /// remote URL, a cycle, or an unreadable/unparseable document.
    UNRESOLVED_SUBSYSTEM_REF = "unresolved_subsystem_ref" => UnresolvedSubsystemRef;
    /// A subsystem ref that resolved to a file holding MORE (or fewer) than one
    /// top-level system; §4.7 requires exactly one, so which system to mount is
    /// ambiguous. Only the resolver can raise this — it is the only layer that
    /// reads the referenced file.
    AMBIGUOUS_SUBSYSTEM_REF = "ambiguous_subsystem_ref" => AmbiguousSubsystemRef;
    /// A top-level `models.<k>` mount edge that does not resolve. This binding
    /// raises `unresolved_subsystem_ref` there instead, as at the
    /// `reaction_systems.<k>` form; the code stays because the table is
    /// cross-language uniform.
    TOPLEVEL_MODEL_REF_UNRESOLVED = "toplevel_model_ref_unresolved";
    /// A referenced subsystem file's top-level `index_sets` entry collides with
    /// a non-deep-equal declaration in the importing document (§4.7).
    SUBSYSTEM_INDEX_SET_CONFLICT = "subsystem_index_set_conflict";
    /// A mount edge's `index_set_rename` names an index set the RESOLVED
    /// mounted document does not declare (§4.7 "Mount-edge index-set
    /// renaming") — the mount-edge mirror of
    /// [`OPERATOR_IMPORT_RENAME_UNKNOWN_NAME`].
    SUBSYSTEM_INDEX_SET_RENAME_UNKNOWN_NAME = "subsystem_index_set_rename_unknown_name";
    /// `index_set_rename` on a mount form that does not implement it (§4.7
    /// "Mount-edge index-set renaming", "Where it applies"). The field is a
    /// legal `SubsystemRef` property at either mount form, but a binding whose
    /// top-level `models.<k>` `{ref}` inliner cannot apply it MUST say so
    /// rather than merge the leaf under its pre-rename axis names.
    SUBSYSTEM_INDEX_SET_RENAME_UNSUPPORTED_MOUNT_FORM =
        "subsystem_index_set_rename_unsupported_mount_form";
    /// A mount edge's `lift_over` is malformed: not a non-empty array of
    /// distinct index-set names, or it names an axis the mounted component
    /// already runs over (§4.7 "Lifting a mounted component over index sets").
    LIFT_OVER_INVALID = "lift_over_invalid";
    /// A mounted component carries a construct `lift_over` cannot read per
    /// column (§4.7 "Lifting a mounted component over index sets"): an event, a
    /// `makearray` nested inside an expression, an array default over a lift
    /// axis whose size does not fold, a reaction system.
    LIFT_OVER_UNSUPPORTED = "lift_over_unsupported";
    /// An operator model with an intermediate that depends on `_var` has a
    /// subsystem whose key is the first segment of a matched state's name
    /// (esm-spec §6.4 "Intermediate equations"). Raised at flatten.
    PLACEHOLDER_SCOPE_NAME_TAKEN = "placeholder_scope_name_taken";
    /// A reference gives the authored name of an intermediate that has several
    /// instances (esm-spec §6.4). Raised at flatten.
    PLACEHOLDER_INSTANCE_AMBIGUOUS = "placeholder_instance_ambiguous";
    /// An operator model composed onto several states has an unknown that
    /// depends on `_var` and is no observed, or an event or update handler that
    /// names an intermediate with several instances (esm-spec §6.4). Raised at
    /// flatten.
    PLACEHOLDER_UNKNOWN_NOT_REPEATED = "placeholder_unknown_not_repeated";
    /// A shaped state that an operator model is composed onto lacks an index set
    /// that the model's `placeholder` declares (esm-spec §6.4, "Axes of
    /// `_var`"). Raised at flatten.
    PLACEHOLDER_AXIS_MISSING = "placeholder_axis_missing";
    /// A model's `placeholder` in a file declaring `esm` < 2.8.0 (esm-spec §6.4).
    PLACEHOLDER_VERSION_TOO_OLD = "placeholder_version_too_old";
    /// A §4.7 `{ref}` mount at a form a binding does not implement. Every
    /// binding mounts both top-level forms, `models.<k>` and
    /// `reaction_systems.<k>` (§4.7 "Two mount forms, one mechanism"), so this
    /// binding never raises it; the code stays because the table is
    /// cross-language uniform.
    MOUNT_FORM_UNSUPPORTED = "mount_form_unsupported" => MountFormUnsupported;
    /// A declared working precision reaches a construct that cannot carry it
    /// (esm-spec §11.3.1, §4.7 "Working precision crosses a mount"): a mounted
    /// leaf's `domain.element_type` over a reaction system, whose species and
    /// parameters have no per-variable `element_type`. Refused rather than
    /// evaluated in the mounting document's precision.
    ELEMENT_TYPE_UNCARRIED = "element_type_uncarried";
    /// An external precision choice conflicts with the declarations (§11.3.3 P4).
    PRECISION_CHOICE_CONFLICT = "precision_choice_conflict";
    /// A variable without declared precision is used as a key (§11.3.3 P8).
    KEY_PRECISION_UNSPECIFIED = "key_precision_unspecified";
    /// A binary32 key whose build-time values binary32 cannot all represent
    /// (§11.3.3 P8): refused at build, naming the variable and the value.
    KEY_PRECISION_INSUFFICIENT = "key_precision_insufficient";
    /// A declared data column used as a `join.on` key holds a value that is not
    /// a finite integer (CONFORMANCE_SPEC §5.5.8): refused at build.
    FLOAT_JOIN_KEY = "float_join_key";
    /// The projection-pushdown desugar met a cell-axis array read at a computed
    /// cell position, which the compact derived axis cannot re-point
    /// (CONFORMANCE_SPEC §5.5.7).
    PUSHDOWN_COMPUTED_CELL_POSITION = "pushdown_computed_cell_position";
    /// A definition's parameter its body never names (esm-spec §9.6.1): a
    /// validation warning, never an error.
    OPERATOR_PARAM_UNREAD = "operator_param_unread";
    /// A `subsystem` ref pointing at a COUPLING library, which exports roles
    /// rather than a mountable system.
    SUBSYSTEM_REF_IS_COUPLING_LIBRARY = "subsystem_ref_is_coupling_library";
    /// A `subsystem` ref pointing at a TEMPLATE library, which exports
    /// templates rather than a mountable system.
    SUBSYSTEM_REF_IS_OPERATOR_LIBRARY = "subsystem_ref_is_operator_library";

    // ---- template-library import MERGE collisions (`template_imports.rs`) ----

    /// Two imported template libraries export the same template name.
    OPERATOR_IMPORT_NAME_CONFLICT = "operator_import_name_conflict";
    /// Two imported template libraries export the same index-set name.
    OPERATOR_IMPORT_INDEX_SET_CONFLICT = "operator_import_index_set_conflict";

    // ---- structural validation: the `error_type` of a `StructuralError`
    // (`validate.rs`), pinned by `tests/invalid/expected_errors.json`. ----

    /// A `ranges[*]`/expression reference to an undeclared array index set.
    ARRAY_SHAPE_MISMATCH = "array_shape_mismatch" => ArrayShapeMismatch;
    /// Inline ARRAY data as the `default` of a variable that declares no
    /// `shape` (esm-spec §6.3). Inline array data is a shaped variable's value,
    /// so with no shape there is nothing for the array to fill.
    ARRAY_DEFAULT_WITHOUT_SHAPE = "array_default_without_shape" => ArrayDefaultWithoutShape;
    /// A variable bound (`lb` / `ub`) referring to the variable it bounds, or
    /// to an observed whose definition depends on it (esm-spec §6.3.2).
    VARIABLE_BOUND_CIRCULAR = "variable_bound_circular" => VariableBoundCircular;
    /// A variable bound referring to a variable whose declared shape is
    /// neither scalar nor the bounded variable's (esm-spec §6.3.2).
    VARIABLE_BOUND_SHAPE_MISMATCH = "variable_bound_shape_mismatch" => VariableBoundShapeMismatch;
    /// Numeric bounds with `lb > ub` (esm-spec §6.3.2).
    VARIABLE_BOUNDS_INVERTED = "variable_bounds_inverted" => VariableBoundsInverted;
    /// An equation graph that depends on itself.
    CIRCULAR_DEPENDENCY = "circular_dependency" => CircularDependency;
    /// A parameter `update` naming no declared data source.
    DATA_SOURCE_UNDEFINED = "data_source_undefined" => DataSourceUndefined;
    /// The deprecated `from.records_per_sample` on a rule that is not
    /// `data`, or a data-fed parameter's written `records_per_sample` (its
    /// own, else its source's `temporal.records_per_sample`) that disagrees
    /// with the number of records its record shape gives it (esm-spec §8.5.1).
    RECORDS_PER_SAMPLE_INVALID = "records_per_sample_invalid" => RecordsPerSampleInvalid;
    /// An index set carrying `"records": true` whose `size` is not 2
    /// (esm-spec §8.5.1).
    RECORD_AXIS_INVALID = "record_axis_invalid" => RecordAxisInvalid;
    /// A data-fed parameter's record shape names a record axis anywhere but
    /// first, or its several record shapes disagree about beginning with one
    /// (esm-spec §8.5.1).
    RECORD_AXIS_MISPLACED = "record_axis_misplaced" => RecordAxisMisplaced;
    /// A data-fed parameter's record shape begins with a record axis while its
    /// source declares no `temporal` block or no `temporal.start` (esm-spec
    /// §8.5.1).
    RECORD_AXIS_TIME_INVARIANT_SOURCE = "record_axis_time_invariant_source" => RecordAxisTimeInvariantSource;
    /// A data-fed parameter (`update` of `kind: "data"`, esm-spec §5.4/§8.5)
    /// reached a build with NOTHING bound to it — no provider, no loaded
    /// array, no caller-supplied `p` value. Raised at CONSTRUCTION, before any
    /// right-hand side is built, naming the parameter, the `data_sources`
    /// entry and what to pass. The complement of `data_source_undefined`,
    /// which is the VALIDATOR's finding about an `update.source` that names no
    /// declared entry; this one is the BUILD's finding about a source that
    /// resolves perfectly well and that nothing supplied data for
    /// (CONFORMANCE_SPEC §5.46).
    DATA_SOURCE_UNBOUND = "data_source_unbound";
    /// `providers_from_document` was to build a data source (one the caller
    /// named in `loaders` or, when it named none, one a parameter reads) that
    /// declares no `metadata.esio_format` (esm-spec §8.1.1). Refused, never
    /// skipped: a skipped source leaves its consumers on their `default`.
    DATA_SOURCE_READER_UNRESOLVED = "data_source_reader_unresolved";
    /// A `data_sources[*].source.url_template` (or `mirrors` entry) that
    /// cannot be resolved to a URL at load time (esm-spec §8.2.1): an
    /// unexpanded `${VAR}` — §8.2 does not expand environment variables
    /// into a source's location at all — or a resolved path carrying a `?`
    /// or `#`. The message names the offending data source and template.
    DATA_SOURCE_URL_UNRESOLVED = "data_source_url_unresolved";
    /// Two mounts contribute the same `data_sources` name to one mounting
    /// document with entries that differ after `url_substitutions` and
    /// location resolution (esm-spec §4.7 "A mounted document's data
    /// sources"). The message names the source and both edges.
    DATA_SOURCE_MERGE_CONFLICT = "data_source_merge_conflict";
    /// A mount edge's `url_substitutions` key names no bare `{name}`
    /// placeholder of any `url_template` / `mirrors` entry of the referenced
    /// document's `data_sources` (esm-spec §4.7 "Binding a data source's
    /// location at the mount"): an edge never invents a placeholder.
    URL_SUBSTITUTION_UNKNOWN_NAME = "url_substitution_unknown_name";
    /// An expression ranges over a `kind: "derived"` index set whose producer
    /// could not be materialized at build (esm-spec §9.6.6).
    DERIVED_INDEX_SET_UNMATERIALIZED = "derived_index_set_unmaterialized";
    /// A `distinct` key or a value-invention `join` column evaluates to NaN —
    /// a lib/relational.esm key template's out-of-range, non-integral or NaN
    /// component (esm-spec §9.6.6). The message names the column.
    VALUE_INVENTION_KEY_OUT_OF_RANGE = "value_invention_key_out_of_range";
    /// A domain axis whose units disagree with the coordinate's.
    DOMAIN_UNIT_MISMATCH = "domain_unit_mismatch" => DomainUnitMismatch;
    /// A model whose equation count cannot match its unknown count.
    EQUATION_COUNT_MISMATCH = "equation_count_mismatch" => EquationCountMismatch;
    /// An equation whose left-hand side names a parameter — bare, indexed,
    /// inside a `faq`, or through a scoped reference into a subsystem
    /// (esm-spec §6.3.1). An equation defines unknowns only.
    EQUATION_DEFINES_PARAMETER = "equation_defines_parameter" => EquationDefinesParameter;
    /// An event `affect` writing a parameter rather than an unknown.
    EVENT_AFFECTS_PARAMETER = "event_affects_parameter" => EventAffectsParameter;
    /// An event referring to a variable the model does not declare.
    EVENT_VAR_UNDECLARED = "event_var_undeclared" => EventVarUndeclared;
    /// A coupling `factor` carrying an expression transform.
    FACTOR_WITH_EXPRESSION_TRANSFORM = "factor_with_expression_transform" => FactorWithExpressionTransform;
    /// A `faq`'s `expr` or `filter` reads a variable declared with a non-empty
    /// `shape` by BARE name in an elementwise position (esm-spec §4.3.1
    /// "Shaped variables inside a `faq`"): the node names its axes by its
    /// range symbols, so the read must say which ones, `index(v, i, …)`.
    FAQ_BARE_ARRAY_OPERAND = "faq_bare_array_operand" => FaqBareArrayOperand;
    /// A `faq` with no output index has a computed or literal array in its
    /// `expr` or `filter`, and nothing says which element of it a tuple reads
    /// (esm-spec §4.3.1). Refused when the model is built.
    FAQ_ARRAY_BODY = "faq_array_body";
    /// An `ic` block inside a reaction system (§4.7).
    IC_IN_REACTION_SYSTEM = "ic_in_reaction_system" => IcInReactionSystem;
    /// A bare-index observed definition (`index(V, k…) ~ rhs`, esm-spec §6.3.1)
    /// outside the runnable form: the RHS is not a `faq` whose `output_idx`
    /// names the subscripts in order. Refused when the model is built.
    INDEXED_DEFINITION_UNSUPPORTED_FORM = "indexed_definition_unsupported_form";
    /// A `broadcast` node whose `fn` names no scalar operator.
    INVALID_BROADCAST_FN = "invalid_broadcast_fn" => InvalidBroadcastFn;
    /// A `join.on` key of a type the join cannot compare.
    JOIN_KEY_INVALID_TYPE = "join_key_invalid_type" => JoinKeyInvalidType;
    /// A `join.on` key naming a ragged or derived range directly (its loop
    /// symbol or the index set), which has no agreed key value per position
    /// (CONFORMANCE_SPEC §5.5.8).
    JOIN_KEY_KIND = "join_key_kind" => JoinKeyKind;
    /// A `join.on` key whose range symbol the document does not determine —
    /// its index set is drawn by more than one of the node's ranges and the
    /// clause names no `syms` (CONFORMANCE_SPEC §5.5.8).
    JOIN_SIDE_AMBIGUOUS = "join_side_ambiguous" => JoinSideAmbiguous;
    /// A `join.syms` entry that is not a range symbol of the node.
    JOIN_SYMS_UNKNOWN_SYMBOL = "join_syms_unknown_symbol" => JoinSymsUnknownSymbol;
    /// A null entry in a reaction list.
    NULL_REACTION = "null_reaction" => NullReaction;
    /// A dependency cycle among a model's OBSERVED unknowns (esm-spec §4.9.6):
    /// `a` is defined in terms of `b`, `b` (transitively) in terms of `a`, so
    /// no evaluation order satisfies both definitions. The self-edge of a
    /// §4.3.1.1 recurrence CANDIDATE is not such an edge and is dropped.
    OBSERVED_CYCLE = "observed_cycle" => ObservedCycle;
    /// An output name that matches no variable exactly and whose last dotted
    /// segment is shared by more than one variable: `derive_output_plan`'s
    /// `observed` request (CONFORMANCE_SPEC §5.17.4). A last-segment match is
    /// accepted only when it designates exactly one variable.
    AMBIGUOUS_OUTPUT_NAME = "ambiguous_output_name";
    /// An `operator` whose declared variable the model does not have.
    OPERATOR_VARIABLE_MISSING = "operator_variable_missing" => OperatorVariableMissing;
    /// A non-value-invention `faq` ranges over a `kind: "ragged"` index set
    /// but its body never reads that set's `values` array (esm-spec §4.3.1
    /// "Ragged ranges"): the range binds the POSITION k in 1..offsets[parent],
    /// so the body reads positions where the author meant members.
    RAGGED_VALUES_NOT_GATHERED = "ragged_values_not_gathered" => RaggedValuesNotGathered;
    /// A `faq`'s `output_idx` names one symbol more than once (esm-spec
    /// §4.3.1): a symbol names one loop, so two axes would share one index.
    REPEATED_OUTPUT_INDEX = "repeated_output_index" => RepeatedOutputIndex;
    /// A `faq`'s `output_idx` names a symbol with no `ranges` entry (esm-spec
    /// §4.3.1), in a node that is no value invention, whose `key` or `distinct`
    /// makes the axis.
    OUTPUT_INDEX_WITHOUT_RANGE = "output_index_without_range" => OutputIndexWithoutRange;
    /// A tile's owned or storage box is malformed: an unknown index set, a
    /// face set not declared against a decomposed axis, a box outside
    /// `1..N`, or an owned box not inside its storage box (API_SPEC §5.8).
    RANGE_BOX_INVALID = "range_box_invalid";
    /// A range restriction met a rule whose locality is global along a
    /// decomposed axis: a 0-d state write on a tile, or a contraction, scan or
    /// data-dependent gather along the axis. Names the rule and the axis.
    RANGE_GLOBAL_LOCALITY = "range_global_locality";
    /// A tile reads an in-domain cell its storage box does not hold. Names the
    /// rule, the variable, the axis and the missing cells.
    RANGE_HALO_INSUFFICIENT = "range_halo_insufficient";
    /// `select`'s `writes` omits a variable its kept terms write.
    RANGE_SELECTION_WRITES_INCOMPLETE = "range_selection_writes_incomplete";
    /// `solve` or `init` on a Problem `strip` removed constructs from
    /// (API_SPEC §5.8, "Strip and expose"). Names the removed classes.
    STRIPPED_PROBLEM_NOT_SOLVABLE = "stripped_problem_not_solvable";
    /// A kernel spec's output, `dt_params` entry or map target does not
    /// resolve against the stripped flattened system. Names the kernel and
    /// the output.
    KERNEL_OUTPUT_UNRESOLVED = "kernel_output_unresolved";
    /// An event affect compiled as a kernel reads, bare, a variable its event
    /// also assigns. Names the event and the variable.
    AFFECT_READS_POST_VALUE = "affect_reads_post_value";
    /// A causal self-read (esm-spec §4.3.1.1) that is not strictly earlier
    /// along exactly one axis.
    RECURRENCE_NOT_WELLFOUNDED = "recurrence_not_wellfounded" => RecurrenceNotWellfounded;
    /// A causal self-read the runtime cannot restrict to one cell.
    RECURRENCE_UNSUPPORTED_FORM = "recurrence_unsupported_form" => RecurrenceUnsupportedForm;
    /// The members of a recurrence group (esm-spec §4.3.1.2) do not share one
    /// cell frame and recurrence axis.
    RECURRENCE_GROUP_AXIS_MISMATCH = "recurrence_group_axis_mismatch" => RecurrenceGroupAxisMismatch;
    /// A continuous or discrete event, or an implicit equation, reached an
    /// evaluator that cannot run it (esm-spec §9.6.6).
    UNSUPPORTED_CONSTRUCT = "unsupported_construct";
    /// An equation reads a `callback` coupling variable, and no callback is
    /// registered to supply it at construction (esm-spec §9.6.6).
    CALLBACK_UNREGISTERED = "callback_unregistered";
    /// `ProblemOptions::compiler` named a value outside the closed vocabulary
    /// of API_SPEC §5.8 (`interpreter`, `native`, `xla`, `mtk`, `sympy`,
    /// `jax`).
    COMPILER_UNKNOWN = "compiler_unknown";
    /// The named compiler is in the vocabulary, but this binding, build or
    /// process cannot provide it — a compiler this binding does not implement,
    /// a Cargo feature not compiled in, a runtime not configured. The message
    /// names what would have to be loaded or built. Never answered by running
    /// a different compiler (esm-libraries-spec §2.5.10).
    COMPILER_UNAVAILABLE = "compiler_unavailable";
    /// The chosen compiler cannot run this document. Raised at BUILD, naming
    /// the compiler, the rule (an equation or an observed, component-qualified)
    /// and the reason. A refusal, never a fallback.
    COMPILER_REFUSED_RULE = "compiler_refused_rule";
    /// A relational node in a continuous (ODE-position) expression.
    RELATIONAL_NODE_IN_CONTINUOUS = "relational_node_in_continuous" => RelationalNodeInContinuous;
    /// A `faq` binder (a `ranges` key or an `output_idx` entry) spelled
    /// with a globally-scoped name — the document's independent variable
    /// (esm-spec §11.3) or the §6.4 `_var` placeholder — which every consumer
    /// resolves by name before the loop bindings, so the symbol would never
    /// address the loop it declares.
    RESERVED_INDEX_SYMBOL = "reserved_index_symbol";
    /// A DECLARATION — a `variables` key, a reaction species, or a reaction
    /// parameter — spelled with a globally-scoped name: the document's
    /// independent variable (esm-spec §11.3) or the §6.4 `_var` placeholder.
    /// Both are in scope in every component and are resolved by name ahead of
    /// the declaration maps, so the declaration is unreachable and every reader
    /// silently receives the implicit symbol instead (§4.9.1.1).
    RESERVED_VARIABLE_NAME = "reserved_variable_name" => ReservedVariableName;
    /// A DECLARATION key — a top-level model, reaction system or coupling
    /// role, or a component's subsystem, variable, species or parameter —
    /// containing `.` (esm-spec §4.9.1.3). A scoped reference is split on `.`
    /// and walked segment by segment, so no reference can reach the key, and
    /// it can collide with a nested path spelled the same way.
    DOTTED_DECLARATION_KEY = "dotted_declaration_key" => DottedDeclarationKey;
    /// An empty key in one of the maps `dotted_declaration_key` covers
    /// (esm-spec §4.9.1.6): the empty string is not a usable scoped path
    /// segment.
    EMPTY_DECLARATION_KEY = "empty_declaration_key" => EmptyDeclarationKey;
    /// A `domain.independent_variable` containing `.` (esm-spec §4.9.1.5): it
    /// could equal the flat name of a declared variable, which flattening
    /// could then not tell apart from time.
    DOTTED_INDEPENDENT_VARIABLE = "dotted_independent_variable" => DottedIndependentVariable;
    /// A key naming both a top-level model and a top-level reaction system
    /// (esm-spec §4.9.1.4). The first segment of a scoped reference is looked
    /// up in either map, so the two share one namespace and the reference
    /// would be ambiguous.
    DUPLICATE_COMPONENT_KEY = "duplicate_component_key" => DuplicateComponentKey;
    /// An inline test's override key that matches no declared name (esm-spec §6.6.2).
    UNKNOWN_OVERRIDE_KEY = "unknown_override_key" => UnknownOverrideKey;
    /// An assertion whose form does not match its target's declared rank (esm-spec §6.6.5).
    ASSERTION_RANK_MISMATCH = "assertion_rank_mismatch" => AssertionRankMismatch;
    /// Array data on an inline-test override of a scalar variable (esm-spec §6.6.2).
    ARRAY_OVERRIDE_WITHOUT_SHAPE = "array_override_without_shape" => ArrayOverrideWithoutShape;
    /// An assertion's `coords` names a key outside its target's `shape`, pins
    /// a position that resolves outside `1..size`, or leaves an axis of
    /// extent > 1 unpinned (esm-spec §6.6.5 convention 1).
    ASSERTION_COORDS_INVALID = "assertion_coords_invalid" => AssertionCoordsInvalid;
    /// Inline array data (a shaped variable's `default`, or an inline test's
    /// override value) whose extents, rank or nesting disagree with the
    /// declared `shape` after metaparameter folding (esm-spec §6.3, §6.6.2).
    INLINE_ARRAY_SHAPE_MISMATCH = "inline_array_shape_mismatch" => InlineArrayShapeMismatch;
    /// Two or more expression nodes of one document carry the same `id`
    /// (esm-spec §4.7): ids are unique per document because `from_faq`
    /// resolves at document scope.
    DUPLICATE_NODE_ID = "duplicate_node_id" => DuplicateNodeId;
    /// An analytic reference reads the independent variable free (esm-spec §6.6.5).
    REFERENCE_MENTIONS_TIME = "reference_mentions_time" => ReferenceMentionsTime;
    /// A provable dimensional inconsistency, promoted from a unit finding.
    UNIT_INCONSISTENCY = "unit_inconsistency" => UnitInconsistency;
    /// A declared unit string that denotes no real unit, promoted from a
    /// unit finding.
    UNIT_PARSE_ERROR = "unit_parse_error" => UnitParseError;
    /// A reference to an index set the document does not declare.
    UNDEFINED_INDEX_SET = "undefined_index_set" => UndefinedIndexSet;
    /// A reference to an operator the registry does not carry.
    UNDEFINED_OPERATOR = "undefined_operator" => UndefinedOperator;
    /// A reference to a parameter the component does not declare.
    UNDEFINED_PARAMETER = "undefined_parameter" => UndefinedParameter;
    /// A reference to a species the reaction system does not declare.
    UNDEFINED_SPECIES = "undefined_species" => UndefinedSpecies;
    /// A coupling endpoint naming no declared component.
    UNDEFINED_SYSTEM = "undefined_system" => UndefinedSystem;
    /// A reference to a variable the component does not declare.
    UNDEFINED_VARIABLE = "undefined_variable" => UndefinedVariable;
    /// A string subscript of an `index` on an equation's left-hand side that
    /// no enclosing left-hand `faq` binds — nor, for the bare-index definition,
    /// the right-hand `faq`'s `output_idx` (esm-spec §6.3.1).
    UNBOUND_INDEX_SYMBOL = "unbound_index_symbol" => UnboundIndexSymbol;
    /// An evaluable-core op (esm-spec §4.2) with no evaluation rule in the
    /// evaluator a model was built for (esm-spec §9.6.6). Carried by
    /// `CompileError::UnevaluableOperatorError`.
    UNEVALUABLE_OPERATOR = "unevaluable_operator";
    /// A scoped reference (`A.b`) that resolves to nothing.
    UNRESOLVED_SCOPED_REF = "unresolved_scoped_ref" => UnresolvedScopedRef;
    /// A `variable_map` expression transform that does not reference the
    /// entry's `from` variable, refused at flatten (esm-spec §10.4).
    VARIABLE_MAP_TRANSFORM_MISSING_FROM = "variable_map_transform_missing_from";

    // ---- unit FINDING kinds (`units.rs`): a second, smaller vocabulary
    // carried on `UnitWarning.code` rather than on a `StructuralError`. The
    // first two state a defect in the FILE, the third a limit of the ANALYSIS,
    // the fourth a warning ahead of a future version's literal rule.
    // Shared verbatim with Go's `UnitFinding*` and TypeScript's
    // `UnitWarning['code']` union. ----

    /// A PROVABLE dimensional inconsistency.
    DIMENSIONAL_MISMATCH = "dimensional_mismatch";
    /// A declared unit string that does not denote a real unit.
    UNPARSEABLE_UNIT = "unparseable_unit";
    /// The checker cannot DETERMINE a dimension — not a defect in the file.
    ANALYSIS = "analysis";
    /// A WARNING: a check site the current neutral-literal rule passes or
    /// skips fails once a nonzero bare numeric literal is read as
    /// dimensionless at scale 1 (esm-spec §4.8.6). Never changes validity.
    UNITS_DIMENSIONLESS_LITERAL_MISMATCH = "units_dimensionless_literal_mismatch";

}

/// Every diagnostic code string in [`ERROR_CODES`], sorted. Handy for
/// cross-binding vocabulary diffs and for asserting in a test that a raise
/// site uses a registered code. Mirrors Julia's `error_code_names()`.
pub fn error_code_names() -> Vec<&'static str> {
    let mut values: Vec<&'static str> = ERROR_CODES.iter().map(|(_, value)| *value).collect();
    values.sort_unstable();
    values
}

/// The diagnostic codes esm 2.4.0 renamed (esm-spec §9.6.6, "Renamed
/// codes"): `(old spelling, new code)`. This binding reports only the new
/// codes; a harness or tool that matches an old spelling reads it as the new
/// one through [`canonical_error_code`]. Mirrors Julia's `ERROR_CODE_ALIASES`.
pub const ERROR_CODE_ALIASES: &[(&str, &str)] = &[
    (
        "apply_expression_template_unknown_template",
        codes::OPERATOR_UNKNOWN_DEFINITION,
    ),
    (
        "apply_expression_template_bindings_mismatch",
        codes::OPERATOR_BINDINGS_MISMATCH,
    ),
    (
        "apply_expression_template_recursive_body",
        codes::OPERATOR_RECURSIVE_BODY,
    ),
    (
        "apply_expression_template_invalid_declaration",
        codes::OPERATOR_INVALID_DEFINITION,
    ),
    (
        "apply_expression_template_version_too_old",
        codes::OPERATOR_VERSION_TOO_OLD,
    ),
    (
        "template_constraint_unknown_index_set",
        codes::OPERATOR_CONSTRAINT_UNKNOWN_INDEX_SET,
    ),
    (
        "template_body_expansion_too_deep",
        codes::OPERATOR_BODY_EXPANSION_TOO_DEEP,
    ),
    (
        "template_library_illegal_payload",
        codes::OPERATOR_LIBRARY_ILLEGAL_PAYLOAD,
    ),
    (
        "subsystem_ref_is_template_library",
        codes::SUBSYSTEM_REF_IS_OPERATOR_LIBRARY,
    ),
    (
        "template_inject_target_unknown",
        codes::OPERATOR_INJECT_TARGET_UNKNOWN,
    ),
    (
        "template_inject_target_not_component",
        codes::OPERATOR_INJECT_TARGET_NOT_COMPONENT,
    ),
    (
        "template_inject_target_is_loader",
        codes::OPERATOR_INJECT_TARGET_IS_LOADER,
    ),
    (
        "template_body_references_coupling_rewritten_variable",
        codes::OPERATOR_BODY_REFERENCES_COUPLING_REWRITTEN_VARIABLE,
    ),
    (
        "template_body_references_pushdown_rewritten_variable",
        codes::OPERATOR_BODY_REFERENCES_PUSHDOWN_REWRITTEN_VARIABLE,
    ),
    (
        "template_import_unknown_name",
        codes::OPERATOR_IMPORT_UNKNOWN_NAME,
    ),
    (
        "template_import_not_library",
        codes::OPERATOR_IMPORT_NOT_LIBRARY,
    ),
    (
        "template_import_index_set_conflict",
        codes::OPERATOR_IMPORT_INDEX_SET_CONFLICT,
    ),
    (
        "template_import_unresolved",
        codes::OPERATOR_IMPORT_UNRESOLVED,
    ),
    (
        "template_import_rename_unknown_name",
        codes::OPERATOR_IMPORT_RENAME_UNKNOWN_NAME,
    ),
    (
        "template_import_rename_invalid",
        codes::OPERATOR_IMPORT_RENAME_INVALID,
    ),
    (
        "template_import_rename_collision",
        codes::OPERATOR_IMPORT_RENAME_COLLISION,
    ),
    (
        "template_import_name_conflict",
        codes::OPERATOR_IMPORT_NAME_CONFLICT,
    ),
    (
        "template_import_version_too_old",
        codes::OPERATOR_IMPORT_VERSION_TOO_OLD,
    ),
    (
        "template_import_rebind_unknown_name",
        codes::OPERATOR_IMPORT_REBIND_UNKNOWN_NAME,
    ),
    ("template_import_cycle", codes::OPERATOR_IMPORT_CYCLE),
    (
        "template_import_is_coupling_library",
        codes::OPERATOR_IMPORT_IS_COUPLING_LIBRARY,
    ),
];

/// The current spelling of a diagnostic code: `code` itself, or the new code
/// an old esm-2.3 spelling is an alias of ([`ERROR_CODE_ALIASES`], esm-spec
/// §9.6.6).
pub fn canonical_error_code(code: &str) -> &str {
    ERROR_CODE_ALIASES
        .iter()
        .find(|(old, _)| *old == code)
        .map_or(code, |(_, new)| new)
}

/// Parse a `major.minor.patch` version string into its numeric components.
/// Returns `None` for anything that is not exactly three dot-separated
/// non-negative integers. Shared by the load-time spec-version gates, the
/// migration module, and version-compatibility checking, so all agree on
/// what counts as a well-formed version token.
pub fn parse_semver(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

#[cfg(test)]
mod error_code_tests {
    use super::{ERROR_CODES, error_code_names};

    /// The registry invariants Julia's `error_hierarchy_test.jl` and
    /// TypeScript's `errors.test.ts` assert on their own registries: each name
    /// is the SCREAMING_SNAKE_CASE form of its value, and no value repeats.
    #[test]
    fn error_codes_are_well_formed() {
        for (name, value) in ERROR_CODES {
            assert_eq!(
                *name,
                value.to_uppercase(),
                "registry name {name} is not the SCREAMING_SNAKE form of {value}"
            );
            assert!(
                value
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "code {value} is not snake_case"
            );
        }
        let mut seen = error_code_names();
        let count = seen.len();
        seen.dedup();
        assert_eq!(count, seen.len(), "duplicate code value in ERROR_CODES");
    }

    /// The full vocabulary, pinned value by value. The code strings are a
    /// cross-binding contract (`tests/invalid/expected_errors.json` and the
    /// peer bindings' registries match on them), so a registry edit that
    /// drops, renames, or retypes one must fail here rather than surface as a
    /// conformance break later.
    #[test]
    fn the_diagnostic_vocabulary_is_pinned() {
        let expected: Vec<&str> = vec![
            "affect_reads_post_value",
            "ambiguous_output_name",
            "ambiguous_subsystem_ref",
            "analysis",
            "array_default_without_shape",
            "array_override_without_shape",
            "array_shape_mismatch",
            "assertion_coords_invalid",
            "assertion_rank_mismatch",
            "callback_unregistered",
            "circular_dependency",
            "compiler_refused_rule",
            "compiler_unavailable",
            "compiler_unknown",
            "conflicting_derivative",
            "const_units_version_too_old",
            "coupling_edge_unknown_role",
            "coupling_import_bind_not_a_component",
            "coupling_import_not_library",
            "coupling_import_role_unbound",
            "coupling_import_unknown_role",
            "coupling_import_unresolved",
            "coupling_library_illegal_payload",
            "coupling_library_nested_import",
            "coupling_role_unused",
            "data_source_merge_conflict",
            "data_source_reader_unresolved",
            "data_source_unbound",
            "data_source_undefined",
            "data_source_url_unresolved",
            "definition_unit_mismatch",
            "deprecated_field",
            "deprecated_op",
            "deprecated_system_kind",
            "derived_index_set_unmaterialized",
            "dimensional_mismatch",
            "domain_unit_mismatch",
            "dotted_declaration_key",
            "dotted_independent_variable",
            "duplicate_component_key",
            "duplicate_node_id",
            "element_type_uncarried",
            "empty_declaration_key",
            "enum_duplicate_value",
            "enum_invalid_args",
            "enum_lowering_residual",
            "equation_count_mismatch",
            "equation_defines_parameter",
            "event_affects_parameter",
            "event_var_undeclared",
            "factor_with_expression_transform",
            "faq_array_body",
            "faq_bare_array_operand",
            "faq_version_too_old",
            "float_join_key",
            "ic_in_reaction_system",
            "ic_invalid_argument",
            "ic_system_unbalanced",
            "ic_system_unsolved",
            "index_set_size_negative",
            "indexed_definition_unsupported_form",
            "inline_array_shape_mismatch",
            "invalid_broadcast_fn",
            "invalid_enums_block",
            "join_key_invalid_type",
            "join_key_kind",
            "join_side_ambiguous",
            "join_syms_unknown_symbol",
            "kernel_output_unresolved",
            "key_precision_insufficient",
            "key_precision_unspecified",
            "lift_over_invalid",
            "lift_over_unsupported",
            "makearray_region_inverted",
            "makearray_region_out_of_range",
            "metaparameter_name_conflict",
            "metaparameter_type_error",
            "metaparameter_unbound",
            "mount_form_unsupported",
            "null_reaction",
            "observed_cycle",
            "operator_argument_captured",
            "operator_arity_mismatch",
            "operator_bindings_mismatch",
            "operator_body_expansion_too_deep",
            "operator_body_references_coupling_rewritten_variable",
            "operator_body_references_pushdown_rewritten_variable",
            "operator_constraint_unknown_index_set",
            "operator_defines_core_op",
            "operator_field_bound_to_call",
            "operator_free_name_captured",
            "operator_import_cycle",
            "operator_import_index_set_conflict",
            "operator_import_is_coupling_library",
            "operator_import_name_conflict",
            "operator_import_not_library",
            "operator_import_rebind_unknown_name",
            "operator_import_rename_collision",
            "operator_import_rename_invalid",
            "operator_import_rename_unknown_name",
            "operator_import_unknown_name",
            "operator_import_unresolved",
            "operator_import_version_too_old",
            "operator_inject_target_is_loader",
            "operator_inject_target_not_component",
            "operator_inject_target_unknown",
            "operator_invalid_definition",
            "operator_library_illegal_payload",
            "operator_param_unread",
            "operator_recursive_body",
            "operator_unknown_definition",
            "operator_variable_missing",
            "operator_version_too_old",
            "output_index_without_range",
            "parse_error",
            "placeholder_axis_missing",
            "placeholder_instance_ambiguous",
            "placeholder_scope_name_taken",
            "placeholder_unknown_not_repeated",
            "placeholder_version_too_old",
            "precision_choice_conflict",
            "pushdown_computed_cell_position",
            "ragged_values_not_gathered",
            "range_box_invalid",
            "range_global_locality",
            "range_halo_insufficient",
            "range_selection_writes_incomplete",
            "record_axis_invalid",
            "record_axis_misplaced",
            "record_axis_time_invariant_source",
            "records_per_sample_invalid",
            "recurrence_group_axis_mismatch",
            "recurrence_not_wellfounded",
            "recurrence_unsupported_form",
            "reference_mentions_time",
            "relational_node_in_continuous",
            "removed_op",
            "repeated_output_index",
            "reserved_index_symbol",
            "reserved_variable_name",
            "rewrite_rule_nonterminating",
            "solver_external_unresolved",
            "solver_external_version_too_old",
            "solver_time_span_invalid",
            "solver_time_span_version_too_old",
            "solver_version_too_old",
            "special_function_version_too_old",
            "stripped_problem_not_solvable",
            "subsystem_index_set_conflict",
            "subsystem_index_set_rename_unknown_name",
            "subsystem_index_set_rename_unsupported_mount_form",
            "subsystem_ref_is_coupling_library",
            "subsystem_ref_is_operator_library",
            "time_origin_invalid",
            "timestamp_malformed",
            "timestamp_no_calendar_day",
            "tolerance_abs_not_binding",
            "tolerance_below_working_precision",
            "toplevel_model_ref_unresolved",
            "unbound_index_symbol",
            "undefined_index_set",
            "undefined_operator",
            "undefined_parameter",
            "undefined_species",
            "undefined_system",
            "undefined_variable",
            "unevaluable_operator",
            "unit_inconsistency",
            "unit_parse_error",
            "units_dimensionless_literal_mismatch",
            "unknown_enum",
            "unknown_enum_symbol",
            "unknown_override_key",
            "unlowered_operator",
            "unparseable_unit",
            "unresolved_scoped_ref",
            "unresolved_subsystem_ref",
            "unsupported_construct",
            "url_substitution_unknown_name",
            "value_invention_key_out_of_range",
            "variable_bound_circular",
            "variable_bound_shape_mismatch",
            "variable_bounds_inverted",
            "variable_bounds_version_too_old",
            "variable_map_transform_missing_from",
        ];
        assert_eq!(error_code_names(), expected);
    }

    /// The code column of the esm-spec §9.6.6 table. That table is
    /// "cross-language uniform", so every binding's registry must carry it.
    fn spec_diagnostic_codes() -> Vec<String> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../esm-spec.md");
        let spec = std::fs::read_to_string(path).expect("read esm-spec.md");
        let section = spec
            .split("\n#### ")
            .find(|part| part.starts_with("9.6.6 "))
            .expect("esm-spec.md has no §9.6.6 heading");
        section
            .lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("| `")?;
                let code = &rest[..rest.find("` |")?];
                code.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    .then(|| code.to_string())
            })
            .collect()
    }

    #[test]
    fn every_spec_diagnostic_code_is_registered() {
        let codes = spec_diagnostic_codes();
        // Guard the extraction: a heading or table-layout change that matched
        // nothing would pass the membership check vacuously.
        assert!(
            codes.len() >= 30,
            "extracted only {} codes from the §9.6.6 table",
            codes.len()
        );
        let registered = error_code_names();
        // The renamed-codes table lists each esm-2.3 spelling beside its new
        // code: an old spelling is registered as an alias of it.
        let missing: Vec<&String> = codes
            .iter()
            .filter(|c| {
                !registered.contains(&c.as_str())
                    && !super::ERROR_CODE_ALIASES.iter().any(|(old, _)| old == c)
            })
            .collect();
        assert!(
            missing.is_empty(),
            "§9.6.6 codes missing from ERROR_CODES: {missing:?}"
        );
    }

    /// The structural-validation codes render off the registry, so the
    /// `StructuralError.error_type` wire values stay pinned to it.
    #[test]
    fn structural_error_codes_come_from_the_registry() {
        use crate::validate::StructuralErrorCode;
        assert_eq!(
            StructuralErrorCode::UndefinedVariable.to_string(),
            super::codes::UNDEFINED_VARIABLE
        );
        assert_eq!(
            StructuralErrorCode::ArrayShapeMismatch.to_string(),
            super::codes::ARRAY_SHAPE_MISMATCH
        );
        assert_eq!(
            StructuralErrorCode::ObservedCycle.to_string(),
            super::codes::OBSERVED_CYCLE
        );
    }
}
