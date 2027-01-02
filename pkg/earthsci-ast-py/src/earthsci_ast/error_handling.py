"""THE single registry of stable, machine-readable diagnostic codes for the
ESM format.

Single source of truth
----------------------
Every stable diagnostic-code string in the Python binding is defined here, in
one of two co-located representations (see "Why two representations coexist"
below). A maintainer adding or auditing a code therefore has exactly ONE place
to look -- this module:

* :class:`ErrorCode` -- an ``Enum`` of the *validation* codes emitted by the
  dataclass-level validator (:mod:`earthsci_ast.validation`) as coded
  ``ValidationError`` records.
* module-level ``str`` constants -- the *template*, *coupling*,
  *metaparameter*, *enum*, and *load* code families raised as
  ``ExpressionTemplateError`` / ``EnumLoweringError`` / ``ParseError`` during
  load-time lowering, where the code travels as a bare ``code=`` string.

These ``str`` constants are *defined* here and imported directly by their
consumers (``from earthsci_ast.error_handling import <CODE>``).

Cross-binding contract
----------------------
The VALUES of every code below are CROSS-BINDING CONTRACT STRINGS: the same
values are emitted by every language binding (Julia, TypeScript, Python, Rust,
Go) and are asserted verbatim by the shared conformance fixtures
(``tests/invalid/expected_errors.json`` and friends). Renaming a Python symbol
is safe; changing the string it holds is a cross-language breaking change
requiring a spec rev. Never change a value.

Why two representations coexist
-------------------------------
The two forms are a deliberate, load-bearing distinction, not an accident:

* ``ErrorCode`` members are emitted as coded ``ValidationError`` records by the
  validator, so an ``Enum`` gives them identity, ``repr`` and exhaustiveness for
  the validator path.
* The template / coupling / enum codes are attached as bare
  ``code=`` strings on ``ExpressionTemplateError`` (the cross-binding raise
  path), where consumers pass the constant directly -- e.g.
  ``code=OPERATOR_IMPORT_UNRESOLVED`` -- so bare ``str`` constants avoid a
  ``.value`` unwrap at every raise site and keep the five importer modules
  (``lower_expression_templates``, ``coupling_imports``,
  ``enums``, ``template_imports``, ``parse``) unchanged.

Import-cycle safety
-------------------
This module imports only the standard library, so it is a true leaf: any module
(including :mod:`earthsci_ast.parse` and the template machinery) can import it
without creating an import cycle.
"""

from __future__ import annotations

from collections.abc import Mapping
from enum import Enum
from types import MappingProxyType

# ===========================================================================
# Validation codes
# ---------------------------------------------------------------------------
# Emitted by the dataclass-level validator (:mod:`earthsci_ast.validation`) as
# coded ``ValidationError`` records. Modelled as an ``Enum`` so they carry
# identity/repr through the validator path.
# ===========================================================================


class ErrorCode(Enum):
    """Error codes for ESM validation.

    The values are stable machine-readable diagnostic strings shared across
    the language bindings: they are part of the cross-binding contract and must
    never change. The template / coupling / enum / load code families live
    alongside this enum as module-level ``str`` constants (see the module
    docstring for why the two representations coexist).
    """

    SCHEMA_VALIDATION_ERROR = "schema_validation_error"
    EQUATION_COUNT_MISMATCH = "equation_count_mismatch"
    UNDEFINED_VARIABLE = "undefined_variable"
    UNDEFINED_SPECIES = "undefined_species"
    UNDEFINED_PARAMETER = "undefined_parameter"
    UNDEFINED_SYSTEM = "undefined_system"
    UNRESOLVED_SCOPED_REF = "unresolved_scoped_ref"
    UNDEFINED_OPERATOR = "undefined_operator"
    NULL_REACTION = "null_reaction"
    EVENT_VAR_UNDECLARED = "event_var_undeclared"
    # esm 1.0.0. An event affects UNKNOWNS ONLY: a parameter that changes during
    # a run declares its own `update`, so `discrete_parameters` and the event
    # `functional_affect` are gone and the defect they described is reached
    # through `affects`.
    EVENT_AFFECTS_PARAMETER = "event_affects_parameter"
    EQUATION_DEFINES_PARAMETER = "equation_defines_parameter"
    UNBOUND_INDEX_SYMBOL = "unbound_index_symbol"
    # esm 1.0.0. A data source is not a component, so `update.source` is the only
    # way a document can name one -- and it MUST resolve.
    DATA_SOURCE_UNDEFINED = "data_source_undefined"
    # esm-spec §8.5.1: the deprecated `from.records_per_sample` on a non-`data`
    # rule, or a written `records_per_sample` (the rule's own, else the
    # source's) that disagrees with the count the record shape gives.
    RECORDS_PER_SAMPLE_INVALID = "records_per_sample_invalid"
    # esm-spec §8.5.1 rule 1: an index set with `"records": true` whose size is
    # not 2.
    RECORD_AXIS_INVALID = "record_axis_invalid"
    # esm-spec §8.5.1 rule 2: a data-fed record shape naming a record axis
    # anywhere but first, or record shapes that disagree about beginning with one.
    RECORD_AXIS_MISPLACED = "record_axis_misplaced"
    # esm-spec §8.5.1 rule 3: a record shape beginning with a record axis on a
    # source with no temporal start (time-invariant, so no successor record).
    RECORD_AXIS_TIME_INVARIANT_SOURCE = "record_axis_time_invariant_source"
    # A declared `system_kind` that contradicts the §6.3.1 derivation. The field
    # is optional and the derivation authoritative, so disagreement is always an
    # author error, never an override.
    SYSTEM_KIND_MISMATCH = "system_kind_mismatch"
    # A declaration spelled with a globally-scoped name -- the document's
    # independent variable, or the §6.4 `_var` placeholder (esm-spec §4.9.1.1).
    # Both resolve BY NAME ahead of the declaration maps, so the declaration is
    # unreachable and its readers silently get the implicit symbol instead.
    RESERVED_VARIABLE_NAME = "reserved_variable_name"
    # esm-spec §4.9.1.3: a key containing `.` in a map scoped references walk
    # (top-level models / reaction_systems / coupling_roles, a component's
    # subsystems / variables / species / parameters). The walk splits on `.`, so
    # such a key is unreachable and can collide with a path it does reach.
    DOTTED_DECLARATION_KEY = "dotted_declaration_key"
    # esm-spec §4.9.1.6: an empty key in one of the same maps. The empty string
    # is not a usable path segment.
    EMPTY_DECLARATION_KEY = "empty_declaration_key"
    # esm-spec §4.9.1.5: a `domain.independent_variable` containing `.`. Every
    # flat name of a declared variable contains a `.`, so it could spell one.
    DOTTED_INDEPENDENT_VARIABLE = "dotted_independent_variable"
    # esm-spec §4.9.1.4: a key present in both the top-level `models` and
    # `reaction_systems` maps. The first segment of a scoped reference is looked
    # up in either, so the two maps share one namespace.
    DUPLICATE_COMPONENT_KEY = "duplicate_component_key"
    # esm-spec §6.6.2: an inline test's `initial_conditions` / `parameter_overrides`
    # key that matches no declared name under the override-key rules. Static, so a
    # typo'd key is named at validation rather than only when a runtime builds it.
    UNKNOWN_OVERRIDE_KEY = "unknown_override_key"
    # esm-spec §6.6.5: an assertion whose form does not match the declared rank of
    # the variable it names -- pointwise on a shaped variable, or `coords` /
    # `reduce` on a scalar one.
    ARRAY_OVERRIDE_WITHOUT_SHAPE = "array_override_without_shape"
    ASSERTION_RANK_MISMATCH = "assertion_rank_mismatch"
    REFERENCE_MENTIONS_TIME = "reference_mentions_time"
    # Inline array data as the `default` of a variable that declares no `shape`
    # (esm-spec §6.3). Inline array data is a SHAPED variable's value, so with no
    # shape there is nothing for the array to fill.
    ARRAY_DEFAULT_WITHOUT_SHAPE = "array_default_without_shape"
    # Inline array data (a shaped variable's `default`, a test's override or
    # initial condition) whose nesting disagrees with the declared shape after
    # metaparameter folding: a wrong extent, a wrong rank or a ragged array
    # (esm-spec §6.3, §6.6.2). validate() reports it when every axis has a
    # load-time extent; the build refuses it otherwise.
    INLINE_ARRAY_SHAPE_MISMATCH = "inline_array_shape_mismatch"
    # esm-spec §6.6.5 convention 1: an assertion's `coords` names a key outside
    # the target's shape, a position that resolves outside 1..size, or leaves an
    # axis of extent > 1 unpinned.
    ASSERTION_COORDS_INVALID = "assertion_coords_invalid"
    # esm-spec §4.7: two expression nodes of one document share an `id`.
    DUPLICATE_NODE_ID = "duplicate_node_id"
    MISSING_REQUIRED_FIELD = "missing_required_field"
    UNIT_MISMATCH = "unit_mismatch"
    # Codes emitted by earthsci_ast.validation (previously ad-hoc string
    # literals at the raise sites; the enum is the single source of truth).
    UNDECLARED_SPECIES = "undeclared_species"
    INVALID_STOICHIOMETRY_TYPE = "invalid_stoichiometry_type"
    INVALID_STOICHIOMETRY = "invalid_stoichiometry"
    NEGATIVE_STOICHIOMETRY = "negative_stoichiometry"
    IC_IN_REACTION_SYSTEM = "ic_in_reaction_system"
    # esm-spec §11.4.2: an `ic` right-hand side reads a state, directly or
    # through observeds; refused at construction, not by `validate`.
    IC_READS_STATE = "ic_reads_state"
    UNDECLARED_PARAMETER = "undeclared_parameter"
    UNDECLARED_RATE_VARIABLE = "undeclared_rate_variable"
    INVALID_RATE_EXPRESSION = "invalid_rate_expression"
    # The two unit findings are DISTINCT (esm-spec §4.8.4): `unit_parse_error` is
    # an unreadable/unreal unit STRING, `unit_inconsistency` is a provable
    # DIMENSIONAL mismatch between strings that both parse. One tells the author
    # to fix a spelling, the other to fix the physics.
    UNIT_PARSE_ERROR = "unit_parse_error"
    UNIT_INCONSISTENCY = "unit_inconsistency"
    # §4.7.6: a variable_map identity coupling between two variables whose
    # declared units are both present and DIFFERENT (statically decidable from a
    # single document; mirrors flatten's DomainUnitMismatchError into validate()).
    DOMAIN_UNIT_MISMATCH = "domain_unit_mismatch"
    # Phase markers used when load()/validate() fails wholesale.
    SCHEMA = "schema"
    PARSE = "parse"
    VALIDATION_ERROR = "validation_error"
    # §9.6.6: an expression ranges over a `kind: "derived"` index set whose
    # producer could not be materialized at build. Refused rather than contracted
    # as an empty range, which would read as a plausible 0.
    DERIVED_INDEX_SET_UNMATERIALIZED = "derived_index_set_unmaterialized"
    # §9.6.6: a `distinct` key or a value-invention `join` column evaluates to
    # NaN (a lib/relational.esm key template's out-of-range component), named.
    VALUE_INVENTION_KEY_OUT_OF_RANGE = "value_invention_key_out_of_range"


# ===========================================================================
# Expression-template codes (esm-spec §9.6 / §9.6.6), raised as
# ``ExpressionTemplateError`` from ``lower_expression_templates.py``.
# ===========================================================================

OPERATOR_INVALID_DEFINITION = "operator_invalid_definition"
OPERATOR_UNKNOWN_DEFINITION = "operator_unknown_definition"
OPERATOR_BINDINGS_MISMATCH = "operator_bindings_mismatch"
OPERATOR_RECURSIVE_BODY = "operator_recursive_body"
OPERATOR_VERSION_TOO_OLD = "operator_version_too_old"
REWRITE_RULE_NONTERMINATING = "rewrite_rule_nonterminating"
# esm 2.4.0 one operator type (esm-spec §9.6.12): a call whose defined operator
# has definitions in scope, none taking its operand count; a definition that
# defines a core operator's name; a definition whose body unit disagrees with
# its unit expression (or the fixed one of `partial` / `integral`); an old field
# spelling read at the wire boundary (a WARNING, like ``deprecated_op``).
OPERATOR_ARITY_MISMATCH = "operator_arity_mismatch"
# A loop around a call binds a declared variable's name that the definition's body
# spells (esm-spec §9.6.3 constraint 5).
OPERATOR_FREE_NAME_CAPTURED = "operator_free_name_captured"
# A call passes a declared variable for a parameter that the definition's body
# reads inside a loop of that name (esm-spec §9.6.3 constraint 5).
OPERATOR_ARGUMENT_CAPTURED = "operator_argument_captured"
# A call or another expression is passed for a parameter that fills a scalar field
# of the definition's body (esm-spec §9.6.3 constraint 5).
OPERATOR_FIELD_BOUND_TO_CALL = "operator_field_bound_to_call"
OPERATOR_DEFINES_CORE_OP = "operator_defines_core_op"
DEFINITION_UNIT_MISMATCH = "definition_unit_mismatch"
DEPRECATED_FIELD = "deprecated_field"
OPERATOR_CONSTRAINT_UNKNOWN_INDEX_SET = "operator_constraint_unknown_index_set"
MAKEARRAY_REGION_INVERTED = "makearray_region_inverted"
MAKEARRAY_REGION_OUT_OF_RANGE = "makearray_region_out_of_range"
# An ``interval`` index set whose size is a negative integer (esm-spec §9.7.6).
INDEX_SET_SIZE_NEGATIVE = "index_set_size_negative"
# Projection-pushdown desugar post-condition (``pushdown_rewrite.py``,
# CONFORMANCE_SPEC §5.5.7): a rect factor the rewrite must re-point onto the
# generated per-support cell gathers is named FREE in a template body instead of
# bound at the call site, so the call-site-only rewrite cannot reach it
# (esm-spec §9.6.4 Option B).
OPERATOR_BODY_REFERENCES_PUSHDOWN_REWRITTEN_VARIABLE = (
    "operator_body_references_pushdown_rewritten_variable"
)

# A SURVIVING registry body that names a variable a COUPLING rule rewrote out of
# the flattened equations -- a `variable_map` substitution target, or a name an
# `operator_compose` renaming match merged away (esm-libraries-spec §4.7.1
# step 4). The body is a shadow copy of authored source that expands at the
# build boundary, so it would expand into a name the flattened system no longer
# declares. Refused rather than rewritten, because rewriting authored source
# would diverge from the expand-at-load image (CONFORMANCE_SPEC §5.35).
OPERATOR_BODY_REFERENCES_COUPLING_REWRITTEN_VARIABLE = (
    "operator_body_references_coupling_rewritten_variable"
)

# ===========================================================================
# Data-source location codes (esm-spec §8.2.1), raised as
# ``ExpressionTemplateError`` from ``_data_source_urls.py`` at load time.
#
# One code covers every way a `source.url_template` (or a `mirrors` entry) can
# fail to resolve: an unexpanded `${VAR}` (§8.2 does not expand environment
# variables at all), and a resolved path carrying a `?` or `#`. The message
# names the offending data source and template -- the failure this replaces
# was an "io error at /${VAR}/x.parquet" that named neither, one step away
# from a source that silently delivered a default.
# ===========================================================================

DATA_SOURCE_URL_UNRESOLVED = "data_source_url_unresolved"

# ===========================================================================
# Solver-hint codes (esm-spec §2.2.5), raised as ``SolverBlockError`` from
# ``solver.py``.
# ===========================================================================

SOLVER_VERSION_TOO_OLD = "solver_version_too_old"
SOLVER_EXTERNAL_VERSION_TOO_OLD = "solver_external_version_too_old"
SOLVER_EXTERNAL_UNRESOLVED = "solver_external_unresolved"
SOLVER_TIME_SPAN_VERSION_TOO_OLD = "solver_time_span_version_too_old"
SOLVER_TIME_SPAN_INVALID = "solver_time_span_invalid"

# The §2.2.7 clock accessors (``time_origin``, ``timestamp_to_seconds``), one
# code per cause, so a caller tells them apart without reading the message.
TIMESTAMP_MALFORMED = "timestamp_malformed"
TIMESTAMP_NO_CALENDAR_DAY = "timestamp_no_calendar_day"
TIME_ORIGIN_INVALID = "time_origin_invalid"

# Declared `units` on an expression node in a document declaring esm < 1.2.0
# (esm-spec §4.8.5), raised as ``ConstUnitsError`` from ``units.py``.
CONST_UNITS_VERSION_TOO_OLD = "const_units_version_too_old"

# `gamma`, `loggamma`, `erf` or `erfc` in a document declaring esm < 2.6.0
# (esm-spec §4.2 "Version gate"), raised at load as a ``ParseError`` carrying
# this ``code`` from ``parse.prepare_document_ops``.
SPECIAL_FUNCTION_VERSION_TOO_OLD = "special_function_version_too_old"

# Variable bounds `lb` / `ub` (esm-spec §6.3.2). The version gate is raised at
# load as ``VariableBoundsError`` from ``variable_bounds.py``; the other three
# are structural findings at the bound's (or, for an inverted pair, the
# variable's) pointer. An unresolved reference is ``undefined_variable``.
VARIABLE_BOUNDS_VERSION_TOO_OLD = "variable_bounds_version_too_old"
VARIABLE_BOUND_SHAPE_MISMATCH = "variable_bound_shape_mismatch"
VARIABLE_BOUND_CIRCULAR = "variable_bound_circular"
VARIABLE_BOUNDS_INVERTED = "variable_bounds_inverted"

# A bare numeric literal read as DIMENSIONLESS (esm-spec §4.8.6) produces a
# dimension or scale mismatch the current neutral-literal rule does not. A
# WARNING at this stage, emitted on ``unit_warnings`` by ``validation.py``.
UNITS_DIMENSIONLESS_LITERAL_MISMATCH = "units_dimensionless_literal_mismatch"

# The deprecated `from.records_per_sample` / `temporal.records_per_sample`
# (esm-spec §8.3, §8.5.1) loaded: a WARNING, issued once per load as an
# ``EsmDeprecationWarning`` by ``parse.py``, naming every site.
DEPRECATED_RECORDS_PER_SAMPLE = "deprecated_records_per_sample"

# A deprecated op spelling (``neg``, ``pow``, or ``neg`` as a ``broadcast``
# ``fn``; esm-spec §4.2 "Deprecated ops") loaded and was rewritten to its
# replacement: a WARNING, issued once per document as an
# ``EsmDeprecationWarning`` by ``parse.prepare_document_ops``, naming every
# rewritten node.
DEPRECATED_OP = "deprecated_op"

# A model declares ``system_kind: "pde"``, a value deprecated at esm 2.4.0 and
# ignored (the model is treated as its derived kind, esm-spec §6.3.1): a
# WARNING, issued once per document as an ``EsmDeprecationWarning`` by
# ``parse.prepare_document_ops``, naming every such model's field by JSON
# pointer. The field is kept as written.
DEPRECATED_SYSTEM_KIND = "deprecated_system_kind"

# ===========================================================================
# Template-library import / metaparameter codes (esm-spec §9.7), raised as
# ``ExpressionTemplateError`` from ``template_imports.py`` (and
# ``subsystem_ref_is_operator_library`` from ``parse.py``).
# ===========================================================================

OPERATOR_IMPORT_VERSION_TOO_OLD = "operator_import_version_too_old"
OPERATOR_IMPORT_UNRESOLVED = "operator_import_unresolved"
OPERATOR_IMPORT_NOT_LIBRARY = "operator_import_not_library"
SUBSYSTEM_REF_IS_OPERATOR_LIBRARY = "subsystem_ref_is_operator_library"
OPERATOR_LIBRARY_ILLEGAL_PAYLOAD = "operator_library_illegal_payload"
OPERATOR_IMPORT_CYCLE = "operator_import_cycle"
OPERATOR_IMPORT_NAME_CONFLICT = "operator_import_name_conflict"
OPERATOR_IMPORT_UNKNOWN_NAME = "operator_import_unknown_name"
OPERATOR_IMPORT_INDEX_SET_CONFLICT = "operator_import_index_set_conflict"
OPERATOR_BODY_EXPANSION_TOO_DEEP = "operator_body_expansion_too_deep"
METAPARAMETER_UNBOUND = "metaparameter_unbound"
METAPARAMETER_TYPE_ERROR = "metaparameter_type_error"
METAPARAMETER_NAME_CONFLICT = "metaparameter_name_conflict"

# Import-renaming codes (esm-spec §9.7.7).
OPERATOR_IMPORT_RENAME_UNKNOWN_NAME = "operator_import_rename_unknown_name"
OPERATOR_IMPORT_REBIND_UNKNOWN_NAME = "operator_import_rebind_unknown_name"
OPERATOR_IMPORT_RENAME_COLLISION = "operator_import_rename_collision"
OPERATOR_IMPORT_RENAME_INVALID = "operator_import_rename_invalid"

# Mount-edge index-set renaming (esm-spec §4.7 "Mount-edge index-set
# renaming"): the mount-edge mirror of `template_import_rename_unknown_name`.
SUBSYSTEM_INDEX_SET_RENAME_UNKNOWN_NAME = "subsystem_index_set_rename_unknown_name"

# Mount-edge data-source location binding (esm-spec §4.7 "Binding a data
# source's location at the mount"): a `url_substitutions` key that names no bare
# `{name}` placeholder of the referenced document's `data_sources`.
URL_SUBSTITUTION_UNKNOWN_NAME = "url_substitution_unknown_name"
# Two mounts contribute one `data_sources` name with entries that differ after
# url_substitutions and §8.2.1 resolution, and the mounting document does not
# declare the name itself (esm-spec §4.7 "A mounted document's data sources").
DATA_SOURCE_MERGE_CONFLICT = "data_source_merge_conflict"

# `index_set_rename` on a mount form that does not implement it (esm-spec §4.7
# "Mount-edge index-set renaming", "Where it applies"). Python honours the field
# at BOTH mount forms -- the top-level `models.<k>` `{ref}` and the
# `subsystems.<k>` edge share `_load_ref_data` -- so this binding never raises
# it; the constant exists because the code table is cross-language uniform.
SUBSYSTEM_INDEX_SET_RENAME_UNSUPPORTED_MOUNT_FORM = (
    "subsystem_index_set_rename_unsupported_mount_form"
)
# A §4.7 mount edge's `lift_over` (issue #865): malformed, or not applicable.
# Only the Rust binding applies the field; the constants exist because the
# code table is cross-language uniform.
LIFT_OVER_INVALID = "lift_over_invalid"
LIFT_OVER_UNSUPPORTED = "lift_over_unsupported"
# A §4.7 `{ref}` mount at a form a binding does not implement. Every binding
# mounts both top-level forms, `models.<k>` and `reaction_systems.<k>`
# (esm-spec §4.7 "Two mount forms, one mechanism"), so this binding never raises
# it; the constant exists because the code table is cross-language uniform.
MOUNT_FORM_UNSUPPORTED = "mount_form_unsupported"
# A declared working precision reaches a construct that cannot carry it
# (esm-spec §4.7 "Working precision crosses a mount", §11.3.1): a mounted leaf's
# `domain.element_type` that must be written onto a reaction system, whose
# species and parameters have no per-variable `element_type`.
ELEMENT_TYPE_UNCARRIED = "element_type_uncarried"
PRECISION_CHOICE_CONFLICT = "precision_choice_conflict"
KEY_PRECISION_UNSPECIFIED = "key_precision_unspecified"
# A binary32 equality or join key whose build-time values binary32 cannot all
# represent (esm-spec §11.3.3 P8). Raised by the `jax` compiler; the others
# refuse binary32 evaluation with `float32_unsupported` first.
KEY_PRECISION_INSUFFICIENT = "key_precision_insufficient"
# A warning: a parameter of a match-less definition that its body never names
# (esm-spec §9.6.1 "A parameter the body never names"), so its binding is dead.
OPERATOR_PARAM_UNREAD = "operator_param_unread"
# A relative tolerance below 2**-22 for a Float32 state (esm-spec §11.3.2), or
# for binary32 state storage chosen by an external consumer (§11.3.3 P7).
# Raised for a Problem of the `jax` compiler; the others refuse Float32 dynamics
# with `float32_unsupported` instead.
TOLERANCE_BELOW_WORKING_PRECISION = "tolerance_below_working_precision"
# A construct the evaluator cannot run at the precision it is declared in
# (CONFORMANCE_SPEC §5.18.2): refused rather than evaluated in binary64.
FLOAT32_UNSUPPORTED = "float32_unsupported"
# An operator or an equation whose operands declare different element types
# (esm-spec §11.3.1). Raised by the `jax` compiler, which evaluates both.
MIXED_ELEMENT_TYPE = "mixed_element_type"

# Scope-injection codes (esm-spec §9.7.10). `operator_inject_target_is_loader`
# is RETIRED in 1.0.0 in this binding: a data source is not a component, so it
# can no longer be an injection target at all and needs no diagnostic of its
# own -- such a key resolves to nothing and is
# `operator_inject_target_not_component`.
OPERATOR_INJECT_TARGET_UNKNOWN = "operator_inject_target_unknown"
OPERATOR_INJECT_TARGET_NOT_COMPONENT = "operator_inject_target_not_component"

# ===========================================================================
# Coupling-library / coupling_import role-binding codes (esm-spec §10.9–§10.11;
# RFC docs/content/rfcs/coupling-libraries-role-binding.md §8). Named for parity
# with the §9.7 template-import codes. Raised as ``ExpressionTemplateError`` from
# ``coupling_imports.py`` (the expansion codes), ``parse.py``
# (``subsystem_ref_is_coupling_library``), and ``template_imports.py``
# (``template_import_is_coupling_library``).
# ===========================================================================

COUPLING_IMPORT_UNRESOLVED = "coupling_import_unresolved"
COUPLING_IMPORT_NOT_LIBRARY = "coupling_import_not_library"
SUBSYSTEM_REF_IS_COUPLING_LIBRARY = "subsystem_ref_is_coupling_library"
OPERATOR_IMPORT_IS_COUPLING_LIBRARY = "operator_import_is_coupling_library"
COUPLING_LIBRARY_ILLEGAL_PAYLOAD = "coupling_library_illegal_payload"
COUPLING_LIBRARY_NESTED_IMPORT = "coupling_library_nested_import"
COUPLING_EDGE_UNKNOWN_ROLE = "coupling_edge_unknown_role"
COUPLING_ROLE_UNUSED = "coupling_role_unused"
COUPLING_IMPORT_UNKNOWN_ROLE = "coupling_import_unknown_role"
COUPLING_IMPORT_ROLE_UNBOUND = "coupling_import_role_unbound"
COUPLING_IMPORT_BIND_NOT_A_COMPONENT = "coupling_import_bind_not_a_component"

# ===========================================================================
# Enum codes (esm-spec §9.3), raised as ``EnumLoweringError`` from ``enums.py``.
# ===========================================================================

UNKNOWN_ENUM = "unknown_enum"
UNKNOWN_ENUM_SYMBOL = "unknown_enum_symbol"
#: Two symbols of one enum map to the same integer (esm-spec §9.3). A defect of
#: the `enums` block itself, reported before any `enum` op resolves.
ENUM_DUPLICATE_VALUE = "enum_duplicate_value"


# ===========================================================================
# Removed constructs (esm-spec §4.2), raised as ``ParseError`` at the wire
# boundary (``parse.prepare_document_ops``), before schema validation.
# ===========================================================================

#: A document spells an op or a field the format has removed: ``arrayop``
#: (0.8.0), or at 2.0.0 the ``aggregate`` alias of ``faq``, the ops ``fn``,
#: ``table_lookup``, ``skolem``, ``rank``,
#: ``intersect_polygon``, ``polygon_intersection_area``, ``argmin``,
#: ``argmax`` and the ``function_tables`` block. Rejected by name, so the open
#: rewrite-target tier never admits one as ``unlowered_operator``.
REMOVED_OP = "removed_op"

#: A Markdown or Typst document source the reader refuses for any reason other
#: than a removed operator (CONFORMANCE_SPEC §5.58): an unknown word, an
#: ambiguous juxtaposition, an unbalanced delimiter, an unclosed display or
#: container, and the like. Raised as ``ParseError`` by
#: :func:`earthsci_ast.parse_markdown` / :func:`earthsci_ast.parse_typst`.
PARSE_ERROR = "parse_error"


# ===========================================================================
# Causal self-reference (recurrence) codes (esm-spec §4.3.1.1;
# CONFORMANCE_SPEC.md §5.19.5), raised as
# ``earthsci_ast.recurrence.RecurrenceError`` and reported by the structural
# validator at the containing equation's ``rhs`` pointer.
#
# Rejection parity is a duty of EVERY binding, executing or not: the pre-1.0
# behaviour for each of these shapes was a document that validated and then
# produced a plausible wrong number.
# ===========================================================================

#: A causal self-read that is not strictly earlier along exactly one axis: a
#: read provably at the same cell or later, an index argument not affine in its
#: frame symbol with coefficient 1, an offset on more than one axis, self-reads
#: disagreeing on the axis, a bare read of the variable in its own RHS, a
#: recurrence axis that is ragged / derived / strided or does not start at 1, or an
#: output index with no declared range.
RECURRENCE_NOT_WELLFOUNDED = "recurrence_not_wellfounded"
#: A causal self-read the runtime cannot restrict to one cell -- reached only
#: through a `makearray` region value or a whole-operand op -- or an RHS that is
#: not a `faq` over the variable's frame.
RECURRENCE_UNSUPPORTED_FORM = "recurrence_unsupported_form"
#: The members of a recurrence group (esm-spec §4.3.1.2) do not share one cell
#: frame — the same ``output_idx`` and ranges — and one recurrence axis.
RECURRENCE_GROUP_AXIS_MISMATCH = "recurrence_group_axis_mismatch"


# ===========================================================================
# Ragged range without a member gather (esm-spec §4.3.1 "Ragged ranges";
# CONFORMANCE_SPEC.md §5.6.4), reported by the structural validator at the
# containing expression field.
# ===========================================================================

#: A ``faq`` that is not a value-invention node ranges over a ``kind: "ragged"``
#: index set, but its body never reads that set's ``values`` array. The range
#: symbol binds the POSITION k in 1..offsets[parent], not a member, so without an
#: ``index(values, parent, k)`` gather the body reads positions -- a plausible
#: wrong number rather than a failure.
RAGGED_VALUES_NOT_GATHERED = "ragged_values_not_gathered"

#: A ``faq``'s ``expr`` or ``filter`` reads a variable declared with a non-empty
#: ``shape`` by BARE name in an elementwise position (esm-spec §4.3.1, issue
#: #441). The node names its axes by its range symbols, so the read must say
#: which ones: ``index(v, i, …)``.
FAQ_BARE_ARRAY_OPERAND = "faq_bare_array_operand"

#: A ``faq`` with no output index has an array in its ``expr`` or ``filter`` (esm-spec
#: §4.3.1), and no output index says which element of it a tuple reads. Reported by a
#: build, which knows what is an array; a shaped variable read by bare name is
#: :data:`FAQ_BARE_ARRAY_OPERAND`.
FAQ_ARRAY_BODY = "faq_array_body"

#: A ``faq``'s ``output_idx`` names one symbol more than once (esm-spec §4.3.1): a
#: symbol names one loop, so two axes would share one index.
REPEATED_OUTPUT_INDEX = "repeated_output_index"

#: A ``faq``'s ``output_idx`` names a symbol with no ``ranges`` entry (esm-spec §4.3.1),
#: in a node that is no value invention, whose ``key`` or ``distinct`` makes the axis.
OUTPUT_INDEX_WITHOUT_RANGE = "output_index_without_range"


# ===========================================================================
# Evaluator refusal (esm-spec §9.6.6), raised as
# ``earthsci_ast.expression.UnsupportedConstructError`` by ``esm_problem`` for
# every pathway, before anything is built.
# ===========================================================================

#: A continuous event, a discrete event or an implicit equation (an equation
#: whose LHS is an expression rather than an unknown, ``D(unknown)`` or
#: ``ic(unknown)``) reached an evaluator that cannot run it. Refused rather than
#: skipped: a run without the construct reports a wrong answer.
UNSUPPORTED_CONSTRUCT = "unsupported_construct"

#: An equation reads a ``callback`` coupling variable, and no callback is
#: registered to supply it at construction (esm-spec §9.6.6).
CALLBACK_UNREGISTERED = "callback_unregistered"


# ===========================================================================
# A data-fed parameter with nothing bound to it (esm-spec §5.4/§8.5/§9.6.6,
# CONFORMANCE_SPEC §5.46), raised as
# ``earthsci_ast.errors.DataSourceUnboundError`` by ``esm_problem`` at
# construction, before any right-hand side is built.
# ===========================================================================

#: A parameter whose ``update`` is ``kind: "data"`` reached a build with NOTHING
#: bound to it -- no provider object for it, no array loaded for it, no
#: caller-supplied ``p`` value for it. The complement of
#: :data:`ErrorCode.DATA_SOURCE_UNDEFINED`, which is the VALIDATOR's finding
#: about an ``update.source`` naming no declared entry; this is the BUILD's
#: finding about a source that resolves and that nothing supplied data for.
#: Refused rather than evaluated at the parameter's ``default``: a forcing at
#: its default produces a whole trajectory that looks like an answer.
DATA_SOURCE_UNBOUND = "data_source_unbound"

#: ``providers_from_document`` was to build a data source -- one the caller
#: named in ``loaders`` or, when it named none, one a parameter reads -- that
#: declares no ``metadata.esio_format`` (esm-spec §8.1.1, §9.6.6). Raised as
#: ``earthsci_ast.errors.DataSourceReaderUnresolvedError``; never answered by
#: skipping the source, which would leave its consumers on their ``default``.
DATA_SOURCE_READER_UNRESOLVED = "data_source_reader_unresolved"


# ===========================================================================
# Compiler selection (API_SPEC.md §5.8, esm-libraries-spec.md §2.5.10,
# esm-spec §9.6.6). ``esm_problem(..., compiler=...)`` names one member of a
# closed vocabulary; these are the three ways naming one can fail. A binding
# answers all three by refusing, never by running a different compiler than the
# one the caller asked for.
# ===========================================================================

#: The ``compiler`` value is outside the closed vocabulary (``interpreter``,
#: ``native``, ``xla``, ``mtk``, ``sympy``). Raised at construction, naming the
#: value and the vocabulary.
COMPILER_UNKNOWN = "compiler_unknown"

#: The ``compiler`` value is in the vocabulary, but this binding, build or
#: process cannot provide it -- a compiler the binding does not implement, a
#: feature not compiled in, an optional package not installed. The message names
#: what would have to be loaded or built.
COMPILER_UNAVAILABLE = "compiler_unavailable"

#: The chosen compiler cannot run this document. Raised at BUILD, naming the
#: compiler, the rule (an equation or an observed, component-qualified) and the
#: reason. A refusal, never a fallback.
COMPILER_REFUSED_RULE = "compiler_refused_rule"


# ===========================================================================
# Range-restricted right-hand sides (API_SPEC §5.8, "Range-restricted right-hand
# sides"). Raised in Python by the ``jax`` compiler, as the ``code`` of a
# ``RangeRestrictionError``; under any other the entry points raise
# ``compiler_unavailable``.
# ===========================================================================

#: A tile reads an in-domain cell outside its storage box with no periodic
#: image in it. Names the rule, the variable, the axis and the missing cells.
RANGE_HALO_INSUFFICIENT = "range_halo_insufficient"

#: A tile restriction or halo report meets a 0-d state write, or a contraction,
#: scan or data-dependent gather along a decomposed axis. Names the rule and the
#: axis.
RANGE_GLOBAL_LOCALITY = "range_global_locality"

#: An operator selection's ``writes`` omits a variable one of its selected
#: contributions writes. Names the variable and the origins.
RANGE_SELECTION_WRITES_INCOMPLETE = "range_selection_writes_incomplete"

#: A malformed decomposition, tile box or lane-set list. Names the index set.
RANGE_BOX_INVALID = "range_box_invalid"

#: ``solve`` or ``init`` on a Problem ``strip`` removed constructs from
#: (API_SPEC §5.8, "Strip and expose"). Names the removed classes.
STRIPPED_PROBLEM_NOT_SOLVABLE = "stripped_problem_not_solvable"

#: The initialization system (esm-spec §11.4.3, esm 2.5.0) has more scalar
#: equations than unknowns, or fewer, or no assignment of one equation to each
#: unknown. Names the direction, the unknowns and equations left over, and a
#: supplied value that made an unknown a known.
IC_SYSTEM_UNBALANCED = "ic_system_unbalanced"

#: Two systems define non-additive equations for one dependent variable, or
#: two explicit initial conditions set the same cell of one unknown (esm-spec
#: §11.4.3; ``ConflictingDerivativeError``, esm-libraries-spec §4.7.5).
CONFLICTING_DERIVATIVE = "conflicting_derivative"

#: An ``ic`` whose argument is neither a variable reference (bare or scoped)
#: nor ``D`` of one — ``ic(index(u, i))``, ``ic(a + b)`` — refused at load
#: (esm-spec §4.2 ``ic``). An element's starting value is ``index(ic(u), i)``.
IC_INVALID_ARGUMENT = "ic_invalid_argument"

#: The solve of the initialization system did not converge (esm-spec §11.4.3).
#: This binding has no nonlinear initialization solve (it refuses a truly
#: implicit system with ``unsupported_construct``); registered for the uniform
#: vocabulary.
IC_SYSTEM_UNSOLVED = "ic_system_unsolved"

#: A kernel spec's output, ``dt_params`` entry or map target does not resolve.
KERNEL_OUTPUT_UNRESOLVED = "kernel_output_unresolved"

#: An event affect compiled as a kernel reads, bare, a variable its event also
#: assigns.
AFFECT_READS_POST_VALUE = "affect_reads_post_value"


# ===========================================================================
# Running an arrayed definition written with a bare-index LHS (esm-spec §6.3.1,
# CONFORMANCE_SPEC §5.36.2), reported when a model is built for simulation.
# ===========================================================================

#: A bare-index LHS ``index(V, k…) ~ rhs`` defining an observed that is not the
#: runnable form: the subscripts are not plain symbols, or the RHS is not a
#: ``faq`` whose ``output_idx`` names exactly those symbols in order (a scalar
#: RHS, an offset such as ``V[k+1]``, a permutation), or their count disagrees
#: with ``V``'s declared rank. Refused rather than run, because no range binds
#: the subscripts and filling the array from anything else would be a guess.
INDEXED_DEFINITION_UNSUPPORTED_FORM = "indexed_definition_unsupported_form"


# ===========================================================================
# Observed dependency cycle (esm-spec §4.9.6), reported by the structural
# validator at `/models/<M>`.
#
# A cycle belongs to no single equation -- it is a property of the model's
# observed-definition graph -- so it pins at the MODEL, exactly as
# `equation_count_mismatch` does. It is distinct from `circular_dependency`,
# which is a cycle among MODELS reached through scoped references.
# ===========================================================================

#: A cycle among one model's OBSERVED definitions: `V -> W` whenever `W` occurs
#: free in `V`'s defining RHS and `W` is itself an observed of the same model.
#: No evaluation order satisfies every definition, so the document is rejected
#: in `validate` with the names on the cycle. The §4.3.1.1 recurrence SELF-EDGE
#: is not one of these edges (see `RECURRENCE_NOT_WELLFOUNDED` above).
OBSERVED_CYCLE = "observed_cycle"


# ===========================================================================
# Output names (CONFORMANCE_SPEC §5.17.4).
# ===========================================================================

#: A name read from a result that matches no variable exactly and whose last
#: dotted segment is shared by more than one variable. A last-segment match is
#: accepted only when it designates exactly one variable, so a read cannot
#: silently return a variable it did not name. Raised by
#: :class:`~earthsci_ast.simulation_common.AmbiguousOutputNameError`.
AMBIGUOUS_OUTPUT_NAME = "ambiguous_output_name"


# ===========================================================================
# Codes raised outside the families above, collected here so `ERROR_CODES`
# (which is built from this module's globals) carries every code the package
# raises. Each value is the string its raise site already emitted.
# ===========================================================================

#: A subsystem `ref` that does not resolve to a file (esm-spec §4.7).
UNRESOLVED_SUBSYSTEM_REF = "unresolved_subsystem_ref"
#: A subsystem `ref` whose file carries MORE THAN ONE top-level system. The mount
#: names exactly one component, so there is no rule for choosing among them.
AMBIGUOUS_SUBSYSTEM_REF = "ambiguous_subsystem_ref"
#: A §4.7 ref mount's merged `index_sets` name collides with a non-deep-equal
#: definition in the importing document's registry (esm-spec §9.6.6).
SUBSYSTEM_INDEX_SET_CONFLICT = "subsystem_index_set_conflict"

#: A rewrite-target op reached evaluation without being lowered (esm-spec
#: §9.6.6).
UNLOWERED_OPERATOR = "unlowered_operator"

#: `couple` / `operator_compose` flatten-time refusals (esm-spec §10.3,
#: esm-libraries-spec §4.7.1-§4.7.2), raised from :mod:`earthsci_ast.flatten`.
COUPLE_MULTIPLICATIVE_NO_TENDENCY = "couple_multiplicative_no_tendency"
COUPLE_ADDITIVE_NO_TENDENCY = "couple_additive_no_tendency"
COUPLE_REPLACEMENT_NOT_ALGEBRAIC = "couple_replacement_not_algebraic"
OPERATOR_COMPOSE_NO_MERGE = "operator_compose_no_merge"
OPERATOR_COMPOSE_REQUIRE_MATCH_UNMATCHED = "operator_compose_require_match_unmatched"
OPERATOR_COMPOSE_AMBIGUOUS_BARE_NAME = "operator_compose_ambiguous_bare_name"
#: An operator model's intermediates that depend on ``_var``, one instance per
#: matched state (esm-spec §6.4, "Intermediate equations"), refused at flatten.
PLACEHOLDER_SCOPE_NAME_TAKEN = "placeholder_scope_name_taken"
PLACEHOLDER_INSTANCE_AMBIGUOUS = "placeholder_instance_ambiguous"
PLACEHOLDER_UNKNOWN_NOT_REPEATED = "placeholder_unknown_not_repeated"
#: The axes of ``_var`` (esm-spec §6.4): a matched state that lacks a declared
#: one, refused at flatten, and a ``placeholder`` in a document declaring esm
#: < 2.8.0, refused at load.
PLACEHOLDER_AXIS_MISSING = "placeholder_axis_missing"
PLACEHOLDER_VERSION_TOO_OLD = "placeholder_version_too_old"
#: A ``variable_map`` expression transform that does not reference the entry's
#: ``from`` variable (esm-spec §10.4), refused at flatten.
VARIABLE_MAP_TRANSFORM_MISSING_FROM = "variable_map_transform_missing_from"

#: The projection-pushdown rewrite met a join it does not recognise
#: (:mod:`earthsci_ast.pushdown_rewrite`).
PUSHDOWN_JOIN_UNRECOGNISED = "pushdown_join_unrecognised"

#: Structural-validation finding codes (:mod:`earthsci_ast.structural_checks`,
#: :mod:`earthsci_ast.validation`).
OPERATOR_ARITY = "operator_arity"
#: A `broadcast` node's `fn` is absent, not a scalar operator, or applied at an
#: arity that operator does not admit (esm-spec §4.3.4 / §9.6.6).
INVALID_BROADCAST_FN = "invalid_broadcast_fn"
ARRAY_SHAPE_MISMATCH = "array_shape_mismatch"
AGGREGATE_SEMANTICS = "aggregate_semantics"
#: The collect-level label of the inline-test pass (esm-spec §6.6.2-§6.6.5). Each
#: finding normally carries its own code (`undefined_variable`,
#: `unknown_override_key`, `assertion_rank_mismatch`); this is the fallback.
INLINE_TEST_SEMANTICS = "inline_test_semantics"
CIRCULAR_DEPENDENCY = "circular_dependency"
INVALID_METADATA_FORMAT = "invalid_metadata_format"
INVALID_TEMPORAL_RESOLUTION = "invalid_temporal_resolution"
UNCOVERED_STATE_VARIABLE = "uncovered_state_variable"
REACTION_CONSISTENCY = "reaction_consistency"
MISSING_REGISTERED_FUNCTION = "missing_registered_function"
RELATIONAL_NODE_IN_CONTINUOUS = "relational_node_in_continuous"
UNDEFINED_INDEX_SET = "undefined_index_set"
JOIN_KEY_INVALID_TYPE = "join_key_invalid_type"
# A `join.on` key naming a ragged or derived range directly: its loop symbol or
# the index set (CONFORMANCE_SPEC §5.5.8).
JOIN_KEY_KIND = "join_key_kind"
JOIN_SYMS_UNKNOWN_SYMBOL = "join_syms_unknown_symbol"
JOIN_SIDE_AMBIGUOUS = "join_side_ambiguous"
# A declared data column used as a `join.on` key holds a non-integral or
# non-finite value (CONFORMANCE_SPEC §5.5.8), refused at build.
FLOAT_JOIN_KEY = "float_join_key"
# The projection-pushdown desugar met a cell-axis array read at a computed cell
# position, which the compact derived axis cannot re-point (CONFORMANCE_SPEC
# §5.5.7).
PUSHDOWN_COMPUTED_CELL_POSITION = "pushdown_computed_cell_position"
#: A unit-analysis finding that is neither a dimensional mismatch nor an
#: unparseable unit.
ANALYSIS = "analysis"


# ===========================================================================
# Evaluable-core op with no evaluation rule (esm-spec §9.6.6), raised as
# ``earthsci_ast.numpy_interpreter.UnevaluableOperatorError``.
# ===========================================================================

#: An op that IS in the §4.2 evaluable core reached an evaluator with no rule for
#: it (a value-invention or load-time-lowered op an earlier stage should have
#: eliminated). The complement of ``unlowered_operator``; refused before
#: evaluation, naming the op.
UNEVALUABLE_OPERATOR = "unevaluable_operator"


# ===========================================================================
# The registry itself (API_SPEC.md §6, `error_codes`).
#
# It is BUILT FROM the definitions above rather than restating them, so it can
# never drift: a code added to `ErrorCode` or as a module-level constant appears
# here automatically, and there is no second list to keep in step.
# ===========================================================================


class _ErrorCodeRegistry:
    """Immutable SCREAMING_SNAKE name -> diagnostic code string registry.

    Supports attribute access (``ERROR_CODES.UNDEFINED_VARIABLE``), the mapping
    protocol (``ERROR_CODES["undefined_variable" ...]``, ``len``, ``in``,
    iteration over names, ``.keys()`` / ``.values()`` / ``.items()``), and
    nothing that would let a caller mutate it. An unknown name raises
    ``AttributeError`` at the access, which is the point of having a registry:
    a typo fails loudly instead of becoming a silently wrong code string.
    """

    __slots__ = ("_codes",)

    def __init__(self, codes: dict[str, str]) -> None:
        object.__setattr__(self, "_codes", MappingProxyType(dict(codes)))

    def __getattr__(self, name: str) -> str:
        try:
            return self._codes[name]
        except KeyError:
            raise AttributeError(
                f"no diagnostic code named {name!r}; this binding knows {len(self._codes)} codes"
            ) from None

    def __setattr__(self, name: str, value: object) -> None:
        raise AttributeError("ERROR_CODES is immutable")

    def __delattr__(self, name: str) -> None:
        raise AttributeError("ERROR_CODES is immutable")

    def __getitem__(self, name: str) -> str:
        return self._codes[name]

    def __contains__(self, name: object) -> bool:
        return name in self._codes

    def __iter__(self):
        return iter(self._codes)

    def __len__(self) -> int:
        return len(self._codes)

    def keys(self):
        return self._codes.keys()

    def values(self):
        return self._codes.values()

    def items(self):
        return self._codes.items()

    def __dir__(self):
        return sorted(self._codes)

    def __repr__(self) -> str:
        return f"<ERROR_CODES: {len(self._codes)} diagnostic codes>"


def _build_error_codes() -> _ErrorCodeRegistry:
    """Collect both representations into one name -> value mapping.

    A name defined in both representations with DIFFERENT values would mean the
    module contradicts itself, so that is an error at import rather than a
    silent winner.
    """
    collected: dict[str, str] = {}

    def put(name: str, value: str) -> None:
        previous = collected.get(name)
        if previous is not None and previous != value:
            raise RuntimeError(
                f"diagnostic code {name!r} is defined twice with different "
                f"values: {previous!r} and {value!r}"
            )
        collected[name] = value

    for member in ErrorCode:
        put(member.name, member.value)
    for name, value in list(globals().items()):
        if name.isupper() and not name.startswith("_") and isinstance(value, str):
            put(name, value)
    return _ErrorCodeRegistry(collected)


#: The codes esm 2.4.0 renamed (esm-spec §9.6.6, "Renamed codes"): old
#: spelling -> new. This binding reports only the new code; a harness or tool
#: that matches an old spelling treats it as the new one
#: (:func:`canonical_error_code`).
ERROR_CODE_ALIASES: Mapping[str, str] = MappingProxyType(
    {
        "apply_expression_template_unknown_template": "operator_unknown_definition",
        "apply_expression_template_bindings_mismatch": "operator_bindings_mismatch",
        "apply_expression_template_recursive_body": "operator_recursive_body",
        "apply_expression_template_invalid_declaration": "operator_invalid_definition",
        "apply_expression_template_version_too_old": "operator_version_too_old",
        "template_constraint_unknown_index_set": "operator_constraint_unknown_index_set",
        "template_body_expansion_too_deep": "operator_body_expansion_too_deep",
        "template_library_illegal_payload": "operator_library_illegal_payload",
        "subsystem_ref_is_template_library": "subsystem_ref_is_operator_library",
        "template_inject_target_unknown": "operator_inject_target_unknown",
        "template_inject_target_not_component": "operator_inject_target_not_component",
        "template_inject_target_is_loader": "operator_inject_target_is_loader",
        "template_body_references_coupling_rewritten_variable": (
            "operator_body_references_coupling_rewritten_variable"
        ),
        "template_body_references_pushdown_rewritten_variable": (
            "operator_body_references_pushdown_rewritten_variable"
        ),
        "template_import_unknown_name": "operator_import_unknown_name",
        "template_import_not_library": "operator_import_not_library",
        "template_import_index_set_conflict": "operator_import_index_set_conflict",
        "template_import_unresolved": "operator_import_unresolved",
        "template_import_rename_unknown_name": "operator_import_rename_unknown_name",
        "template_import_rename_invalid": "operator_import_rename_invalid",
        "template_import_rename_collision": "operator_import_rename_collision",
        "template_import_name_conflict": "operator_import_name_conflict",
        "template_import_version_too_old": "operator_import_version_too_old",
        "template_import_rebind_unknown_name": "operator_import_rebind_unknown_name",
        "template_import_cycle": "operator_import_cycle",
        "template_import_is_coupling_library": "operator_import_is_coupling_library",
    }
)


def canonical_error_code(code: str) -> str:
    """The current spelling of a diagnostic code: ``code`` itself, or the new
    code an old esm-2.3 spelling is an alias of (esm-spec §9.6.6)."""
    return ERROR_CODE_ALIASES.get(code, code)


#: Every diagnostic code this binding can emit, keyed by its SCREAMING_SNAKE
#: name: ``ERROR_CODES.UNDEFINED_VARIABLE == "undefined_variable"``. The same
#: names and values are exported as ``ERROR_CODES`` by the Julia, TypeScript
#: and Rust bindings (API_SPEC.md §6), and the code strings are a
#: cross-binding contract that never changes. Read-only: attribute access and
#: the mapping protocol (``[]``, ``in``, ``len``, iteration, ``keys`` /
#: ``values`` / ``items``) work; an unknown name raises ``AttributeError`` and
#: any assignment raises.
ERROR_CODES = _build_error_codes()


#: The refusal for a §6.6.5 analytic ``reference`` that mentions ``t``.
#:
#: esm-spec §6.6.5 says what a reference may read: the asserted field's
#: DIMENSION NAMES, free, plus the model's PARAMETERS. The independent variable
#: is neither. It is not rejected by the evaluator either, because a reference
#: is evaluated by the BUILD-TIME cellwise evaluator, whose time slot is
#: ``0.0`` — so a reference of ``t`` used to answer with the expression at the
#: start of the span and report a plausible wrong number, in all three
#: executing bindings at once. Refusing names the mistake instead.
#:
#: The text is BYTE-IDENTICAL in Rust (``REFERENCE_MENTIONS_TIME``) and Julia
#: (``_REFERENCE_MENTIONS_TIME``); the three bindings must reject the same
#: document with the same sentence.
REFERENCE_MENTIONS_TIME_MESSAGE = (
    "inline `reference` mentions `t`, which esm-spec §6.6.5 does not admit: a "
    "reference's free variables are the field's dimension names, and its other "
    "names are the model's parameters. A reference is evaluated at build time, "
    "where the independent variable has no value, so `t` would silently read 0 "
    "rather than the asserted time."
)
