"""
Layer 2 of 2: dataclass-level semantic validation.

This module provides a standardized validation interface for cross-language
conformance testing, returning structured validation results.

Layer boundary (what lives where):

* THIS module runs on a PARSED :class:`~earthsci_ast.esm_types.EsmFile`
  (dataclasses), AFTER ``load()`` has already succeeded. It is invoked
  explicitly through :func:`validate` (``load()`` does NOT call it), and it
  COLLECTS problems as structured records rather than raising: semantic errors
  become :class:`~earthsci_ast.error_handling.ErrorCode`-coded
  ``ValidationError`` entries, all returned in a :class:`ValidationResult`.
  It owns the *semantic* rules: equation-unknown balance
  (:func:`_validate_equation_balance_enhanced`), reaction consistency
  (:func:`_validate_reaction_consistency`), reaction-system ``ic`` rejection,
  event consistency, and units. New semantic rules belong HERE, in the coded
  channel.

* Units are checked here and nowhere else (:func:`_validate_units`). One
  checker, :class:`earthsci_ast.units.UnitValidator`, types every equation,
  observed definition, declared unit string and reaction rate. Each finding
  is a ``UnitWarning``; the ones that state a defect in the file (a unit
  string that denotes no unit, a provable dimensional mismatch) are also hard
  ``unit_parse_error`` / ``unit_inconsistency`` structural errors, so
  ``is_valid`` is false. ``load()`` does not check units, so a document whose
  only defect is a unit one loads, and ``validate()`` reports it.

* :mod:`earthsci_ast.structural_checks` is Layer 1: raw-``dict`` structural
  validation that ``load()`` runs BEFORE parsing to dataclasses. It is a
  load-time gate that RAISES
  :class:`~earthsci_ast.structural_checks.StructuralValidationError` (a
  ``SchemaValidationError`` subclass) collapsing its findings into a prose
  blob (also exposed structurally on ``.findings``). Rules that need only the
  raw document shape belong there. See that module's docstring for the
  reciprocal note.
"""

from __future__ import annotations

import math
import traceback
from collections.abc import Callable
from dataclasses import dataclass
from functools import partial
from typing import Any

from jsonschema import ValidationError as JsonSchemaValidationError

from .classification import (
    _equations,
    explicit_initial_condition,
    faq_output_box,
    ic_target,
    index_set_extent,
    is_initial_condition,
    lhs_targets,
    reading_unchanged_models,
    walk,
)
from .error_handling import (
    CONFLICTING_DERIVATIVE,
    DEFINITION_UNIT_MISMATCH,
    IC_SYSTEM_UNBALANCED,
    KEY_PRECISION_UNSPECIFIED,
    OPERATOR_PARAM_UNREAD,
    ErrorCode,
)
from .esm_types import EsmFile, Model, ReactionSystem
from .json_walk import pointer_token
from .parse import SchemaValidationError, SubsystemRefError, load_path, load_string
from .precision import unspecified_keys
from .units import (
    UNIT_FINDING_ANALYSIS,
    UNIT_FINDING_DEFINITION_UNIT_MISMATCH,
    UNIT_FINDING_DIMENSIONAL_MISMATCH,
    UNIT_FINDING_UNPARSEABLE,
)


@dataclass
class ValidationError:
    """Represents a single validation error."""

    path: str
    message: str
    code: str = ""
    details: dict[str, Any] = None

    def __post_init__(self):
        if self.details is None:
            self.details = {}


@dataclass
class UnitWarning:
    """A single dimensional-analysis finding.

    Field names and their JSON spellings are a CROSS-BINDING CONTRACT, matching
    Go's ``UnitWarning`` (``pkg/earthsci-ast-go/pkg/esm/validate.go``), Julia's,
    Rust's and TypeScript's, and the shape pinned by CONFORMANCE_SPEC.md §3.1:

    * ``path`` — RFC-6901 JSON Pointer to the offending equation / expression,
      the document root being ``""`` (the same addressing as
      :class:`ValidationError`). ``""`` when the raise site has no pointer.
    * ``code`` — the finding kind, decided AT THE POINT the finding was raised
      and never recovered from the prose, so rewording a message can never
      silently reclassify it. One of
      :data:`~earthsci_ast.units.UNIT_FINDING_DIMENSIONAL_MISMATCH`,
      :data:`~earthsci_ast.units.UNIT_FINDING_UNPARSEABLE`,
      :data:`~earthsci_ast.units.UNIT_FINDING_ANALYSIS`, or the warning
      :data:`~earthsci_ast.units.UNIT_FINDING_DIMENSIONLESS_LITERAL`
      (esm-spec §4.8.6). This is the SECOND,
      smaller unit vocabulary — NOT the ``unit_inconsistency`` /
      ``unit_parse_error`` pair, which names the STRUCTURAL error a finding is
      promoted to.
    * ``message`` — human-readable description (binding-local prose).
    * ``lhs_units`` / ``rhs_units`` — the inferred units of each side, ``""``
      when the raise site does not know them (the norm for an ``analysis``
      finding — not determining a dimension is what makes it one).

    ``details`` is a Python-only extra carrying local diagnostic context; it is
    not part of the cross-binding contract and no other binding has it.

    Despite the name — kept for wire compatibility, it is the ``unit_warnings``
    field of the spec's :class:`ValidationResult` — a ``UnitWarning`` is not
    necessarily advisory: the codes that state a defect in the FILE are what the
    structural checks report as hard ``unit_inconsistency`` /
    ``unit_parse_error`` errors, and those are what invalidate the document.
    """

    path: str
    message: str
    code: str = UNIT_FINDING_ANALYSIS
    lhs_units: str = ""
    rhs_units: str = ""
    details: dict[str, Any] = None

    def __post_init__(self):
        if self.details is None:
            self.details = {}


@dataclass
class ValidationWarning:
    """An advisory validation finding that is not about units: a stable
    diagnostic ``code``, the JSON ``path`` it concerns and a ``message``.
    It never changes ``is_valid``."""

    code: str
    path: str
    message: str


@dataclass
class ValidationResult:
    """Represents the result of validation."""

    is_valid: bool
    schema_errors: list[ValidationError]
    structural_errors: list[ValidationError]
    unit_warnings: list[UnitWarning] = None
    # Non-unit diagnostics that do not invalidate the document.
    warnings: list[ValidationWarning] = None

    def __post_init__(self):
        if self.unit_warnings is None:
            self.unit_warnings = []
        if self.warnings is None:
            self.warnings = []


def _json_pointer(parts) -> str:
    """Build an RFC-6901 JSON Pointer from a sequence of object keys / array
    indices. The document root is the empty string ``""`` (NOT ``$``), and each
    reference token escapes ``~`` -> ``~0`` and ``/`` -> ``~1`` per the RFC. This
    is the cross-language wire form the conformance comparator matches on
    (CONFORMANCE_SPEC §7.1.2)."""
    tokens = [pointer_token(p) for p in parts]
    return "/" + "/".join(tokens) if tokens else ""


def _body_strings(x: Any, acc: set[str]) -> None:
    """Every string value anywhere in the JSON ``x`` (object keys excluded)."""
    if isinstance(x, str):
        acc.add(x)
    elif isinstance(x, list):
        for y in x:
            _body_strings(y, acc)
    elif isinstance(x, dict):
        for y in x.values():
            _body_strings(y, acc)


def unread_operator_params(esm_file: EsmFile) -> list[tuple[str, str]]:
    """``(path, message)`` for each parameter of a definition without ``match``
    and not ``reference_only`` whose name is no string anywhere in its ``body``
    and no key of its ``where`` (esm-spec §9.6.1, ``operator_param_unread``).
    Judged on the top-level ``operators`` block and on each component's block
    as loaded (``EsmFile.component_templates``)."""
    blocks: list[tuple[list[str], Any]] = [
        (["operators"], getattr(esm_file, "expression_templates", None) or {})
    ]
    for key, block in (getattr(esm_file, "component_templates", None) or {}).items():
        section, _, cname = key.partition(".")
        blocks.append(([section, cname, "operators"], block))
    out: list[tuple[str, str]] = []
    for prefix, block in blocks:
        if not isinstance(block, dict):
            continue
        for name, entry in block.items():
            if not isinstance(entry, dict) or "match" in entry or entry.get("reference_only"):
                continue
            named: set[str] = set()
            _body_strings(entry.get("body"), named)
            where = entry.get("where")
            if isinstance(where, dict):
                named.update(where)
            for i, p in enumerate(entry.get("params") or []):
                if isinstance(p, str) and p not in named:
                    out.append(
                        (
                            _json_pointer([*prefix, name, "params", i]),
                            f"operator definition '{name}' never reads its parameter "
                            f"'{p}': every binding of it is dead; drop the parameter "
                            "(esm-spec §9.6.1)",
                        )
                    )
    return out


def _flatten_schema_errors(errors):
    """Yield every violation in an ``iter_errors`` tree, descending into the
    ``.context`` of combinator errors (``oneOf`` / ``anyOf`` / ``not``).

    A schema that discriminates a node's shape with ``oneOf``/``anyOf`` reports,
    at the top level, only the combinator failure at the PARENT node — the leaf
    keyword that actually failed (``required``/``type``/``enum``/``minItems`` at
    its own deep JSON Pointer) is stashed in ``.context``. AJV — the
    cross-language reference — surfaces those leaves directly, so we descend and
    emit them too. jsonschema gives each context sub-error a fully-qualified
    ``absolute_path``, so no path stitching is needed. Both the combinator node
    and its descendants are yielded; the required-subset contract permits the
    extra records (CONFORMANCE_SPEC §7.1.2)."""
    for err in errors:
        yield err
        if err.context:
            yield from _flatten_schema_errors(err.context)


def _convert_jsonschema_error(error: JsonSchemaValidationError) -> ValidationError:
    """Convert a jsonschema ValidationError to our ValidationError format.

    ``path`` is an RFC-6901 JSON Pointer to the offending node with the document
    root spelled as ``""`` (see :func:`_json_pointer`). ``code`` carries the
    failing JSON-Schema keyword (``error.validator`` — ``required``, ``type``,
    ``enum``, ``pattern``, ``additionalProperties``, …), which the conformance
    producer reads through verbatim as the ``keyword`` field.
    """
    return ValidationError(
        path=_json_pointer(error.absolute_path),
        message=error.message,
        code=error.validator or "",
        details={
            "validator": error.validator,
            "validator_value": error.validator_value,
            "schema_path": list(error.schema_path),
            "instance": error.instance,
        },
    )


@reading_unchanged_models()
def validate(esm_file: EsmFile, *, base_path: str | None = None) -> ValidationResult:
    """
    Validate a parsed ESM document against structural and unit requirements.

    ``esm_file`` is a **typed** :class:`~earthsci_ast.esm_types.EsmFile` — the
    one input type ``validate`` accepts in every binding (API_SPEC.md §8
    item 13). It does **not** accept a path, JSON text or a raw ``dict``; use
    the explicit entry points instead:

    * a filesystem path -> :func:`validate_path`;
    * JSON text -> :func:`validate_text`;
    * an already-decoded ``dict`` -> ``validate(load_document(data))``.

    This function implements comprehensive validation including:
    1. Equation-unknown balance
    2. Reference integrity (variable refs, scoped refs, event affects, coupling refs, operator refs)
    3. Reaction consistency (species declared, positive stoichiometries, no null-null, rate refs)
    4. Event consistency (condition types, affect vars, functional affect refs)
    5. Units: every unit string, equation, observed definition and reaction
       rate (``unit_parse_error`` / ``unit_inconsistency``). ``load()`` does
       not check units, so this is the only place a unit defect is reported.

    Args:
        esm_file: The parsed :class:`EsmFile` to validate.
        base_path: Directory that relative ``{"ref": ...}`` subsystem/model mounts
            (§4.7) and ``expression_template_imports`` (§9.7.2) resolve against.

            A document that came through :func:`load_path` resolved its mounts
            already, so this mainly matters on the :func:`validate_text` /
            :func:`validate_path` paths, which forward it to the loader: text
            carries no location of its own, and without an anchor every
            subsystem-ref and template-import fixture becomes unsatisfiable. A
            MISSING target then yields ``unresolved_subsystem_ref`` (or the
            template-import equivalent) at the mount's pointer, and a PRESENT one
            validates through.

    Returns:
        ValidationResult containing schema_errors, structural_errors, unit_warnings, and is_valid flag

    Raises:
        TypeError: if ``esm_file`` is not an :class:`EsmFile`.
    """
    if not isinstance(esm_file, EsmFile):
        raise TypeError(
            "validate() takes a parsed EsmFile, not "
            f"{type(esm_file).__name__}: use validate_path(path) for a file, "
            "validate_text(text) for JSON text, or "
            "validate(load_document(data)) for a decoded dict "
            "(API_SPEC.md §8 item 13)."
        )

    schema_errors = []
    structural_errors = []
    unit_warnings = []
    warnings: list[ValidationWarning] = []

    try:
        # Schema validation is assumed to have been done during parsing
        # Focus on structural validation

        # 0. Check that at least one of models or reaction_systems is present
        _validate_content_presence(esm_file, structural_errors)

        # 0a. Names a scoped path cannot use: a dotted or empty walked key, a
        # dotted independent variable (esm-spec §4.9.1.3, §4.9.1.5, §4.9.1.6).
        # ``load`` refuses such a document already; this catches one built or
        # edited in memory.
        _validate_unwalkable_names(esm_file, structural_errors)

        # 1. Equation-Unknown Balance validation
        _validate_equation_balance_enhanced(esm_file, structural_errors)

        # 1a. Over-determination of the initialization system that the
        # document shows by itself (esm-spec §11.4.3, "What validate reports").
        _validate_ic_system_overdetermination(esm_file, structural_errors)

        # 1b. A cycle among observeds across a model or subsystem boundary
        # (esm-spec §4.9.7), on the parsed tree, so a subsystem mounted by
        # reference is part of the graph.
        _validate_circular_dependency(esm_file, structural_errors)

        # 1c. Variable bounds (esm-spec §6.3.2), on the parsed tree for the same
        # reason: a reference into a mounted subsystem resolves only here.
        _validate_variable_bounds(esm_file, structural_errors)

        # 2. Reaction Consistency validation
        _validate_reaction_consistency(esm_file, structural_errors)

        # 3c. Reject `ic`-op equations inside a reaction system's
        # constraint_equations (spec §11.4.1).
        _validate_reaction_system_ics(esm_file, structural_errors)

        # 4. Event Consistency validation
        _validate_event_consistency(esm_file, structural_errors)

        # A species a model equation and a reaction both determine
        # (esm-libraries-spec §4.7.5).
        _validate_conflicting_derivatives(esm_file, structural_errors)

        # 4a. Domain-unit mismatch on identity variable_map couplings (§4.7.6) —
        # the same defect flatten's `_check_variable_map_units` raises, decided
        # statically from this one document and mirrored into validate().
        _validate_coupling_units(esm_file, structural_errors)

        _validate_coupling_endpoints(esm_file, structural_errors)

        _validate_ambiguous_assertion_parameters(esm_file, structural_errors)

        # 5. The unit check (esm-spec §4.8): every finding is a unit_warning,
        # and each one that states a defect in the file is also a hard
        # unit_inconsistency / unit_parse_error structural error.
        _validate_units(esm_file, structural_errors, unit_warnings)

        # 5b. Bare numeric literals read as dimensionless (esm-spec §4.8.6):
        # warnings only at this stage, so validity is untouched.
        _validate_dimensionless_literals(esm_file, unit_warnings)

        # 6. An unspecified variable used directly as an equality or join key
        # (esm-spec §11.3.3 P8): advisory.
        warnings.extend(
            ValidationWarning(code=KEY_PRECISION_UNSPECIFIED, path=path, message=message)
            for path, message in unspecified_keys(esm_file)
        )

        # 7. A definition parameter the body never names (esm-spec §9.6.1):
        # advisory.
        warnings.extend(
            ValidationWarning(code=OPERATOR_PARAM_UNREAD, path=path, message=message)
            for path, message in unread_operator_params(esm_file)
        )

    except Exception as e:
        # Catch-all for unexpected errors
        structural_errors.append(_unexpected_error(e))

    is_valid = len(schema_errors) == 0 and len(structural_errors) == 0

    return ValidationResult(
        is_valid=is_valid,
        schema_errors=schema_errors,
        structural_errors=structural_errors,
        unit_warnings=unit_warnings,
        warnings=warnings,
    )


def _validate_unwalkable_names(esm_file: EsmFile, structural_errors: list[ValidationError]) -> None:
    """The esm-spec §4.9.1.3, §4.9.1.5 and §4.9.1.6 findings on the typed tree."""
    from .structural_checks import unwalkable_name_findings

    for code, path, message, details in unwalkable_name_findings(esm_file):
        structural_errors.append(
            ValidationError(path=path, message=message, code=code, details=details)
        )


def _validate_circular_dependency(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """``circular_dependency`` (esm-spec §4.9.7). ``load`` refuses such a
    document already; this catches one built or edited in memory."""
    from .structural_checks import circular_dependency_cycle, circular_dependency_record

    cycle = circular_dependency_cycle(esm_file)
    if cycle is not None:
        code, path, message, details = circular_dependency_record(cycle)
        structural_errors.append(
            ValidationError(path=path, message=message, code=code, details=details)
        )


def _validate_variable_bounds(esm_file: EsmFile, structural_errors: list[ValidationError]) -> None:
    """The esm-spec §6.3.2 bound findings. ``load`` refuses such a document
    already; this catches one built or edited in memory."""
    from .variable_bounds import variable_bound_findings

    for code, path, message, details in variable_bound_findings(esm_file):
        structural_errors.append(
            ValidationError(path=path, message=message, code=code, details=details)
        )


def _unexpected_error(e: Exception) -> ValidationError:
    """The ``validation_error`` record for an exception validation did not
    expect: a bug in the checker, reported rather than raised."""
    return ValidationError(
        path="",
        message=f"Validation failed with unexpected error: {str(e)}",
        code=ErrorCode.VALIDATION_ERROR.value,
        details={"exception_type": type(e).__name__, "traceback": traceback.format_exc()},
    )


# ===========================================================================
# Path / text convenience (API_SPEC.md §8 item 13).
#
# `validate` itself is typed-only. These two are the sanctioned way to reach it
# from the two untyped inputs a caller actually holds, named so the argument
# type is in the NAME rather than sniffed out of the value.
# ===========================================================================


def _validate_loaded(loader, base_path: str | None) -> ValidationResult:
    """Load a document with ``loader``, then validate it, reporting a LOAD
    failure as a :class:`ValidationResult` rather than raising.

    A caller asking "is this document valid?" wants a verdict for a malformed
    one too, so the schema / structural / subsystem-ref failures the loader
    raises are converted into the corresponding records here. Shared verbatim by
    :func:`validate_path` and :func:`validate_text` so the two agree on every
    conversion.
    """
    try:
        esm_file = loader()
    except SchemaValidationError as e:
        # A STRUCTURAL failure (StructuralValidationError subclasses
        # SchemaValidationError) carries machine-readable records — a stable
        # diagnostic `code` and a JSON-Pointer `path` each. Re-emit those as
        # structured structural_errors instead of collapsing them into one
        # opaque `$` prose blob filed under schema_errors: the shared
        # contract in tests/invalid/expected_errors.json pins these fixtures
        # as `"schema_errors": []` plus a coded structural error at a
        # specific path (e.g. `undefined_variable` @
        # `/models/TestModel/equations/0/rhs`).
        records = getattr(e, "records", None)
        if records:
            return ValidationResult(
                is_valid=False,
                schema_errors=[],
                structural_errors=[
                    ValidationError(
                        path=r.get("path", ""),
                        message=r.get("message", ""),
                        code=r.get("code", ""),
                        details=r.get("details", {}),
                    )
                    for r in records
                ],
            )
        # A jsonschema failure now arrives with the FULL list of per-node
        # violations attached (parse.load collects them via iter_errors).
        # Emit one structured schema_error each — a JSON-Pointer path + the
        # failing keyword — instead of collapsing them into a single opaque
        # blob at the document root (CONFORMANCE_SPEC §7.1.2).
        js_errors = getattr(e, "schema_errors", None)
        if js_errors:
            seen: set[tuple[str, str]] = set()
            converted: list[ValidationError] = []
            for je in _flatten_schema_errors(js_errors):
                ve = _convert_jsonschema_error(je)
                # Dedup on the exact (keyword, path) the comparator matches
                # on, so a combinator that fans out to the same leaf across
                # branches contributes one record, not many.
                key = (ve.code, ve.path)
                if key in seen:
                    continue
                seen.add(key)
                converted.append(ve)
            # Stable output: `iter_errors` order is not guaranteed, so sort
            # by the (path, keyword) the comparator matches on.
            converted.sort(key=lambda ve: (ve.path, ve.code))
            return ValidationResult(
                is_valid=False,
                schema_errors=converted,
                structural_errors=[],
            )
        return ValidationResult(
            is_valid=False,
            schema_errors=[ValidationError(path="", message=str(e), code=ErrorCode.SCHEMA.value)],
            structural_errors=[],
        )
    except SubsystemRefError as e:
        # A §4.7 mount that does not resolve is a STRUCTURAL defect at the
        # pointer of the mount, not a parse failure of the document as a
        # whole: `unresolved_subsystem_ref` / `ambiguous_subsystem_ref` at
        # `/models/<M>/subsystems/<name>` (tests/invalid/expected_errors.json
        # pins these fixtures as `"schema_errors": []`).
        return ValidationResult(
            is_valid=False,
            schema_errors=[],
            structural_errors=[
                ValidationError(
                    path=getattr(e, "path", "") or "",
                    message=str(e),
                    code=getattr(e, "code", "") or ErrorCode.PARSE.value,
                    details=getattr(e, "details", None) or {},
                )
            ],
        )
    except Exception as e:
        return ValidationResult(
            is_valid=False,
            schema_errors=[ValidationError(path="", message=str(e), code=ErrorCode.PARSE.value)],
            structural_errors=[],
        )
    try:
        return validate(esm_file, base_path=base_path)
    except Exception as e:
        # validate() reports what it finds rather than raising; this keeps a
        # failure outside its own guard (a loader that returned something other
        # than an EsmFile) a result too, so these entry points never raise.
        return ValidationResult(
            is_valid=False,
            schema_errors=[],
            structural_errors=[_unexpected_error(e)],
        )


def validate_path(path: str, *, base_path: str | None = None) -> ValidationResult:
    """Validate the ESM document stored at ``path`` (API_SPEC.md §8 item 13).

    Convenience over ``validate(load_path(path))`` that additionally reports a
    LOAD failure as a :class:`ValidationResult` instead of raising.
    ``base_path`` defaults to the file's own directory inside :func:`load_path`,
    so relative §4.7 mounts resolve without being told where they are.
    """
    return _validate_loaded(lambda: load_path(path, base_path=base_path), base_path)


def validate_text(text: str, *, base_path: str | None = None) -> ValidationResult:
    """Validate an ESM document held as JSON **text** (API_SPEC.md §8 item 13).

    Convenience over ``validate(load_string(text))`` that additionally reports a
    LOAD failure as a :class:`ValidationResult` instead of raising. Text carries
    no location of its own, so pass ``base_path`` when the document has relative
    §4.7 mounts or §9.7.2 template imports — a conformance harness holding
    fixture text should pass the fixture's directory.
    """
    return _validate_loaded(lambda: load_string(text, base_path=base_path), base_path)


def _validate_content_presence(esm_file: EsmFile, structural_errors: list[ValidationError]) -> None:
    """
    Validate that at least one of models, reaction_systems, or data_sources is
    present and non-empty.

    This ensures that the ESM file contains actual computational content rather than
    being empty or containing only metadata. A source-only file (sole component
    `data_sources`) is valid — it is a document-scoped ingest registry another
    document imports rather than mounts (esm-spec §8).

    A TEMPLATE-LIBRARY file (esm-spec §9.7.1) is likewise valid with no component
    at all: it carries only `expression_templates` and exists to be IMPORTED. It
    is empty by DESIGN, not by mistake. The registry is a top-level DECLARATION
    that survives load (§9.6.4 rule 5), so it is checked directly; without it a
    library validated standalone looked like an empty document and was rejected
    (`template_import_lib.esm`, `template_import_rename_lib.esm` — both pinned
    VALID). A COUPLING-LIBRARY file (§10.9) is the same shape — roles + wiring,
    no components, `coupling_roles` the sole positive identifier of the kind —
    and is admitted on the same grounds.
    """
    has_models = bool(esm_file.models)
    has_reaction_systems = bool(esm_file.reaction_systems)
    has_data_sources = bool(esm_file.data_sources)
    is_library = (
        bool(getattr(esm_file, "expression_templates", None))
        or getattr(esm_file, "operators_declared", False)
        or bool(getattr(esm_file, "coupling_roles", None))
    )

    if not has_models and not has_reaction_systems and not has_data_sources and not is_library:
        structural_errors.append(
            ValidationError(
                path="",
                message="ESM file must contain at least one model, reaction system, or data source. Empty files are not valid.",
                code=ErrorCode.MISSING_REQUIRED_FIELD.value,
                details={
                    "models_count": len(esm_file.models) if esm_file.models else 0,
                    "reaction_systems_count": len(esm_file.reaction_systems)
                    if esm_file.reaction_systems
                    else 0,
                    "data_sources_count": len(esm_file.data_sources)
                    if esm_file.data_sources
                    else 0,
                    "fix_suggestions": [
                        "Add a model with variables and equations",
                        "Add a reaction system with species and reactions",
                        "Add a data source",
                        "Import content from existing ESM files",
                    ],
                },
            )
        )


def _validate_conflicting_derivatives(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """``conflicting_derivative`` (esm-libraries-spec §4.7.5, "Conflict
    detection"), the check flatten makes. It spans two top-level blocks, so it is
    reported at the document root. A document with a ``coupling_import`` is left
    to flatten: the library may supply the exempting ``operator_compose``."""
    from .esm_types import CouplingImport
    from .flatten import conflicting_derivative_species

    coupling = esm_file.coupling or []
    if any(isinstance(entry, CouplingImport) for entry in coupling):
        return
    for name in conflicting_derivative_species(esm_file, coupling):
        structural_errors.append(
            ValidationError(
                path="",
                message=(
                    f"Species '{name}' has both an explicit derivative equation and a "
                    "reaction contribution"
                ),
                code=CONFLICTING_DERIVATIVE,
                details={},
            )
        )


def _is_operator_style(model) -> bool:
    """True if the model is an OPERATOR (spec §6.4) — its equations are written
    against the reserved ``_var`` placeholder rather than against locally
    declared states.

    An operator is a rewrite rule applied to *another* system's states, so it
    balances no equations of its own: `Transport` carries one `D(_var) = ...`
    equation and zero state variables. Counting its equations against its
    (empty) state list is meaningless and reports a spurious imbalance.
    """
    from .expression import free_variables

    for eq in model.equations:
        for side in (getattr(eq, "lhs", None), getattr(eq, "rhs", None)):
            if side is not None and "_var" in free_variables(side):
                return True
    return False


def _validate_equation_balance_enhanced(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """esm-spec §4.9.4: the balance is UNKNOWNS vs EQUATIONS, per top-level model.

    Since 1.0.0 this is also the only thing it *could* be: ``unknown`` is the
    declared type, and ODE-state-ness is derived from the very equations being
    counted (§6.3.1). So every declared unknown counts, and every governing
    equation counts whichever LHS form it takes — derivative, bare-variable, or
    expression.

    A top-level model is counted together with its INLINE subsystems at every
    depth ("Where the balance is checked", layer 1): a parent may write the
    equation for a subsystem's unknown (``D(Sub.x) ~ …``), so the two balance
    only together. The unknowns are named relative to the model (``x``,
    ``Sub.x``). A reaction-system subsystem, and a mount the loader left
    unresolved, contribute nothing.

    ``missing_equations_for`` names the unknowns no equation defines. It is what
    preserves the discriminating power of the RETIRED ``missing_observed_expr``
    code: an observed unknown with nothing defining it is no longer a malformed
    declaration but an unbalanced system, and this key names exactly the
    variables that code used to name.

    Two kinds of model balance only after composition, so flatten counts them
    and this check skips them:

    * a model a ``coupling`` entry names
      (:func:`~earthsci_ast.structural_checks.coupling_named_components`);
    * an OPERATOR-style model (§6.4) — see :func:`_is_operator_style`.
    """
    from .structural_checks import coupling_named_components

    coupled = coupling_named_components(esm_file)
    for mname, model in esm_file.models.items():
        if mname in coupled or not isinstance(model, Model):
            continue
        tree = list(_inline_model_tree(model, ""))
        if any(_is_operator_style(m) for _prefix, m in tree):
            continue

        # SORTED, not declaration order (CONFORMANCE_SPEC §7.1.0). Python's dict
        # preserves the author's order for free, which made declaration order the
        # tempting default -- but Go decodes `variables` into a map and Rust into
        # a HashMap, so two of the five bindings cannot produce it at all. The
        # diagnostic's job is to NAME the offending unknowns, not to reproduce
        # the order they were written in.
        unknown_names = sorted(
            prefix + name
            for prefix, m in tree
            for name, var in m.variables.items()
            if var.type == "unknown"
        )
        num_unknowns = len(unknown_names)

        # Count governing equations only: every equation that mentions `ic` is
        # an initialization equation (esm-spec §4.9.4, §11.4.3) and stays out.
        governing = [(prefix, eq) for prefix, m in tree for eq in _equations(m)]
        num_equations = _balance_equation_count(tree, governing, set(unknown_names))

        if num_equations == num_unknowns:
            continue

        # An unknown is CREDITED by an equation that names it on the LHS — a
        # derivative (ODE state) or a bare/indexed reference (observed). One
        # constrained only implicitly, by an expression LHS, has no equation of
        # its own to point at, so it is reported alongside the genuinely
        # undefined ones only when the counts already disagree.
        defined = {prefix + name for prefix, eq in governing for name in lhs_targets(eq.lhs)}
        # `unknown_names` is already sorted, so this inherits the §7.1.0 order.
        missing = [name for name in unknown_names if name not in defined]

        details: dict[str, Any] = {
            "unknowns": unknown_names,
            "equations": num_equations,
        }
        if missing:
            details["missing_equations_for"] = missing
        structural_errors.append(
            ValidationError(
                # A JSON Pointer to the offending model (CONFORMANCE_SPEC
                # §7.1.2; pinned as `/models/<name>`).
                path=f"/models/{pointer_token(mname)}",
                message=(
                    f"Number of equations ({num_equations}) does not match "
                    f"number of unknowns ({num_unknowns})"
                ),
                code=ErrorCode.EQUATION_COUNT_MISMATCH.value,
                details=details,
            )
        )


def _balance_equation_count(tree, governing, unknown_names: set[str]) -> int:
    """The governing equations as the per-model balance counts them (esm-spec
    §4.9.4 item 1): every equation that writes one ARRAYED unknown (whole,
    element or region) counts once between them, every other equation once
    each. An unknown is arrayed when it declares a ``shape`` or an equation
    writes it through ``index`` or ``faq`` on its left-hand side; whether the
    regions cover it exactly once is flatten's check, where extents are known.
    """
    from .region_cover import writes_elementwise

    arrayed = {
        prefix + name
        for prefix, m in tree
        for name, var in m.variables.items()
        if var.type == "unknown" and var.shape
    }
    targets = []
    for prefix, eq in governing:
        names = {prefix + name for name in lhs_targets(eq.lhs)}
        targets.append(names)
        if writes_elementwise(eq.lhs):
            arrayed.update(names & unknown_names)
    written = set()
    count = 0
    for names in targets:
        hit = names & arrayed
        if not hit or hit - written:
            count += 1
            written |= hit
    return count


def _inline_model_tree(model: Model, prefix: str):
    """Yield ``(prefix, model)`` for ``model`` and each inline model subsystem
    at every depth, ``prefix`` being the subsystem's path relative to ``model``
    followed by ``.`` (empty for ``model`` itself)."""
    yield prefix, model
    for sname, sub in (model.subsystems or {}).items():
        if isinstance(sub, Model):
            yield from _inline_model_tree(sub, f"{prefix}{sname}.")


class _UnreadableExtent(Exception):
    """A count ``validate``'s over-determination check needs is not in the
    document: it makes no finding on that model."""


def _validate_ic_system_overdetermination(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """esm-spec §11.4.3 "What validate reports", per model: the initialization
    equations that are not explicit initial conditions, in scalar equations (a
    side that is a ``faq`` with output indices counts one per cell of its
    ranges, any other equation one), against the cells of the starting values
    they mention, a value counting all its cells unless one explicit initial
    condition of the model sets every one of them. More equations than cells
    is over-determination the document shows before any supplied value:
    ``ic_system_unbalanced``. A model whose count needs an extent the document
    does not state (an index set without a size, a scoped name, ``ic(D(x))``)
    gets no finding; everything else in the balance is the build's."""
    sets = getattr(esm_file, "index_sets", None) or {}

    def box_cells(box: list[tuple[int, int]]) -> int:
        return math.prod(max(hi - lo + 1, 0) for lo, hi in box)

    def extents_of(model: Any, name: str) -> list[int]:
        var = (getattr(model, "variables", None) or {}).get(name)
        if var is None:
            raise _UnreadableExtent(name)
        out = []
        for ax in getattr(var, "shape", None) or []:
            n = index_set_extent(sets[ax]) if ax in sets else None
            if n is None:
                raise _UnreadableExtent(ax)
            out.append(n)
        return out

    def count(model: Any) -> tuple[int, int, list[str]] | None:
        explicit: list[tuple[str, Any]] = []
        others = []
        for eq in getattr(model, "equations", None) or []:
            if not is_initial_condition(eq):
                continue
            found = explicit_initial_condition(eq.lhs, eq.rhs)
            if found is not None:
                explicit.append(found)
            else:
                others.append(eq)
        if not others:
            return None
        try:
            n_eq = 0
            mentioned: list[str] = []
            for eq in others:
                boxes = [faq_output_box(side, sets) for side in (eq.lhs, eq.rhs)]
                box = next((b for b in boxes if b is not None), None)
                n_eq += box_cells(box) if box is not None else 1
                for node in (*walk(eq.lhs), *walk(eq.rhs)):
                    if getattr(node, "op", None) == "ic":
                        name = ic_target(node)
                        if name is None:
                            raise _UnreadableExtent("ic(D(x))")
                        if name not in mentioned:
                            mentioned.append(name)
            free: list[str] = []
            room = 0
            for name in mentioned:
                extents = extents_of(model, name)
                full = [(1, n) for n in extents]
                covered = False
                for target, value in explicit:
                    if target == name:
                        box = faq_output_box(value, sets)
                        covered = covered or box is None or box == full
                if not covered:
                    free.append(name)
                    room += math.prod(extents)
        except (_UnreadableExtent, ValueError):
            return None
        return n_eq, room, free

    def visit(model: Any, path: str) -> None:
        counted = count(model)
        if counted is not None and counted[0] > counted[1]:
            n_eq, room, free = counted
            structural_errors.append(
                ValidationError(
                    path=path,
                    message=(
                        f"{IC_SYSTEM_UNBALANCED}: the initialization system is "
                        f"over-determined: the initialization equations that are not explicit "
                        f"initial conditions are {n_eq} scalar equation(s), and the starting "
                        f"values they mention that no explicit initial condition sets have "
                        f"{room} cell(s) (esm-spec §11.4.3)"
                    ),
                    code=IC_SYSTEM_UNBALANCED,
                    details={
                        "direction": "over-determined",
                        "equations": n_eq,
                        "unknowns": free,
                    },
                )
            )
        for sname, sub in (getattr(model, "subsystems", None) or {}).items():
            if not isinstance(sub, dict):
                visit(sub, f"{path}/subsystems/{pointer_token(sname)}")

    for mname, model in (getattr(esm_file, "models", None) or {}).items():
        if not isinstance(model, dict):
            visit(model, f"/models/{pointer_token(mname)}")


def _validate_stoich(
    species_stoich: dict[str, Any],
    species_names: set[str],
    rs_name: str,
    qualify: Callable[[str], str],
    reaction_path: str,
    side_key: str,
    label: str,
    structural_errors: list[ValidationError],
    reaction_id: str | None = None,
) -> None:
    """
    Validate one side (substrates or products) of a reaction: each species must
    be declared and its stoichiometry must be a finite, positive number.

    Shared by the substrate and product checks in
    :func:`_validate_reaction_consistency`. ``side_key`` is the SPEC path segment
    (``"substrates"`` / ``"products"`` — the wire keys, not the ``reactants``
    dataclass alias) and ``label`` is the human-readable side name
    (``"Substrate"`` / ``"Product"``) used in the error messages. ``qualify``
    gives the qualified name a message writes for a species.

    Each side is a name→stoichiometry map that preserves the source list's order,
    so the JSON Pointer names the array POSITION and the field carrying the defect
    — ``.../{side_key}/{index}/species`` for an undeclared species,
    ``.../{side_key}/{index}/stoichiometry`` for a bad stoichiometry — matching
    the cross-language contract (CONFORMANCE_SPEC §7.1.2; TypeScript reference).
    """
    for idx, (species_name, stoich) in enumerate(species_stoich.items()):
        entry_path = f"{reaction_path}/{side_key}/{idx}"
        if species_name not in species_names:
            structural_errors.append(
                ValidationError(
                    path=f"{entry_path}/species",
                    message=f'Species "{qualify(species_name)}" in reaction {side_key} is not declared',
                    code=ErrorCode.UNDEFINED_SPECIES.value,
                    details={
                        "species": species_name,
                        "reaction_id": reaction_id,
                        "reaction_system": rs_name,
                        "available_species": sorted(species_names),  # §7.1.0
                    },
                )
            )

        if not isinstance(stoich, (int, float)) or isinstance(stoich, bool):
            structural_errors.append(
                ValidationError(
                    path=f"{entry_path}/stoichiometry",
                    message=f"{label} stoichiometry must be a number, got {type(stoich).__name__}",
                    code=ErrorCode.INVALID_STOICHIOMETRY_TYPE.value,
                    details={
                        "species": species_name,
                        "stoichiometry": stoich,
                        "stoichiometry_type": type(stoich).__name__,
                    },
                )
            )
        elif isinstance(stoich, float) and (math.isnan(stoich) or math.isinf(stoich)):
            structural_errors.append(
                ValidationError(
                    path=f"{entry_path}/stoichiometry",
                    message=f"{label} stoichiometry must be finite, got {stoich}",
                    code=ErrorCode.INVALID_STOICHIOMETRY.value,
                    details={"species": species_name, "stoichiometry": stoich},
                )
            )
        elif stoich <= 0:
            structural_errors.append(
                ValidationError(
                    path=f"{entry_path}/stoichiometry",
                    message=f"{label} stoichiometry must be positive, got {stoich}",
                    code=ErrorCode.NEGATIVE_STOICHIOMETRY.value,
                    details={"species": species_name, "stoichiometry": stoich},
                )
            )


def _reaction_components(esm_file: EsmFile):
    """``(scoped name, JSON pointer, system)`` for every reaction system and
    its inline subsystems at every depth. A mount not yet resolved is skipped."""

    def walk(name: str, pointer: str, rs: ReactionSystem):
        yield name, pointer, rs
        for key, sub in (rs.subsystems or {}).items():
            if isinstance(sub, ReactionSystem):
                yield from walk(f"{name}.{key}", f"{pointer}/subsystems/{pointer_token(key)}", sub)

    for name, rs in esm_file.reaction_systems.items():
        yield from walk(name, f"/reaction_systems/{pointer_token(name)}", rs)


def _validate_reaction_consistency(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """
    Validate reaction consistency in reaction systems.

    Checks:
    - Every species in substrates/products is declared in species
    - Stoichiometries are positive
    - No reaction has both substrates: null and products: null
    - Rate expressions only reference declared parameters/species

    This is the single owner of the undeclared-reaction-species rule.
    """
    from .structural_checks import implicit_names, resolve_in_component

    implicit = implicit_names(esm_file)
    for rs_name, rs_path, rs in _reaction_components(esm_file):
        qualify = partial(resolve_in_component, rs_name, rs)

        # Build set of declared species and parameters
        species_names = {species.name for species in rs.species}
        param_names = {param.name for param in rs.parameters}

        for r_idx, reaction in enumerate(rs.reactions):
            reaction_path = f"{rs_path}/reactions/{r_idx}"

            # Check for null-null reaction
            if not reaction.reactants and not reaction.products:
                structural_errors.append(
                    ValidationError(
                        path=reaction_path,
                        message="Reaction has both substrates: null and products: null",
                        code=ErrorCode.NULL_REACTION.value,
                        details={"reaction_name": reaction.name},
                    )
                )

            # Validate substrate species exist and have positive stoichiometry.
            # The dataclass field is `reactants`; the SPEC/wire key (and the
            # pinned JSON-Pointer segment) is `substrates`.
            _validate_stoich(
                reaction.reactants,
                species_names,
                rs.name,
                qualify,
                reaction_path,
                "substrates",
                "Substrate",
                structural_errors,
                reaction_id=reaction.id,
            )

            # Validate product species exist and have positive stoichiometry
            _validate_stoich(
                reaction.products,
                species_names,
                rs.name,
                qualify,
                reaction_path,
                "products",
                "Product",
                structural_errors,
                reaction_id=reaction.id,
            )

            # Validate rate constant references (full expression parsing)
            if hasattr(reaction, "rate_constant") and reaction.rate_constant is not None:
                _validate_rate_expression(
                    reaction.rate_constant,
                    param_names,
                    species_names,
                    implicit,
                    rs.name,
                    qualify,
                    reaction_path,
                    structural_errors,
                )


def _validate_reaction_system_ics(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """Reject ``ic``-op equations placed inside a reaction system's
    ``constraint_equations`` (spec §11.4.1).

    A reaction system has no ``equations`` field and hosts no initial
    conditions: a species' initial value is its scalar ``species.default``, and a
    non-constant / spatial IC is declared with a scoped-reference ``ic`` equation
    in a MODEL (``ic(Chemistry.O3) ~ <field>``), never inside the reaction
    system. Such a file is SCHEMA-VALID (``constraint_equations`` is an array of
    Equation and ``ic`` is a legal op, so nothing in JSON Schema forbids it) but
    MUST be rejected structurally with code ``ic_in_reaction_system``.
    """
    for rs_name, rs_path, rs in _reaction_components(esm_file):
        for ce_idx, eq in enumerate(rs.constraint_equations):
            lhs = getattr(eq, "lhs", None)
            if getattr(lhs, "op", None) != "ic":
                continue
            args = getattr(lhs, "args", None) or []
            species = args[0] if args and isinstance(args[0], str) else None
            structural_errors.append(
                ValidationError(
                    path=f"{rs_path}/constraint_equations/{ce_idx}",
                    message=(
                        "ic equation not allowed in a reaction system; a reaction "
                        "system has no equations field and hosts no ic equations "
                        "(ICs are model-hosted: species.default, or a scoped-reference "
                        "ic equation in a model, spec §11.4.1)"
                    ),
                    code=ErrorCode.IC_IN_REACTION_SYSTEM.value,
                    details={
                        "system": rs_name,
                        "species": species,
                        "constraint_equation_index": ce_idx,
                    },
                )
            )


def _validate_rate_expression(
    rate_expr,
    param_names: set[str],
    species_names: set[str],
    implicit: set[str],
    reaction_system_name: str,
    qualify: Callable[[str], str],
    reaction_path: str,
    structural_errors: list[ValidationError],
) -> None:
    """
    Validate that a rate expression only references declared parameters and species.

    Args:
        rate_expr: The rate expression (string, number, or ExprNode)
        param_names: Set of declared parameter names in the reaction system
        species_names: Set of declared species names in the reaction system
        implicit: The names the document declares for every component
        reaction_system_name: Name of the reaction system for error messages
        qualify: Gives the qualified name a message writes for a variable
        reaction_path: Path to the reaction for error reporting
        structural_errors: List to append validation errors to
    """
    from .structural_checks import unbound_references

    if isinstance(rate_expr, str):
        # Simple parameter reference. A SCOPED one (`Other.k`) names a symbol in
        # another system and is resolved at coupling/flatten time — see the
        # matching note in the expression branch below.
        if "." in rate_expr:
            return
        if rate_expr not in param_names | species_names | implicit:
            structural_errors.append(
                ValidationError(
                    path=f"{reaction_path}/rate_constant",
                    message=f"Rate constant parameter '{qualify(rate_expr)}' not declared in reaction system '{reaction_system_name}'",
                    code=ErrorCode.UNDECLARED_PARAMETER.value,
                    details={
                        "parameter": rate_expr,
                        "reaction_system": reaction_system_name,
                        "available_parameters": sorted(param_names),  # §7.1.0
                    },
                )
            )
    elif isinstance(rate_expr, (int, float)):
        # Numeric constant - always valid
        pass
    else:
        # Complex expression - parse and validate all variables
        try:
            referenced_vars = set(unbound_references(rate_expr))

            # Check that all referenced variables are declared parameters or species
            for var in referenced_vars:
                # A SCOPED reference (`Meteorology.temperature`) names a symbol in
                # ANOTHER system, so it is not expected in this reaction system's
                # own parameters/species — a rate expression MAY carry one
                # (esm-spec §4.6; `tests/valid/events_cross_system.esm` drives an
                # atmospheric rate from `MeteorologicalSystem.solar_intensity`).
                # It is resolved by the coupling/flatten layer, exactly as a
                # scoped ref in a model equation is deferred there; checking it
                # against the LOCAL symbol table can only produce false
                # `undeclared_rate_variable` findings.
                if "." in var:
                    continue
                if var not in param_names | species_names | implicit:
                    # Variable is not declared in this reaction system
                    structural_errors.append(
                        ValidationError(
                            path=f"{reaction_path}/rate_constant",
                            message=f"Rate expression references undeclared variable '{qualify(var)}' in reaction system '{reaction_system_name}'",
                            code=ErrorCode.UNDECLARED_RATE_VARIABLE.value,
                            details={
                                "variable": var,
                                "reaction_system": reaction_system_name,
                                "available_parameters": sorted(param_names),  # §7.1.0
                                "available_species": sorted(species_names),  # §7.1.0
                                "rate_expression": str(rate_expr),
                            },
                        )
                    )

        except Exception as e:
            # Error parsing expression - report as validation error
            structural_errors.append(
                ValidationError(
                    path=f"{reaction_path}/rate_constant",
                    message=f"Could not parse rate expression in reaction system '{reaction_system_name}': {str(e)}",
                    code=ErrorCode.INVALID_RATE_EXPRESSION.value,
                    details={
                        "reaction_system": reaction_system_name,
                        "rate_expression": str(rate_expr),
                        "parse_error": str(e),
                    },
                )
            )


#: The reserved OPERATOR PLACEHOLDER (esm-spec §6.4). In an operator-style model
#: `_var` stands for "each matching state variable of the target system", and is
#: substituted at `operator_compose` time — so it is never a declared symbol, and
#: an event affect that writes it (`_var ~ Pre(_var) * decay`) is legal in exactly
#: the operator-composed / coupled models that `operator_compose` exists for.
#: Reporting it as `event_var_undeclared` rejects `tests/valid/full_coupled.esm`,
#: which the spec's own §6.4 example is written from.
_OPERATOR_PLACEHOLDER = "_var"


def _is_operator_placeholder(name: object) -> bool:
    return name == _OPERATOR_PLACEHOLDER


def _validate_event_consistency(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """
    Validate event consistency.

    Checks:
    - Continuous event conditions are expressions (not booleans)
    - Discrete event conditions produce boolean values
    - Variables in affects are declared
    - Variables in affect_neg (direction-dependent affects) are declared

    From 1.0.0 an event affects UNKNOWNS ONLY, so there is no functional-affect
    branch and no `discrete_parameters` list: a handler and a scheduled parameter
    rewrite both live on the parameter, as its own `update`. An affects LHS that
    names a parameter is `event_affects_parameter`, raised by
    :mod:`earthsci_ast.structural_checks` where the model-scoped JSON Pointer the
    cross-binding contract pins is available.

    The reserved `_var` placeholder is never an undeclared variable — see
    :data:`_OPERATOR_PLACEHOLDER`.
    """
    from .structural_checks import resolve_in_component

    # Build variable lookup for validation
    all_variables = set()
    all_parameters = set()

    for model in esm_file.models.values():
        for var_name in model.variables:
            all_variables.add(var_name)
            all_variables.add(f"{model.name}.{var_name}")
            # Parameters are also variables
            if model.variables[var_name].type == "parameter":
                all_parameters.add(var_name)
                all_parameters.add(f"{model.name}.{var_name}")

    for rs in esm_file.reaction_systems.values():
        for species in rs.species:
            all_variables.add(species.name)
            all_variables.add(f"{rs.name}.{species.name}")
        for param in rs.parameters:
            all_variables.add(param.name)
            all_variables.add(f"{rs.name}.{param.name}")
            all_parameters.add(param.name)
            all_parameters.add(f"{rs.name}.{param.name}")

    qualifiers = {
        id(event): partial(resolve_in_component, path, component)
        for components in (esm_file.models, esm_file.reaction_systems)
        for path, component in components.items()
        for event in (*component.discrete_events, *component.continuous_events)
    }

    for event_idx, event in enumerate(esm_file.events):
        event_path = f"/events/{event_idx}"
        # An event no component owns has no path to write its names from.
        qualify = qualifiers.get(id(event), str)

        # Validate affects - check that target variables exist and functional affects are valid
        for affect_idx, affect in enumerate(event.affects):
            affect_path = f"{event_path}/affects/{affect_idx}"

            if hasattr(affect, "lhs"):  # AffectEquation
                if not _is_operator_placeholder(affect.lhs) and affect.lhs not in all_variables:
                    structural_errors.append(
                        ValidationError(
                            path=f"{affect_path}/lhs",
                            message=f"Variable '{qualify(affect.lhs)}' in event affects/conditions is not declared",
                            code=ErrorCode.EVENT_VAR_UNDECLARED.value,
                            details={
                                "variable": affect.lhs,
                                "available_variables": sorted(all_variables),
                            },
                        )
                    )

        # Validate affect_neg (direction-dependent affects) if present
        if hasattr(event, "affect_neg") and event.affect_neg is not None:
            for affect_idx, affect in enumerate(event.affect_neg):
                affect_path = f"{event_path}/affect_neg/{affect_idx}"

                if hasattr(affect, "lhs"):  # AffectEquation
                    if not _is_operator_placeholder(affect.lhs) and affect.lhs not in all_variables:
                        structural_errors.append(
                            ValidationError(
                                path=f"{affect_path}/lhs",
                                message=f"Variable '{qualify(affect.lhs)}' in event affects/conditions is not declared",
                                code=ErrorCode.EVENT_VAR_UNDECLARED.value,
                                details={
                                    "variable": affect.lhs,
                                    "available_variables": sorted(all_variables),
                                },
                            )
                        )


def _validate_coupling_units(esm_file: EsmFile, structural_errors: list[ValidationError]) -> None:
    """esm-spec §4.7.6: a ``variable_map`` coupling with ``transform == "identity"``
    whose ``from`` and ``to`` variables carry declared units that are both present,
    non-empty, and DIFFERENT is a provable domain mismatch — decidable statically
    from this single document, so it belongs in ``validate()``.

    This mirrors :func:`earthsci_ast.flatten._check_variable_map_units` (which
    raises :class:`~earthsci_ast.flatten.DomainUnitMismatchError` at flatten time)
    into the coded validate() channel, emitting ``domain_unit_mismatch`` at the
    coupling entry's pointer ``/coupling/{i}``. ``param_to_var`` and
    ``conversion_factor`` transforms are EXEMPT (the former does not imply unit
    equivalence at the mapping site, the latter declares the conversion
    explicitly), an expression transform is not ``"identity"``, and matching or
    absent units are legal.
    """
    from .esm_types import VariableMapCoupling, is_named_transform
    from .flatten import _lookup_variable_units

    for i, entry in enumerate(esm_file.coupling):
        if not isinstance(entry, VariableMapCoupling):
            continue
        if entry.transform != "identity" or not is_named_transform(entry.transform):
            continue
        src_units = _lookup_variable_units(esm_file, entry.from_var or "")
        tgt_units = _lookup_variable_units(esm_file, entry.to_var or "")
        if not src_units or not tgt_units:
            continue
        if src_units != tgt_units:
            structural_errors.append(
                ValidationError(
                    path=f"/coupling/{i}",
                    message=(
                        f"variable_map identity coupling maps {entry.from_var!r} "
                        f"({src_units}) to {entry.to_var!r} ({tgt_units}); declared "
                        f"units differ (esm-spec §4.7.6)"
                    ),
                    code=ErrorCode.DOMAIN_UNIT_MISMATCH.value,
                    details={
                        "from": entry.from_var,
                        "to": entry.to_var,
                        "from_units": src_units,
                        "to_units": tgt_units,
                        "transform": "identity",
                    },
                )
            )


def _validate_ambiguous_assertion_parameters(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """Refuse ambiguous §6.6.5 parameter suffixes after subsystem resolution."""
    from collections import Counter

    from .flatten import FlattenError, flatten
    from .inline_tests import _param_scope_with_aliases, _resolve_asserted_name
    from .simulation_common import dotted_suffixes
    from .structural_checks import (
        _wire_expression,
        declared_scoped_members,
        unbound_references,
    )
    from .template_imports import ExpressionTemplateError

    def ambiguous_suffixes(names):
        counts = Counter(suffix for name in names for suffix in dotted_suffixes(name))
        return {suffix for suffix, count in counts.items() if count > 1}

    params = dict.fromkeys(declared_scoped_members(esm_file, parameters_only=True), 0.0)
    ambiguous = ambiguous_suffixes(params)
    if not ambiguous:
        return

    declared = declared_scoped_members(esm_file)
    needs_effective_scope = bool(esm_file.coupling)
    for section in ("models", "reaction_systems"):
        for component_name, component in getattr(esm_file, section).items():
            for i, test in enumerate(getattr(component, "tests", None) or []):
                for j, assertion in enumerate(test.assertions):
                    expr = _wire_expression(assertion.reference)
                    candidates = ambiguous.intersection(unbound_references(expr))
                    if not candidates:
                        continue
                    if needs_effective_scope:
                        # A named coupling can remove a declaration and make
                        # an authored collision unambiguous at build time.
                        # Flatten only when an assertion actually reads one.
                        needs_effective_scope = False
                        try:
                            params = dict.fromkeys(flatten(esm_file).parameters, 0.0)
                        except (FlattenError, ExpressionTemplateError):
                            return
                        ambiguous = ambiguous_suffixes(params)
                        if not ambiguous:
                            return
                        candidates &= ambiguous
                    owner, local = _resolve_asserted_name(
                        esm_file, component_name, assertion.variable
                    )
                    scope = _param_scope_with_aliases(params, owner)
                    shape = getattr(declared.get(f"{owner}.{local}"), "shape", None) or []
                    for ref in sorted(candidates - scope.keys() - set(shape)):
                        structural_errors.append(
                            ValidationError(
                                path=f"/{section}/{pointer_token(component_name)}/tests/{i}/assertions/{j}/reference",
                                message=f"Parameter suffix {ref!r} in assertion reference is ambiguous",
                                code=ErrorCode.UNDEFINED_VARIABLE.value,
                                details={"variable": ref},
                            )
                        )


def _validate_coupling_endpoints(
    esm_file: EsmFile, structural_errors: list[ValidationError]
) -> None:
    """Resolve inline and imported coupling endpoints against the loaded component tree. A coupling
    library validated on its own names roles, so resolution is suspended
    (§10.9)."""
    from .esm_types import OperatorComposeCoupling, VariableMapCoupling
    from .flatten import unresolved_translate_endpoints
    from .structural_checks import declared_scoped_members

    if esm_file.coupling_roles:
        return
    mounts: set[str] = set()
    declared = declared_scoped_members(esm_file, mounts=mounts)
    for i, coupling in enumerate(esm_file.coupling):
        if isinstance(coupling, OperatorComposeCoupling):
            for ref in unresolved_translate_endpoints(
                coupling.systems, coupling.translate, declared, mounts
            ):
                structural_errors.append(
                    ValidationError(
                        path=f"/coupling/{i}",
                        message=(
                            f"operator_compose translate endpoint {ref!r} does not name "
                            f"a declared variable (esm-spec §10.2)"
                        ),
                        code=ErrorCode.UNRESOLVED_SCOPED_REF.value,
                        details={
                            "reference": ref,
                            "location": "translate",
                            "coupling_type": "operator_compose",
                        },
                    )
                )
            continue
        if not isinstance(coupling, VariableMapCoupling):
            continue
        target = coupling.to_var
        if not target or target in declared:
            continue
        system, _, variable = target.rpartition(".")
        structural_errors.append(
            ValidationError(
                path=f"/coupling/{i}/to",
                message=f"variable_map target {target!r} does not name a declared variable",
                code=ErrorCode.UNRESOLVED_SCOPED_REF.value,
                details={
                    "reference": target,
                    "system": system,
                    "variable": variable,
                    "coupling_type": "variable_map",
                    "endpoint": "to",
                },
            )
        )

    _validate_imported_coupling_edges(esm_file, structural_errors, declared, mounts)


def _binding_roles_by_component(bind: dict[str, str] | None) -> dict[str, list[str]]:
    groups: dict[str, list[str]] = {}
    for role, component in (bind or {}).items():
        if isinstance(component, str):
            groups.setdefault(component, []).append(role)
    return groups


def _binding_role_label(
    roles_by_component: dict[str, list[str]], role_labels: dict[str, str], component: str
) -> str:
    if component in roles_by_component and component not in role_labels:
        role_labels[component] = ", ".join(sorted(roles_by_component[component]))
    return role_labels.get(component, "")


def _validate_imported_coupling_edges(
    esm_file: EsmFile,
    structural_errors: list[ValidationError],
    declared: dict[str, Any],
    mounts: set[str],
) -> None:
    """Validate the edges each ``coupling_import`` expands to (esm-spec §10.10.3).

    The load-time coupling walk
    (:func:`earthsci_ast.structural_checks._check_coupling_references`) sees the
    SOURCE ``coupling`` list, where an import is still ``{type, ref, bind}`` and
    its edges do not exist, so a mis-bind — a structurally complete ``bind`` that
    points a role at a component lacking a variable the library references —
    passed validation and surfaced only at flatten. Each import is expanded here
    on its own, against the base the loader recorded on the document, and its
    edges go through the same scoped-reference resolver a hand-authored edge
    does. A finding is re-pointed at the import entry and names the library, the
    role and the bound component. An import that cannot be expanded at all (a
    missing library, an unbound role, ...) is left to flatten, which owns those
    §10.11 diagnostics.

    Both endpoints are checked after expansion. Inline targets are checked by
    :func:`_validate_coupling_endpoints` against the same loaded document.
    """
    import copy
    import json as _json

    from .coupling_imports import expand_coupling_imports
    from .esm_types import CouplingImport, OperatorComposeCoupling, VariableMapCoupling
    from .flatten import unresolved_translate_endpoints
    from .serialize import to_json
    from .structural_checks import _build_symbol_tables, _resolve_scoped_ref

    # Expanding reads the library from disk; without the base the loader recorded
    # on the document, the ref would resolve against the working directory, so a
    # document with no known location is left to flatten.
    if not getattr(esm_file, "coupling_import_base", None):
        return
    imports = [
        (i, e) for i, e in enumerate(esm_file.coupling or []) if isinstance(e, CouplingImport)
    ]
    if not imports:
        return
    tables = _build_symbol_tables(_json.loads(to_json(esm_file)))
    for i, entry in imports:
        single = copy.copy(esm_file)
        single.coupling = [entry]
        try:
            edges = expand_coupling_imports(single)
        except Exception:  # noqa: BLE001 — flatten owns the §10.11 diagnostics
            continue
        roles_by_component = None
        role_labels: dict[str, str] = {}
        for edge in edges:
            if isinstance(edge, OperatorComposeCoupling):
                for ref in unresolved_translate_endpoints(
                    edge.systems, edge.translate, declared, mounts
                ):
                    if roles_by_component is None:
                        roles_by_component = _binding_roles_by_component(entry.bind)
                    # A translate endpoint belongs to the deepest bound parent.
                    system = ref
                    while "." in system:
                        system = system.rpartition(".")[0]
                        if system in roles_by_component:
                            break
                    roles = _binding_role_label(roles_by_component, role_labels, system)
                    structural_errors.append(
                        ValidationError(
                            path=f"/coupling/{i}",
                            message=(
                                f"coupling_import {entry.ref!r} binds role {roles!r} to "
                                f"{system!r}, which does not provide translate endpoint {ref!r}"
                            ),
                            code=ErrorCode.UNRESOLVED_SCOPED_REF.value,
                            details={
                                "reference": ref,
                                "coupling_type": "operator_compose",
                                "location": "translate",
                                "coupling_import": entry.ref,
                                "role": roles,
                                "bound_component": system,
                            },
                        )
                    )
                continue
            if not isinstance(edge, VariableMapCoupling):
                continue
            for side, ref in (("from", edge.from_var), ("to", edge.to_var)):
                if not isinstance(ref, str) or "." not in ref:
                    continue
                system, var, status = _resolve_scoped_ref(ref, tables)
                if status not in ("no_system", "no_var"):
                    continue
                if roles_by_component is None:
                    roles_by_component = _binding_roles_by_component(entry.bind)
                roles = _binding_role_label(roles_by_component, role_labels, system)
                structural_errors.append(
                    ValidationError(
                        path=f"/coupling/{i}",
                        message=(
                            f"coupling_import {entry.ref!r} binds role {roles!r} to "
                            f"{system!r}, which does not provide {ref!r} referenced by the "
                            f"library: scoped reference {ref!r} cannot be resolved"
                        ),
                        code=ErrorCode.UNRESOLVED_SCOPED_REF.value,
                        details={
                            "reference": ref,
                            "system": system,
                            "variable": var,
                            "coupling_type": "variable_map",
                            "direction": side,
                            "coupling_import": entry.ref,
                            "role": roles,
                            "bound_component": system,
                        },
                    )
                )


def _validate_dimensionless_literals(esm_file: EsmFile, unit_warnings: list[UnitWarning]) -> None:
    """esm-spec §4.8.6: one ``units_dimensionless_literal_mismatch`` warning
    per check site that the dimensionless-literal rule rejects and the current
    neutral-literal rule does not. Never an error at this stage: a failure of
    the pass itself is an analysis warning, as in :func:`_validate_units`."""
    try:
        from .units import UNIT_FINDING_DIMENSIONLESS_LITERAL, dimensionless_literal_findings

        findings = dimensionless_literal_findings(esm_file)
    except Exception as e:
        unit_warnings.append(
            UnitWarning(
                path="",
                message=f"Dimensionless-literal analysis failed: {str(e)}",
                # The checker blew up; that says nothing about the file.
                code=UNIT_FINDING_ANALYSIS,
                details={"validation_type": "dimensionless_literal", "exception": str(e)},
            )
        )
        return
    for path, message in findings:
        unit_warnings.append(
            UnitWarning(
                path=path,
                message=message,
                code=UNIT_FINDING_DIMENSIONLESS_LITERAL,
                details={"validation_type": "dimensionless_literal"},
            )
        )


#: The unit-finding codes that state a defect in the FILE, and the structural
#: error code each becomes (esm-spec §4.8.4). An ``analysis`` finding says what
#: the checker could not determine and stays a warning.
_PROMOTED_UNIT_FINDINGS = {
    UNIT_FINDING_DIMENSIONAL_MISMATCH: ErrorCode.UNIT_INCONSISTENCY.value,
    UNIT_FINDING_UNPARSEABLE: ErrorCode.UNIT_PARSE_ERROR.value,
    # esm-spec §9.6.12 "Units": a definition whose body unit provably disagrees
    # with its unit expression is its own structural error; the advisory form
    # (an undeterminable body) stays a warning.
    UNIT_FINDING_DEFINITION_UNIT_MISMATCH: DEFINITION_UNIT_MISMATCH,
}


def _validate_units(
    esm_file: EsmFile,
    structural_errors: list[ValidationError],
    unit_warnings: list[UnitWarning],
) -> None:
    """The unit check: :class:`~earthsci_ast.units.UnitValidator` over every
    model and reaction system.

    Every finding becomes a :class:`UnitWarning` at the pointer it was raised
    at. A finding that states a defect in the file -- a provable dimensional
    mismatch, or a unit string that denotes no unit -- is also a hard
    structural error, ``unit_inconsistency`` or ``unit_parse_error``, at the
    same pointer, which makes the document invalid. The code is decided where
    the finding is raised, never read back from its prose.
    """
    try:
        from .units import UnitValidator

        unit_result = UnitValidator().validate_esm_file(esm_file)
    except ImportError:
        unit_warnings.append(
            UnitWarning(
                path="",
                message=(
                    "Unit validation skipped: pint library not available. "
                    "Install with: pip install pint"
                ),
                # A missing checker is a limit of the ANALYSIS, never a defect
                # in the file.
                code=UNIT_FINDING_ANALYSIS,
                details={"validation_type": "dependency_missing"},
            )
        )
        return
    except Exception as e:
        unit_warnings.append(
            UnitWarning(
                path="",
                message=f"Unit validation failed: {str(e)}",
                # The checker blew up; that says nothing about the file.
                code=UNIT_FINDING_ANALYSIS,
                details={"validation_type": "validation_error", "exception": str(e)},
            )
        )
        return

    for finding in unit_result.findings:
        # A definition whose body unit provably disagrees is an error only
        # (esm-spec §9.6.12): its code names the structural error itself, so a
        # unit warning under the same code would read as the advisory form.
        is_definition_error = (
            finding.code == UNIT_FINDING_DEFINITION_UNIT_MISMATCH and not finding.advisory
        )
        if not is_definition_error:
            unit_warnings.append(
                UnitWarning(
                    path=finding.path,
                    message=finding.message,
                    code=finding.code,
                    lhs_units=finding.lhs_units,
                    rhs_units=finding.rhs_units,
                    details={"validation_type": "dimensional_analysis"},
                )
            )
        code = None if finding.advisory else _PROMOTED_UNIT_FINDINGS.get(finding.code)
        if code is not None:
            structural_errors.append(
                ValidationError(
                    path=finding.path,
                    message=finding.raw_message,
                    code=code,
                    # The raise site's own details when it gave some (the
                    # shape the corpus pins for that finding), else the
                    # finding kind and the units of each side, as Go reports.
                    details=dict(finding.details)
                    or {
                        "finding": finding.code,
                        "lhs_units": finding.lhs_units,
                        "rhs_units": finding.rhs_units,
                    },
                )
            )
