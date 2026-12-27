"""
ESM Format parsing module.

This module provides functions to parse JSON data into ESM format objects,
with schema validation using the bundled esm-schema.json file.
"""

from __future__ import annotations

import contextlib
import contextvars
import copy
import json
import os
import re
import warnings
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, Callable

try:
    # Python 3.9+
    from importlib.resources import files

    _RESOURCES_AVAILABLE = True
except ImportError:
    try:
        # Python 3.7-3.8 fallback
        from importlib_resources import files

        _RESOURCES_AVAILABLE = True
    except ImportError:
        # No importlib resources available, will use fallback
        _RESOURCES_AVAILABLE = False
        files = None

if TYPE_CHECKING:
    from .esm_types import DataSource, RegisteredFunction

import jsonschema

from . import op_registry
from .error_handling import (
    AMBIGUOUS_SUBSYSTEM_REF,
    DATA_SOURCE_MERGE_CONFLICT,
    DEPRECATED_FIELD,
    DEPRECATED_OP,
    DEPRECATED_SYSTEM_KIND,
    ELEMENT_TYPE_UNCARRIED,
    OPERATOR_INVALID_DEFINITION,
    REMOVED_OP,
    SPECIAL_FUNCTION_VERSION_TOO_OLD,
    SUBSYSTEM_REF_IS_COUPLING_LIBRARY,
    SUBSYSTEM_REF_IS_OPERATOR_LIBRARY,
    UNRESOLVED_SUBSYSTEM_REF,
)
from .errors import EarthSciAstError, ParseError
from .esm_types import (
    EXPR_WIRE_SPEC,
    AffectEquation,
    Analysis,
    Assertion,
    CallbackCoupling,
    Connector,
    ConnectorEquation,
    ContinuousEvent,
    CouplingCouple,
    CouplingEntry,
    CouplingImport,
    CouplingType,
    DataSource,
    DataSourceBinding,
    DataSourceDeterminism,
    DataSourceKind,
    DataSourceLocation,
    DataSourceTemporal,
    DiscreteEvent,
    DiscreteEventTrigger,
    Distribution,
    Domain,
    Equation,
    EsmFile,
    EventCoupling,
    Expr,
    ExprNode,
    FunctionalUpdate,
    Metadata,
    Model,
    ModelVariable,
    Operator,
    OperatorApplyCoupling,
    OperatorComposeCoupling,
    Parameter,
    ParameterSweep,
    ParameterUpdate,
    Placeholder,
    Plot,
    PlotAxis,
    PlotSeries,
    PlotValue,
    Reaction,
    ReactionSystem,
    Reference,
    Solver,
    SolverTimeSpan,
    Species,
    SweepDimension,
    SweepRange,
    TemporalDomain,
    Test,
    TimeSpan,
    Tolerance,
    VariableMapCoupling,
    _sum_entries,
)
from .ic_migration import check_ic_arguments, migrate_initialization_equations
from .json_walk import (
    APPLY_OP,
    ExpressionTemplateError,
    decode_document,
    expand_ref_env,
    pointer_token,
    read_ref_text,
)
from .mount_lift import (
    LIFT_OVER_KEY,
    MountLiftError,
    lift_component,
    lifted_models,
    read_lift_axes,
    refuse_sibling_reads,
)
from .precision import _omitted_precision
from .schema_acceptance import require_valid, schema_errors
from .sharing import Vocabulary, share_expressions, sharing_is_on, vocabulary
from .template_imports import NestedAxisEdge, rename_advice, rename_example


class SchemaValidationError(EarthSciAstError):
    """Exception raised when schema validation fails."""

    pass


class UnsupportedVersionError(EarthSciAstError):
    """Exception raised when ESM version is not supported."""

    pass


class CircularReferenceError(EarthSciAstError):
    """Exception raised when circular subsystem references are detected."""

    pass


class SubsystemRefError(EarthSciAstError):
    """Exception raised when a subsystem reference cannot be resolved.

    Carries the shared diagnostic ``code`` and JSON-Pointer ``path`` so that
    :func:`earthsci_ast.validation.validate` can surface it as a *structural*
    finding rather than an opaque ``parse`` blob at ``$``. The cross-language
    contract (``tests/invalid/expected_errors.json``) pins these fixtures as
    ``"schema_errors": []`` plus one coded structural error at the pointer of the
    offending mount — e.g. ``unresolved_subsystem_ref`` @
    ``/models/Atmosphere/subsystems/Missing``.
    """

    def __init__(self, message: str, code: str = "", path: str = ""):
        super().__init__(message)
        self.code = code
        self.path = path


def _check_lift_edge_schema(doc: Any) -> None:
    """Give malformed lift lists their specific code when the schema rejects them."""

    def check(entries: Any, path: str) -> None:
        if not isinstance(entries, dict):
            return
        for name, component in entries.items():
            if not isinstance(component, dict):
                continue
            pointer = f"{path}/{pointer_token(name)}"
            if _is_ref_entry(component) and LIFT_OVER_KEY in component:
                try:
                    read_lift_axes(component[LIFT_OVER_KEY], pointer)
                except MountLiftError as exc:
                    raise SubsystemRefError(str(exc), code=exc.code, path=pointer) from exc
            else:
                check(component.get("subsystems"), f"{pointer}/subsystems")

    if isinstance(doc, dict):
        for block in ("models", "reaction_systems"):
            check(doc.get(block), f"/{block}")


def _count_top_level_systems(parsed) -> int:
    """How many top-level COMPONENTS a referenced document declares.

    `data_sources` is not among them. From 1.0.0 a data source is not a
    component (esm-spec §8; the schema says so twice, on `$defs/DataSource` and
    on `Model.subsystems`): it cannot be a coupling endpoint, a subsystem, or a
    scoped-name path root, and a model reaches it only through a parameter
    whose `update` names it. Counting one made a file holding a model plus the
    sources that model consumes `ambiguous_subsystem_ref` — but there is no
    ambiguity for the mount to resolve, since a source can never be the thing
    the mount selects.

    That mattered: 0.x forced the `X.esm` / `X_loader.esm` split precisely
    BECAUSE a loader was a component. 1.0.0 removes that reason, so the natural
    shape is one file carrying a model and its sources — and that was the one
    shape a `{"ref"}` could not mount.
    """
    return len(parsed.models or {}) + len(parsed.reaction_systems or {})


# The FORMAT version this binding reads and writes -- the `esm` banner and the
# bundled schema's `$id`, NOT the distribution version in pyproject (the two
# tracked together while the format was pre-1.0 and no longer do).
#
# 1.0.0 is a clean break with NO deprecation path, so a major-0 document is
# REJECTED rather than warned about: the unified variable model collapses the
# five declared types to `unknown` / `parameter`, removes the variable
# `expression` field, moves parameter mutation off events and onto the parameter
# as an `update`, and turns `data_loaders` into the document-scoped
# `data_sources` ingest registry, which is not a component. None of that is
# expressible in a 0.x reader, and none of the 0.x spellings survive.
#
# Prior steps, for the record: 0.9.0 made template references survive
# parse->emit (§9.6.4); 0.8.0 replaced the bespoke spatial-grid / discretization
# / regrid machinery with `aggregate` FAQ nodes; 0.4.0 added the
# sampled-function-tables block (removed at 2.0.0); 0.5.0 widened `plots.y`; 0.6.0
# added the `integral` AST op.
# `SCHEMA_VERSION` / `_CURRENT_VERSION` are defined just below `_get_schema`,
# derived from the bundled schema's `$id` so they cannot hand-drift from it.


#: The last minor of the esm 1.x line. 2.0.0 removed ops and fields, it did not
#: change what the rest of a 1.x document means: a 1.x document that uses no
#: removed construct (``removed_op`` refuses one at the wire boundary) still
#: loads, and its own 1.x version gates (``faq_version_too_old``, …) still apply.
_LAST_1X_MINOR = 3


def _newest_minor_by_major() -> dict[int, int]:
    """The supported majors, each with the newest minor this library knows."""
    newest = {1: _LAST_1X_MINOR}
    newest[_CURRENT_VERSION[0]] = _CURRENT_VERSION[1]
    return newest


def _check_version_compatibility(version_string: str) -> None:
    """Check ESM version compatibility, raising errors or warnings as appropriate.

    Major 1 and the current major load; any other major is refused. A minor
    newer than the newest this library knows for its major loads with a
    warning."""
    import warnings

    match = re.match(r"^(\d+)\.(\d+)\.(\d+)$", version_string)
    if not match:
        return  # Schema validation should catch invalid formats

    major = int(match.group(1))
    minor = int(match.group(2))

    newest = _newest_minor_by_major()
    if major not in newest:
        raise UnsupportedVersionError(
            f"Unsupported major version {major}. "
            f"This library supports major versions {', '.join(map(str, sorted(newest)))}."
        )

    # Warn about a minor newer than the newest release of its major
    if minor > newest[major]:
        latest = (
            ".".join(str(v) for v in _CURRENT_VERSION)
            if major == _CURRENT_VERSION[0]
            else f"{major}.{newest[major]}.0"
        )
        warnings.warn(
            f"{version_string} is newer than the current library version {latest}. "
            f"Some features may not be supported.",
            UserWarning,
            stacklevel=3,
        )


def _get_schema() -> dict[str, Any]:
    """Load the bundled ESM schema."""
    if _RESOURCES_AVAILABLE:
        try:
            # Use importlib.resources to locate the schema file within the package
            schema_files = files("earthsci_ast") / "data"
            schema_path = schema_files / "esm-schema.json"

            # Read the schema content using the modern resource API
            with schema_path.open("r", encoding="utf-8") as f:
                return json.load(f)
        except (FileNotFoundError, AttributeError, TypeError):
            # Fall through to the legacy path approach
            pass

    # Fallback to the original method if resources approach fails or is unavailable
    schema_path = Path(__file__).parent / "data" / "esm-schema.json"
    if not schema_path.exists():
        raise FileNotFoundError(f"ESM schema not found at {schema_path}")

    with open(schema_path) as f:
        return json.load(f)


def _bundled_schema_version() -> str:
    """The `.esm` format version this build implements, read out of the
    bundled schema's ``$id``
    (``https://earthsciml.org/schemas/esm/<version>/esm.schema.json``) so it
    cannot hand-drift from the canonical ``esm-schema.json``. Same derivation
    TypeScript and Go use for their `SCHEMA_VERSION`."""
    schema_id = str(_get_schema().get("$id", ""))
    match = re.search(r"/esm/(\d+\.\d+\.\d+)/", schema_id)
    if not match:
        raise ValueError(f"Bundled ESM schema $id does not carry a version: {schema_id!r}")
    return match.group(1)


#: The `.esm` FORMAT version this library implements — NOT the version of the
#: library itself, which is ``earthsci_ast.LIBRARY_VERSION``. Every binding
#: exports it under this name (API_SPEC.md §6).
SCHEMA_VERSION: str = _bundled_schema_version()

#: `SCHEMA_VERSION` as a (major, minor, patch) tuple, for the comparisons in
#: `_check_version_compatibility` and `migration`.
_CURRENT_VERSION = tuple(int(part) for part in SCHEMA_VERSION.split("."))


#: The identity memo of the document being parsed, when its raw expressions are
#: shared across the whole of it.
_DOCUMENT_NODES: contextvars.ContextVar[dict[int, tuple[dict, Any]] | None] = (
    contextvars.ContextVar("document_nodes", default=None)
)


def _parse_expression(
    expr_data: int | float | str | dict[str, Any],
    _memo: dict[int, tuple[dict, Any]] | None = None,
) -> Expr:
    """Parse an expression from JSON data.

    ``_memo`` (id(raw dict) -> (raw dict, ExprNode)) is an identity memo scoped
    to one top-level expression, or to one document whose expressions are shared
    (:func:`_parse_esm_data`): template expansion splices subtrees by
    reference (see ``lower_expression_templates._substitute``), so the raw JSON
    is a shared DAG and the typed IR must mirror that sharing — one ExprNode per
    unique raw node — or a nested-template chain rematerializes exponentially
    many nodes here. The memo keeps the raw dict alive alongside its entry so
    ids cannot be recycled mid-parse. Load-path passes over the typed IR never
    mutate ExprNodes in place, so aliasing them is safe.
    """
    if isinstance(expr_data, (int, float, str)):
        return expr_data
    if isinstance(expr_data, dict):
        memo = _DOCUMENT_NODES.get() if _memo is None else _memo
        if memo is None:
            memo = {}
        hit = memo.get(id(expr_data))
        if hit is not None:
            return hit[1]

        def rec(sub: Any) -> Expr:  # recurse threading the identity memo
            return _parse_expression(sub, memo)

        # Parse ExprNode. ``op`` is required (direct index → KeyError on a
        # malformed hand-built node); every other field is decoded from the
        # single wire-codec declaration (EXPR_WIRE_SPEC, esm_types) by its codec
        # ``kind``.
        op = expr_data["op"]
        kwargs: dict[str, Any] = {"op": op}
        for name, wire, kind, required in EXPR_WIRE_SPEC:
            if name == "op":
                continue
            if kind in ("scalar", "canonical_nested", "internal"):
                # Parse does NOT canonicalize integer descriptor arrays — that is
                # an emit-time normalization; here they are plain passthrough.
                kwargs[name] = expr_data.get(wire)
            elif kind == "expr":
                kwargs[name] = rec(expr_data[wire]) if wire in expr_data else None
            elif kind == "expr_list":
                if required:  # ``args`` — required, direct index
                    kwargs[name] = [rec(v) for v in expr_data[wire]]
                else:  # ``values`` — optional
                    kwargs[name] = [rec(v) for v in expr_data[wire]] if wire in expr_data else None

        # Validate operator-specific field requirements. `D` carries NO per-op
        # field mandate: esm-spec §4.2 makes `wrt` OPTIONAL and says an ABSENT
        # `wrt` MEANS ``"t"``, so ``{"op": "D", "args": ["z"]}`` is the
        # structural time derivative in its short spelling and is a legal node.
        # Rejecting it here refused a document the schema accepts and the other
        # four bindings load (EarthSciAST#407). The default belongs where the
        # node is CONSUMED (``op_registry.STRUCTURAL_DERIVATIVE_WRT``) — and
        # ``wrt`` is deliberately left ``None`` on the parsed node so the
        # canonical encoding round-trips the document as written rather than
        # materializing a field the author did not spell.
        #
        # The open-tier sugar ops are the same: `dim` is an OPTIONAL axis-naming
        # scalar field (like `wrt`), so `grad`/`div`/`laplacian` are NOT forced to
        # supply one — they are ordinary rewrite-target ops with no privilege, and
        # the schema mandates no `dim` per op (esm-spec §4.2 / §4.9.1).
        if op == "call" and kwargs["handler_id"] is None:
            raise ParseError("Operator 'call' requires 'handler_id' field to be specified")
        if op == "const" and "value" not in expr_data:
            raise ParseError("Operator 'const' requires 'value' field to be specified")

        node = ExprNode(**kwargs)
        # Keep the raw dict alive alongside the memo entry so its id is stable.
        memo[id(expr_data)] = (expr_data, node)
        return node
    raise ParseError(f"Invalid expression data: {expr_data}")


def _parse_equation(eq_data: dict[str, Any]) -> Equation:
    """Parse an equation from JSON data."""
    lhs = _parse_expression(eq_data["lhs"])
    rhs = _parse_expression(eq_data["rhs"])
    comment = eq_data.get("_comment")
    return Equation(lhs=lhs, rhs=rhs, _comment=comment)


def _parse_affect_equation(affect_data: dict[str, Any]) -> AffectEquation:
    """Parse an affect equation from JSON data."""
    lhs = affect_data["lhs"]  # string
    rhs = _parse_expression(affect_data["rhs"])
    return AffectEquation(lhs=lhs, rhs=rhs)


def _parse_affect(affect: Any) -> AffectEquation:
    """Parse one affect entry from an event's ``affects`` / ``affect_neg`` list.

    From 1.0.0 an event affects UNKNOWNS ONLY, so every entry is an
    :class:`AffectEquation`. The 0.x ``functional_affect`` escape hatch is gone:
    a handler's only write channel was ``modified_params``, so it now lives on
    the parameter it writes, as that parameter's ``update.handler``.
    """
    return _parse_affect_equation(affect)


def _parse_distribution(dist_data: dict[str, Any]) -> Distribution:
    """Parse a parameter's ``distribution`` (esm-spec §5.4).

    Only the slots belonging to the declared ``kind`` are read, so a document
    cannot smuggle a normal's ``std`` onto a uniform. The kind itself is a
    CLOSED set: anything outside normal / lognormal / uniform is rejected here
    rather than carried as an opaque tag some downstream binding might honour.
    """
    kind = dist_data.get("kind")
    if kind not in ("normal", "lognormal", "uniform"):
        raise ParseError(
            f"Unknown distribution kind: {kind!r} (the closed set is normal / lognormal / uniform)"
        )
    return Distribution(
        kind=kind,
        mean=dist_data.get("mean") if kind == "normal" else None,
        std=dist_data.get("std") if kind == "normal" else None,
        mu=dist_data.get("mu") if kind == "lognormal" else None,
        sigma=dist_data.get("sigma") if kind == "lognormal" else None,
        low=dist_data.get("low") if kind == "uniform" else None,
        high=dist_data.get("high") if kind == "uniform" else None,
        cov=dist_data.get("cov") if kind in ("normal", "lognormal") else None,
    )


def _parse_data_source_binding(binding_data: dict[str, Any]) -> DataSourceBinding:
    """Parse an update's ``from`` binding — one variable of a data source
    (esm-spec §8.5). ``unit_conversion`` is a full Expression position, so a
    plain number, a reference string and an operator node all parse the same
    way and all reach the reference-integrity and namespacing passes."""
    unit_conversion = binding_data.get("unit_conversion")
    if unit_conversion is not None:
        unit_conversion = _parse_expression(unit_conversion)
    reference = None
    if "reference" in binding_data:
        reference = _parse_reference(binding_data["reference"])
    return DataSourceBinding(
        file_variable=binding_data["file_variable"],
        unit_conversion=unit_conversion,
        codes=binding_data.get("codes"),
        select=binding_data.get("select"),
        records_per_sample=binding_data.get("records_per_sample"),
        description=binding_data.get("description"),
        reference=reference,
    )


def _parse_functional_update(handler_data: dict[str, Any]) -> FunctionalUpdate:
    """Parse an update's registered ``handler`` (esm-spec §5.4) — the 0.x event
    ``functional_affect`` relocated onto the parameter it writes, which is why
    it carries no write list."""
    return FunctionalUpdate(
        handler_id=handler_data["handler_id"],
        read_vars=list(handler_data.get("read_vars", [])),
        read_params=list(handler_data.get("read_params", [])),
        config=dict(handler_data.get("config", {})),
    )


#: The six update kinds (esm-spec §5.4). Closed, like the distribution set.
_UPDATE_KINDS = ("wiener", "schedule", "condition", "crossing", "data", "remesh")


def _parse_parameter_update(update_data: dict[str, Any]) -> ParameterUpdate:
    """Parse ONE parameter update rule.

    Every kind except ``wiener`` takes exactly one value form — ``expression``,
    ``from`` or ``handler``. ``wiener`` takes none: it resamples the parameter's
    own ``distribution``.
    """
    kind = update_data.get("kind")
    if kind not in _UPDATE_KINDS:
        raise ParseError(
            f"Unknown parameter update kind: {kind!r} "
            f"(the closed set is {' / '.join(_UPDATE_KINDS)})"
        )
    when = update_data.get("when")
    expression = update_data.get("expression")
    from_data = update_data.get("from")
    handler_data = update_data.get("handler")
    return ParameterUpdate(
        kind=kind,
        times=list(update_data["times"]) if update_data.get("times") is not None else None,
        interval=update_data.get("interval"),
        initial_offset=update_data.get("initial_offset"),
        when=_parse_expression(when) if when is not None else None,
        direction=update_data.get("direction"),
        source=update_data.get("source"),
        hook=update_data.get("hook"),
        expression=_parse_expression(expression) if expression is not None else None,
        from_source=_parse_data_source_binding(from_data) if from_data is not None else None,
        handler=_parse_functional_update(handler_data) if handler_data is not None else None,
    )


def _parse_parameter_update_spec(update_data: Any):
    """Parse a parameter's ``update``: one rule, or an ordered list of >= 2
    applied in declaration order. The two spellings are kept distinct so the
    round-trip is stable — a one-element list is not a legal document."""
    if isinstance(update_data, list):
        return [_parse_parameter_update(rule) for rule in update_data]
    return _parse_parameter_update(update_data)


def _parse_model_variable(var_data: dict[str, Any]) -> ModelVariable:
    """Parse a model variable from JSON data.

    Two declared types and no third. There is no ``expression`` field to read:
    an unknown's behaviour is stated by the model's ``equations``. A parameter
    may carry a ``distribution`` and/or an ``update``.
    """
    shape = var_data.get("shape")
    if shape is not None:
        shape = list(shape)
    distribution = var_data.get("distribution")
    update = var_data.get("update")
    return ModelVariable(
        type=var_data["type"],
        units=var_data.get("units"),
        default=var_data.get("default"),
        default_units=var_data.get("default_units"),
        description=var_data.get("description"),
        shape=shape,
        location=var_data.get("location"),
        element_type=var_data.get("element_type"),
        distribution=_parse_distribution(distribution) if distribution is not None else None,
        update=_parse_parameter_update_spec(update) if update is not None else None,
        lb=_parse_bound(var_data.get("lb")),
        ub=_parse_bound(var_data.get("ub")),
    )


def _parse_bound(bound: Any) -> Any:
    """A variable bound (esm-spec §6.3.2): a number and a reference string are
    kept as written; an expression object is parsed as an Expression."""
    return _parse_expression(bound) if isinstance(bound, dict) else bound


def _parse_discrete_event_trigger(trigger_data: dict[str, Any]) -> DiscreteEventTrigger:
    """Parse a discrete event trigger from JSON data."""
    trigger_type = trigger_data["type"]

    if trigger_type == "condition":
        expression = _parse_expression(trigger_data["expression"])
        return DiscreteEventTrigger(type=trigger_type, value=expression)
    if trigger_type == "periodic":
        interval = trigger_data["interval"]
        return DiscreteEventTrigger(
            type=trigger_type,
            value=interval,
            initial_offset=trigger_data.get("initial_offset"),
        )
    if trigger_type == "preset_times":
        times = trigger_data["times"]
        return DiscreteEventTrigger(type=trigger_type, value=times)
    raise ParseError(f"Unknown trigger type: {trigger_type}")


def _parse_continuous_event(event_data: dict[str, Any]) -> ContinuousEvent:
    """Parse a continuous event from JSON data."""
    name = event_data.get("name", "")
    conditions = [_parse_expression(cond) for cond in event_data["conditions"]]
    affects = []

    if "affects" in event_data:
        affects = [_parse_affect(affect) for affect in event_data["affects"]]

    priority = event_data.get("priority", 0)

    # Parse new fields
    affect_neg = None
    if "affect_neg" in event_data:
        affect_neg = [_parse_affect(affect) for affect in event_data["affect_neg"]]

    root_find = event_data.get("root_find")
    reinitialize = event_data.get("reinitialize", False)
    description = event_data.get("description")

    return ContinuousEvent(
        name=name,
        conditions=conditions,  # Fixed: use plural conditions
        affects=affects,
        affect_neg=affect_neg,
        root_find=root_find,
        reinitialize=reinitialize,
        priority=priority,
        description=description,
    )


def _parse_discrete_event(event_data: dict[str, Any]) -> DiscreteEvent:
    """Parse a discrete event from JSON data."""
    name = event_data.get("name", "")
    trigger = _parse_discrete_event_trigger(event_data["trigger"])
    affects = []

    if "affects" in event_data:
        affects = [_parse_affect(affect) for affect in event_data["affects"]]

    priority = event_data.get("priority", 0)

    return DiscreteEvent(
        name=name,
        trigger=trigger,
        affects=affects,
        priority=priority,
        # None (absent) is kept distinct from an explicit `false` so the
        # author's spelling survives re-emit; read it via `.reinitializes`.
        reinitialize=event_data.get("reinitialize"),
        description=event_data.get("description"),
    )


def _parse_tolerance(data: dict[str, Any]) -> Tolerance:
    return Tolerance(abs=data.get("abs"), rel=data.get("rel"))


def _parse_time_span(data: dict[str, Any]) -> TimeSpan:
    return TimeSpan(start=float(data["start"]), end=float(data["end"]))


def _parse_assertion(data: dict[str, Any]) -> Assertion:
    tol = _parse_tolerance(data["tolerance"]) if "tolerance" in data else None
    coords = None
    if data.get("coords") is not None:
        coords = {str(k): float(v) for k, v in data["coords"].items()}
    reduce_val = data.get("reduce")
    reference: Any = None
    ref = data.get("reference")
    if ref is not None:
        # The from_file shape is a JSON object whose `type` is the literal
        # string "from_file" and is carried verbatim; everything else is an
        # Expression AST (mirrors the Julia binding's coerce_assertion).
        if isinstance(ref, dict) and ref.get("type") == "from_file":
            reference = dict(ref)
        else:
            reference = _parse_expression(ref)
    return Assertion(
        variable=data.get("variable", ""),
        time=float(data["time"]),
        expected=float(data["expected"]),
        tolerance=tol,
        coords=coords,
        reduce=str(reduce_val) if reduce_val is not None else None,
        reference=reference,
        expression=_parse_expression(data["expression"]) if "expression" in data else None,
    )


def _parse_test(data: dict[str, Any]) -> Test:
    return Test(
        id=data["id"],
        time_span=_parse_time_span(data["time_span"]),
        assertions=[_parse_assertion(a) for a in data.get("assertions", [])],
        description=data.get("description"),
        initial_conditions=dict(data.get("initial_conditions", {})),
        parameter_overrides=dict(data.get("parameter_overrides", {})),
        tolerance=_parse_tolerance(data["tolerance"]) if "tolerance" in data else None,
        # esm-spec §9.7.10 form C / §6.6.6: raw §9.7.2 import entries naming the
        # discretization this test runs under. Retained (not consumed at load)
        # so the PDE runner can build a per-test ephemeral instance and so the
        # field survives round-trip.
        expression_template_imports=copy.deepcopy(data.get("operator_imports", []) or []),
    )


def _parse_plot_axis(data: dict[str, Any]) -> PlotAxis:
    return PlotAxis(variable=data["variable"], label=data.get("label"))


def _parse_plot_value(data: dict[str, Any]) -> PlotValue:
    return PlotValue(
        variable=data["variable"],
        at_time=data.get("at_time"),
        reduce=data.get("reduce"),
    )


def _parse_plot_series(data: dict[str, Any]) -> PlotSeries:
    return PlotSeries(name=data["name"], variable=data["variable"])


def _parse_plot(data: dict[str, Any]) -> Plot:
    raw_y = data["y"]
    explicit_series = [_parse_plot_series(s) for s in data.get("series", [])]
    if isinstance(raw_y, list):
        axes = [_parse_plot_axis(item) for item in raw_y]
        y_axis = axes[0]
        inline_series = [
            PlotSeries(name=axis.label or axis.variable, variable=axis.variable) for axis in axes
        ]
        series = explicit_series or inline_series
    else:
        y_axis = _parse_plot_axis(raw_y)
        series = explicit_series
    return Plot(
        id=data["id"],
        type=data["type"],
        x=_parse_plot_axis(data["x"]),
        y=y_axis,
        description=data.get("description"),
        value=_parse_plot_value(data["value"]) if "value" in data else None,
        series=series,
    )


def _parse_sweep_range(data: dict[str, Any]) -> SweepRange:
    return SweepRange(
        start=float(data["start"]),
        stop=float(data["stop"]),
        count=int(data["count"]),
        scale=data.get("scale"),
    )


def _parse_sweep_dimension(data: dict[str, Any]) -> SweepDimension:
    return SweepDimension(
        parameter=data["parameter"],
        values=list(data["values"]) if "values" in data else None,
        range=_parse_sweep_range(data["range"]) if "range" in data else None,
    )


def _parse_parameter_sweep(data: dict[str, Any]) -> ParameterSweep:
    return ParameterSweep(
        type=data["type"],
        dimensions=[_parse_sweep_dimension(d) for d in data.get("dimensions", [])],
    )


def _parse_analysis(data: dict[str, Any]) -> Analysis:
    # ``initial_state`` is a plain scalar-override map {var: number} (v0.8.0);
    # initial fields themselves are declared with `ic` op equations in the model.
    initial_state = None
    if "initial_state" in data:
        initial_state = dict(data["initial_state"])
    sweep = None
    if "parameter_sweep" in data:
        sweep = _parse_parameter_sweep(data["parameter_sweep"])
    return Analysis(
        id=data["id"],
        time_span=_parse_time_span(data["time_span"]),
        description=data.get("description"),
        initial_state=initial_state,
        parameters=dict(data.get("parameters", {})),
        parameter_sweep=sweep,
        plots=[_parse_plot(p) for p in data.get("plots", [])],
        # esm-spec §9.7.10 form C / §6.6.6: raw §9.7.2 import entries naming the
        # discretization this analysis runs under. Retained (not consumed at load)
        # so the field survives round-trip, mirroring _parse_test above.
        expression_template_imports=copy.deepcopy(data.get("operator_imports", []) or []),
    )


def _parse_model(model_data: dict[str, Any]) -> Model:
    """Parse a model from JSON data."""
    # Extract variables
    variables = {}
    if "variables" in model_data:
        for var_name, var_data in model_data["variables"].items():
            variables[var_name] = _parse_model_variable(var_data)

    # Extract equations
    equations = []
    if "equations" in model_data:
        for eq_data in model_data["equations"]:
            equations.append(_parse_equation(eq_data))

    # Extract subsystems. Each entry is either a parsed child Model or a raw
    # dict carrying a "ref" field to be resolved later by resolve_subsystem_refs.
    # A data source is NOT a component from 1.0.0 and cannot be mounted here;
    # the schema's subsystem oneOf is [Model, SubsystemRef].
    subsystems: dict[str, Any] = {}
    if "subsystems" in model_data:
        for sub_name, sub_data in model_data["subsystems"].items():
            if isinstance(sub_data, dict) and "ref" in sub_data:
                subsystems[sub_name] = sub_data
            else:
                sub_model = _parse_model(sub_data)
                sub_model.name = sub_name
                subsystems[sub_name] = sub_model

    # Boundary conditions are not a declared model concern (no `bc` op, no
    # `boundary_conditions` field); they are baked into discretization rewrite
    # rules (esm-spec §9.6.8). Nothing to parse here.

    model = Model(name="", variables=variables, equations=equations, subsystems=subsystems)

    if "tolerance" in model_data:
        model.tolerance = _parse_tolerance(model_data["tolerance"])
    if "tests" in model_data:
        model.tests = [_parse_test(t) for t in model_data["tests"]]
    if "analyses" in model_data:
        model.analyses = [_parse_analysis(a) for a in model_data["analyses"]]

    if (
        "initialization_equations" in model_data
        and model_data["initialization_equations"] is not None
    ):
        model.initialization_equations = [
            _parse_equation(eq) for eq in model_data["initialization_equations"]
        ]
    if "guesses" in model_data and model_data["guesses"] is not None:
        guesses: dict[str, Any] = {}
        for var_name, seed in model_data["guesses"].items():
            if isinstance(seed, (int, float)) and not isinstance(seed, bool):
                guesses[var_name] = float(seed)
            else:
                guesses[var_name] = _parse_expression(seed)
        model.guesses = guesses
    if "system_kind" in model_data and model_data["system_kind"] is not None:
        model.system_kind = model_data["system_kind"]
    if model_data.get("placeholder") is not None:
        model.placeholder = Placeholder(**model_data["placeholder"])

    # Events are owned by the component that declares them (the schema only
    # allows events nested inside models/reaction_systems); the flat
    # EsmFile.events view aggregates these same objects in _parse_esm_data.
    if "continuous_events" in model_data:
        model.continuous_events = [
            _parse_continuous_event(ev) for ev in model_data["continuous_events"]
        ]
    if "discrete_events" in model_data:
        model.discrete_events = [_parse_discrete_event(ev) for ev in model_data["discrete_events"]]

    model.reference = _parse_optional_reference(model_data)

    return model


def _parse_species(species_data: dict[str, Any]) -> Species:
    """Parse a species from JSON data."""
    return Species(
        name="",  # Name comes from the key
        units=species_data.get("units"),
        default=species_data.get("default"),
        default_units=species_data.get("default_units"),
        description=species_data.get("description"),
        constant=species_data.get("constant"),
    )


def _parse_parameter(param_data: dict[str, Any]) -> Parameter:
    """Parse a parameter from JSON data."""
    # ``default`` is optional (e.g. grid extent counts resolved from the source
    # at load time). Preserve its absence as ``None`` so a parse/re-emit cycle
    # does not synthesise a spurious ``default: 0.0`` — the serializer only
    # emits ``default`` when ``value`` is numeric.
    value = param_data.get("default")
    shape = param_data.get("shape")
    distribution = param_data.get("distribution")
    update = param_data.get("update")
    return Parameter(
        name="",  # Name comes from the key
        value=value,
        units=param_data.get("units"),
        default_units=param_data.get("default_units"),
        description=param_data.get("description"),
        shape=list(shape) if shape is not None else None,
        distribution=_parse_distribution(distribution) if distribution is not None else None,
        update=_parse_parameter_update_spec(update) if update is not None else None,
    )


def _parse_stoichiometry(entries: Any) -> list[tuple[str, Any]]:
    """The ``(species, stoichiometry)`` substrate/product entries, in listed
    order with repeats kept.

    Preserves `int` vs `float` coefficients so a parse/re-emit cycle stays
    byte-identical for integer-only fixtures and round-trips fractional
    stoichiometries untouched.
    """
    return [(e["species"], e["stoichiometry"]) for e in entries or []]


def _parse_reaction(reaction_data: dict[str, Any]) -> Reaction:
    """Parse a reaction from JSON data."""
    rxn_id = reaction_data.get("id")
    # The schema requires `id` and makes `name` an OPTIONAL human-readable
    # label. Defaulting `name` to `id` keeps every downstream consumer simple,
    # but the emit side must not then write a `name` key the author never
    # spelled — `name_authored` records which it was.
    name_authored = "name" in reaction_data
    name = reaction_data["name"] if name_authored else rxn_id

    # Substrates in the schema become reactants in the model.
    substrate_entries = _parse_stoichiometry(reaction_data.get("substrates"))
    product_entries = _parse_stoichiometry(reaction_data.get("products"))

    # Parse rate
    rate_constant = None
    if "rate" in reaction_data:
        rate_constant = _parse_expression(reaction_data["rate"])

    return Reaction(
        name=name,
        id=rxn_id,
        reactants=_sum_entries(substrate_entries),
        products=_sum_entries(product_entries),
        rate_constant=rate_constant,
        reference=_parse_optional_reference(reaction_data),
        name_authored=name_authored,
        substrate_entries=substrate_entries,
        product_entries=product_entries,
    )


def _parse_reaction_system(rs_data: dict[str, Any]) -> ReactionSystem:
    """Parse a reaction system from JSON data."""
    # Parse species
    species = []
    if "species" in rs_data:
        for species_name, species_data in rs_data["species"].items():
            sp = _parse_species(species_data)
            sp.name = species_name
            species.append(sp)

    # Parse parameters
    parameters = []
    if "parameters" in rs_data:
        for param_name, param_data in rs_data["parameters"].items():
            param = _parse_parameter(param_data)
            param.name = param_name
            parameters.append(param)

    # Parse reactions
    reactions = []
    if "reactions" in rs_data:
        for reaction_data in rs_data["reactions"]:
            reactions.append(_parse_reaction(reaction_data))

    # Parse constraint equations
    constraint_equations = []
    if "constraint_equations" in rs_data:
        for eq_data in rs_data["constraint_equations"]:
            constraint_equations.append(_parse_equation(eq_data))

    # Extract subsystems. Each entry is either a parsed ReactionSystem or a raw
    # dict with a "ref" field to be resolved later by resolve_subsystem_refs.
    subsystems: dict[str, Any] = {}
    if "subsystems" in rs_data:
        for sub_name, sub_data in rs_data["subsystems"].items():
            if isinstance(sub_data, dict) and "ref" in sub_data:
                subsystems[sub_name] = sub_data
            else:
                sub_rs = _parse_reaction_system(sub_data)
                sub_rs.name = sub_name
                subsystems[sub_name] = sub_rs

    rs = ReactionSystem(
        name="",  # Name comes from the key
        species=species,
        parameters=parameters,
        reactions=reactions,
        constraint_equations=constraint_equations,
        subsystems=subsystems,
    )

    if "tolerance" in rs_data:
        rs.tolerance = _parse_tolerance(rs_data["tolerance"])
    if "tests" in rs_data:
        rs.tests = [_parse_test(t) for t in rs_data["tests"]]
    if "analyses" in rs_data:
        rs.analyses = [_parse_analysis(a) for a in rs_data["analyses"]]

    # Events are owned by the component that declares them; see _parse_model.
    if "continuous_events" in rs_data:
        rs.continuous_events = [_parse_continuous_event(ev) for ev in rs_data["continuous_events"]]
    if "discrete_events" in rs_data:
        rs.discrete_events = [_parse_discrete_event(ev) for ev in rs_data["discrete_events"]]

    rs.reference = _parse_optional_reference(rs_data)

    return rs


def _parse_reference(ref_data: dict[str, Any]) -> Reference:
    """Parse a reference from JSON data."""
    return Reference(
        title=ref_data.get("citation", ""),
        authors=[],  # Schema doesn't have authors field
        journal=None,
        year=None,
        doi=ref_data.get("doi"),
        url=ref_data.get("url"),
        notes=ref_data.get("notes"),
    )


def _parse_optional_reference(data: dict[str, Any]) -> Reference | None:
    """Parse a component's OPTIONAL ``reference`` block, or None when absent.

    Shared by models, reaction systems and individual reactions — all three
    spell it identically (schema ``#/$defs/Reference``).
    """
    ref_data = data.get("reference")
    return _parse_reference(ref_data) if isinstance(ref_data, dict) else None


def _parse_metadata(metadata_data: dict[str, Any]) -> Metadata:
    """Parse metadata from JSON data."""
    references = []
    if "references" in metadata_data:
        for ref_data in metadata_data["references"]:
            references.append(_parse_reference(ref_data))

    return Metadata(
        title=metadata_data["name"],  # Schema uses "name" not "title"
        description=metadata_data.get("description"),
        authors=metadata_data.get("authors", []),
        created=metadata_data.get("created"),
        modified=metadata_data.get("modified"),
        version="1.0",  # Default version
        references=references,
        keywords=metadata_data.get("tags", []),  # Schema uses "tags" not "keywords"
        license=metadata_data.get("license"),
        # discretize() diagnostics (esm-spec RFC §12) and the reserved
        # downstream-catalog extension point. All four are carried VERBATIM;
        # for ``x_esd`` the schema makes that normative — "core tooling MUST NOT
        # assign meaning to them and MUST preserve them across parse -> emit".
        system_class=metadata_data.get("system_class"),
        dae_info=_opt_deepcopy(metadata_data.get("dae_info")),
        discretized_from=_opt_deepcopy(metadata_data.get("discretized_from")),
        x_esd=_opt_deepcopy(metadata_data.get("x_esd")),
    )


def _opt_deepcopy(value: Any) -> Any:
    """Deep-copy a passthrough JSON blob so the parsed document never aliases
    (and so can never mutate) the caller's dict. ``None`` passes through."""
    return None if value is None else copy.deepcopy(value)


def _parse_data_source_location(src_data: dict[str, Any]) -> DataSourceLocation:
    return DataSourceLocation(
        url_template=src_data["url_template"],
        mirrors=list(src_data.get("mirrors", [])),
    )


def _parse_data_source_temporal(tmp_data: dict[str, Any]) -> DataSourceTemporal:
    return DataSourceTemporal(
        start=tmp_data.get("start"),
        end=tmp_data.get("end"),
        file_period=tmp_data.get("file_period"),
        frequency=tmp_data.get("frequency"),
        records_per_file=tmp_data.get("records_per_file"),
        time_variable=tmp_data.get("time_variable"),
        records_per_sample=tmp_data.get("records_per_sample"),
    )


def _parse_data_source_determinism(det_data: dict[str, Any]) -> DataSourceDeterminism:
    """Parse a determinism block from JSON data (esm-spec §8.9.2)."""
    return DataSourceDeterminism(
        endian=det_data.get("endian"),
        float_format=det_data.get("float_format"),
        integer_width=det_data.get("integer_width"),
    )


def _parse_data_source(source_data: dict[str, Any]) -> DataSource:
    """Parse a ``data_sources`` entry from JSON data (esm-spec §8).

    A source declares no variables: from 1.0.0 the consuming PARAMETER carries
    the per-variable binding on its ``update.from``, and owns the units.
    """
    temporal = None
    if "temporal" in source_data:
        temporal = _parse_data_source_temporal(source_data["temporal"])

    determinism = None
    if "determinism" in source_data:
        determinism = _parse_data_source_determinism(source_data["determinism"])

    reference = None
    if "reference" in source_data:
        reference = _parse_reference(source_data["reference"])

    return DataSource(
        name="",  # Name comes from the key
        kind=DataSourceKind(source_data["kind"]),
        source=_parse_data_source_location(source_data["source"]),
        temporal=temporal,
        determinism=determinism,
        reference=reference,
        metadata=dict(source_data.get("metadata", {})),
        reader_options=source_data.get("reader_options"),
        select=source_data.get("select"),
        record_filter=source_data.get("record_filter"),
        extent=source_data.get("extent"),
    )


def _parse_registered_function(rf_data: dict[str, Any]) -> RegisteredFunction:
    """Parse a registered_functions entry from JSON data (esm-spec §9.2)."""
    from .esm_types import RegisteredFunction, RegisteredFunctionSignature

    sig_data = rf_data.get("signature", {})
    signature = RegisteredFunctionSignature(
        arg_count=sig_data.get("arg_count", 0),
        arg_types=sig_data.get("arg_types"),
        return_type=sig_data.get("return_type"),
    )

    references = []
    for ref_data in rf_data.get("references", []) or []:
        references.append(_parse_reference(ref_data))

    return RegisteredFunction(
        id=rf_data.get("id", ""),
        signature=signature,
        units=rf_data.get("units"),
        arg_units=rf_data.get("arg_units"),
        description=rf_data.get("description"),
        references=references,
        config=rf_data.get("config", {}) or {},
    )


def _parse_coupling_entry(coupling_data: dict[str, Any]) -> CouplingEntry:
    """Parse a coupling entry from JSON data."""
    # Get coupling type from schema. Map straight onto the CouplingType enum
    # (whose values ARE the schema type strings) so this can't drift when a new
    # coupling type is added — an unknown value raises a clear ParseError.
    schema_type = coupling_data["type"]
    try:
        coupling_type = CouplingType(schema_type)
    except ValueError as e:
        raise ParseError(f"Unknown coupling type: {schema_type}") from e

    description = coupling_data.get("description")

    # Create appropriate coupling entry based on type
    if coupling_type == CouplingType.OPERATOR_COMPOSE:
        return OperatorComposeCoupling(
            description=description,
            systems=coupling_data.get("systems", []),
            translate=coupling_data.get("translate", {}),
            lifting=coupling_data.get("lifting"),
            # Tri-state: an absent key stays ``None``, so "the author has not
            # said" stays distinguishable from an explicit ``false``
            # (esm-libraries-spec §4.7.1 step 5).
            #
            # An explicit JSON ``null`` decodes to ABSENT, not to ``False``.
            # The schema declares ``"type": "boolean"``, so a null only reaches
            # here in an unvalidated document -- and keying off presence alone
            # (``bool(None)`` is ``False``) would have made it the SILENT
            # opt-out, disarming the zero-merge refusal on exactly the
            # malformed input that most needs it. Absent is the strict state,
            # so failing safe means treating an unusable value as unsaid. The
            # other four bindings already decode null this way.
            require_match=(
                None
                if coupling_data.get("require_match") is None
                else bool(coupling_data["require_match"])
            ),
        )

    if coupling_type == CouplingType.COUPLE:
        # Parse connector if present
        connector = None
        if "connector" in coupling_data:
            connector_data = coupling_data["connector"]
            equations = []
            for eq_data in connector_data.get("equations", []):
                equation = ConnectorEquation(
                    from_var=eq_data["from"],
                    to_var=eq_data["to"],
                    transform=eq_data["transform"],
                    expression=_parse_expression(eq_data["expression"])
                    if "expression" in eq_data
                    else None,
                )
                equations.append(equation)
            connector = Connector(equations=equations)

        return CouplingCouple(
            description=description,
            systems=coupling_data.get("systems", []),
            connector=connector,
            lifting=coupling_data.get("lifting"),
        )

    if coupling_type == CouplingType.VARIABLE_MAP:
        # `transform` is EITHER one of the legacy enum strings OR an
        # ExpressionNode object (in-progress-0.8.0 widening). The expression
        # form computes the mapped value itself, so it admits no separate
        # `factor` scaling slot.
        transform_data = coupling_data.get("transform")
        if isinstance(transform_data, dict):
            if "factor" in coupling_data:
                raise ParseError(
                    "variable_map coupling: an expression 'transform' takes no "
                    "'factor' (the expression computes the mapped value itself)"
                )
            transform = _parse_expression(transform_data)
        else:
            transform = transform_data
        return VariableMapCoupling(
            description=description,
            from_var=coupling_data.get("from"),
            to_var=coupling_data.get("to"),
            transform=transform,
            factor=coupling_data.get("factor"),
            lifting=coupling_data.get("lifting"),
        )

    if coupling_type == CouplingType.COUPLING_IMPORT:
        # A `coupling_import` (esm-spec §10.10) carries only a `ref` to a
        # coupling-library file and a role->component `bind` map. Expansion is
        # deferred to flatten (earthsci_ast.coupling_imports); the source entry
        # is preserved here for round-trip.
        bind_raw = coupling_data.get("bind", {})
        bind = dict(bind_raw) if isinstance(bind_raw, dict) else {}
        return CouplingImport(
            description=description,
            ref=coupling_data.get("ref"),
            bind=bind,
        )

    if coupling_type == CouplingType.OPERATOR_APPLY:
        return OperatorApplyCoupling(
            description=description, operator=coupling_data.get("operator")
        )

    if coupling_type == CouplingType.CALLBACK:
        return CallbackCoupling(
            description=description,
            callback_id=coupling_data.get("callback_id"),
            config=coupling_data.get("config", {}),
        )

    if coupling_type == CouplingType.EVENT:
        # Parse conditions
        conditions = []
        if "conditions" in coupling_data:
            conditions = [_parse_expression(cond) for cond in coupling_data["conditions"]]

        # Parse trigger for discrete events
        trigger = None
        if "trigger" in coupling_data:
            trigger = _parse_discrete_event_trigger(coupling_data["trigger"])

        # Parse affects
        affects = []
        if "affects" in coupling_data:
            affects = [_parse_affect_equation(affect) for affect in coupling_data["affects"]]

        # Parse affect_neg
        affect_neg = []
        if "affect_neg" in coupling_data and coupling_data["affect_neg"] is not None:
            affect_neg = [_parse_affect(affect) for affect in coupling_data["affect_neg"]]

        return EventCoupling(
            description=description,
            event_type=coupling_data.get("event_type"),
            name=coupling_data.get("name"),
            conditions=conditions,
            trigger=trigger,
            affects=affects,
            affect_neg=affect_neg,
            root_find=coupling_data.get("root_find"),
            reinitialize=coupling_data.get("reinitialize"),
        )

    raise ParseError(f"Unknown coupling type: {coupling_type}")


def _parse_domain(domain_data: dict[str, Any]) -> Domain:
    """Parse domain configuration from JSON data."""
    domain = Domain()

    if "independent_variable" in domain_data:
        domain.independent_variable = domain_data["independent_variable"]

    # Precision / array backend (esm-schema $defs/Domain). Carried through
    # unchanged per esm-libraries-spec §4.7.5 step 4.
    if "element_type" in domain_data:
        domain.element_type = domain_data["element_type"]
    if "array_type" in domain_data:
        domain.array_type = domain_data["array_type"]

    # Parse temporal domain
    if "temporal" in domain_data:
        temporal_data = domain_data["temporal"]
        domain.temporal = TemporalDomain(
            start=temporal_data.get("start"),
            end=temporal_data.get("end"),
            reference_time=temporal_data.get("reference_time"),
        )

    # Initial conditions are no longer a domain-level concept (v0.8.0): they are
    # declared with `ic` op equations in the model (esm-spec §11.4).

    return domain


def _validate_domain(domain: Domain) -> None:
    """Validate domain configuration for consistency and semantic correctness."""
    errors = []

    # Validate temporal domain
    if domain.temporal and domain.temporal.start is not None and domain.temporal.end is not None:
        try:
            from datetime import datetime

            start_dt = datetime.fromisoformat(domain.temporal.start.replace("Z", "+00:00"))
            end_dt = datetime.fromisoformat(domain.temporal.end.replace("Z", "+00:00"))

            if start_dt >= end_dt:
                errors.append("Temporal domain: start time must be before end time")

            if domain.temporal.reference_time:
                ref_dt = datetime.fromisoformat(
                    domain.temporal.reference_time.replace("Z", "+00:00")
                )
                if ref_dt < start_dt or ref_dt > end_dt:
                    errors.append(
                        "Temporal domain: reference time must be within start and end times"
                    )
        except ValueError as e:
            errors.append(f"Temporal domain: invalid datetime format - {e}")

    if errors:
        raise ParseError(
            "Domain validation failed:\n" + "\n".join(f"  - {error}" for error in errors)
        )


def _parse_esm_data(data: dict[str, Any]) -> EsmFile:
    """Parse ESM data from validated JSON. Under
    :func:`~.sharing.sharing_expressions` a raw node that occurs in several
    expressions is one typed node in all of them."""
    token = _DOCUMENT_NODES.set({} if sharing_is_on() else None)
    try:
        return _parse_esm_document(data)
    finally:
        _DOCUMENT_NODES.reset(token)


def _parse_esm_document(data: dict[str, Any]) -> EsmFile:
    # Parse metadata
    metadata = _parse_metadata(data["metadata"])

    # Parse models
    models = {}
    if "models" in data:
        for model_name, model_data in data["models"].items():
            # A top-level model included by reference (schema top-level
            # `models` oneOf[Model, SubsystemRef]) is carried verbatim as a
            # {"ref": ...} dict and spliced later by resolve_model_refs —
            # mirroring how subsystem refs are carried in Model.subsystems.
            # Resolution is deferred because it needs base_path, which is not
            # available here.
            if isinstance(model_data, dict) and "ref" in model_data:
                models[model_name] = model_data
                continue
            model = _parse_model(model_data)
            model.name = model_name
            models[model_name] = model

    # Parse reaction systems
    reaction_systems = {}
    if "reaction_systems" in data:
        for rs_name, rs_data in data["reaction_systems"].items():
            # A top-level reaction system included by reference (a `ref` and no
            # `species`, esm-spec §4.7 "Two mount forms, one mechanism") is
            # carried verbatim, like a top-level model ref above, and spliced
            # by resolve_model_refs.
            if isinstance(rs_data, dict) and "ref" in rs_data and "species" not in rs_data:
                reaction_systems[rs_name] = rs_data
                continue
            rs = _parse_reaction_system(rs_data)
            rs.name = rs_name
            reaction_systems[rs_name] = rs

    # Parse the single shared domain if present (v0.8.0: one `domain` object,
    # not a map of named domains).
    domain = None
    if "domain" in data and data["domain"] is not None:
        domain = _parse_domain(data["domain"])
        _validate_domain(domain)

    # Parse the document-scoped index-set registry (RFC semiring-faq-unified-ir
    # §5.2). As of v0.8.0 this is a single, top-level registry shared by every
    # model — a sibling of ``models`` / ``domain`` — not a per-Model field.
    # Carried through verbatim as IndexSet dicts; the schema validates shape and
    # the aggregate evaluator resolves {"from": <name>} references.
    index_sets: dict[str, Any] = {}
    if "index_sets" in data and data["index_sets"] is not None:
        index_sets = dict(data["index_sets"])

    # Parse the document-scoped coordinate registry (RFC streaming-output-sinks
    # §8) — a peer of ``index_sets``, carried verbatim. Purely additive: the core
    # spec attaches no behaviour to it beyond preservation, so a document without
    # one emits exactly as before.
    coordinates: dict[str, Any] = {}
    if "coordinates" in data and data["coordinates"] is not None:
        coordinates = copy.deepcopy(dict(data["coordinates"]))

    # Parse the document-scoped solver hints (esm-spec §2.2) — advisory
    # numerics the document knows about itself. Typed rather than carried as a
    # raw dict because `solve` READS it (§2.2.2 resolution order); `None` when
    # the document declares none, which is NOT a synonym for any default.
    solver: Solver | None = None
    if isinstance(data.get("solver"), dict):
        _s = data["solver"]
        _candidate = Solver(
            stiffness=_s.get("stiffness"),
            abstol=_s.get("abstol"),
            reltol=_s.get("reltol"),
            splitting=_s.get("splitting"),
            external=_s.get("external"),
            time_span=(
                SolverTimeSpan(start=_s["time_span"].get("start"), end=_s["time_span"].get("end"))
                if isinstance(_s.get("time_span"), dict)
                else None
            ),
        )
        # §2.2: an EMPTY block normalizes to absence at load. `{}` is legal and
        # means what omitting the block means, so the typed document never holds
        # a block with nothing set — which is what keeps the five bindings from
        # disagreeing about whether `{}` survives `parse -> emit`.
        if _candidate != Solver():
            solver = _candidate

    # Parse the document-scoped data-source ingest registry (esm-spec §8).
    data_sources: dict[str, DataSource] = {}
    if "data_sources" in data:
        for source_name, source_data in data["data_sources"].items():
            source = _parse_data_source(source_data)
            source.name = source_name
            data_sources[source_name] = source

    # A top-level `operators` block is the definition payload of an operator
    # library (esm-spec §9.6.12, §9.7.1), captured verbatim by the load as
    # ``EsmFile.expression_templates`` — never the pre-0.3.0 runtime-operator
    # registry, which no loaded document can carry.
    operators: list[Operator] = []

    # Parse registered_functions (esm-spec §9.2 — DEPRECATED in v0.3.0)
    registered_functions = {}
    if "registered_functions" in data:
        for rf_name, rf_data in data["registered_functions"].items():
            registered_functions[rf_name] = _parse_registered_function(rf_data)

    # Parse top-level enums block (esm-spec §9.3). Values are ANY integer --
    # negative, zero or positive: an enum member is a categorical code, not a
    # 1-based position (CONFORMANCE_SPEC, "An `enums` Member Is a Code, Not
    # a Position"). Unique-within-enum (`enum_duplicate_value`) is enforced
    # here, since a JSON Schema cannot express it.
    enums: dict[str, dict[str, int]] = {}
    if "enums" in data and data["enums"] is not None:
        from .enums import check_enum_block

        check_enum_block(data["enums"])
        for enum_name, mapping in data["enums"].items():
            if not isinstance(mapping, dict):
                raise ParseError(
                    f"enums/{enum_name}: must be an object mapping symbol names "
                    f"to integers (esm-spec §9.3)"
                )
            decoded: dict[str, int] = {}
            for sym, val in mapping.items():
                if not isinstance(val, int) or isinstance(val, bool):
                    raise ParseError(
                        f"enums/{enum_name}/{sym}: value must be an integer (got {val!r})"
                    )
                decoded[sym] = val
            enums[enum_name] = decoded

    # Parse coupling entries
    coupling = []
    if "coupling" in data:
        for coupling_data in data["coupling"]:
            coupling.append(_parse_coupling_entry(coupling_data))

    # EsmFile.events is a flat aggregation of the component-owned events (the
    # SAME objects as model/rs .discrete_events/.continuous_events, so
    # ownership is preserved for serialization while flat consumers —
    # flatten, validation, simulation — keep their simple iteration).
    events = []
    for component in list(models.values()) + list(reaction_systems.values()):
        if isinstance(component, dict):
            # Unresolved {"ref": ...} entry; resolve_model_refs adds its
            # events once the mount resolves (_reaggregate_component_events).
            continue
        events.extend(component.discrete_events)
        events.extend(component.continuous_events)

    return EsmFile(
        version=data["esm"],
        metadata=metadata,
        models=models,
        reaction_systems=reaction_systems,
        events=events,
        data_sources=data_sources,
        operators=operators,
        registered_functions=registered_functions,
        enums=enums,
        coupling=coupling,
        domain=domain,
        index_sets=index_sets,
        coordinates=coordinates,
        solver=solver,
    )


def _is_url(ref: str) -> bool:
    return ref.startswith(("http://", "https://"))


def _ref_location(ref: str, base_path: str) -> str:
    """Where a §4.7 ``ref`` points, from the directory ``base_path`` of the
    document that wrote it: a URL as-is; a relative ref inside a document loaded
    from a URL joined onto that URL directory by RFC 3986 §5.2 (esm-spec §4.7
    "URL (remote) references"); otherwise the ``normpath``-joined local path.
    Also the canonical key the circular-reference guards compare. A
    standard-library ref (``esm:std/<file>.esm``) is the absolute path of its
    bundled file, never a URL join, whatever ``base_path`` is."""
    ref = expand_ref_env(ref, str(base_path))
    if _is_url(ref):
        return ref
    base = str(base_path)
    if _is_url(base) and not os.path.isabs(ref):
        from ._data_source_urls import _join_url_directory

        return _join_url_directory(base, ref)
    return os.path.normpath(os.path.join(base, ref))


def _ref_directory(location: str) -> str:
    """The directory anchoring the nested refs of the document at
    ``location`` (a :func:`_ref_location` result)."""
    if _is_url(location):
        return location.rsplit("/", 1)[0]
    return os.path.dirname(location)


def _fetch_ref_content(ref: str, base_path: str) -> str:
    """Fetch content from a subsystem ref (URL or file path).

    Args:
        ref: The reference string (URL or relative file path)
        base_path: The base directory for resolving relative paths

    Returns:
        The file content as a string

    Raises:
        SubsystemRefError: If the reference cannot be fetched or read
    """
    import urllib.error

    ref = expand_ref_env(ref, base_path)  # esm-spec §4.7 ${VAR} / esm:std expansion
    # Delegate the URL-vs-local read to the shared json_walk primitive, keeping
    # this loader's own policy: normpath+exists resolution (matches dirs), the
    # platform-default open encoding, only the urllib error classes wrapped, and
    # SubsystemRefError (no diagnostic code) messages. The resolved path is
    # unused here — the caller (`_load_ref_data`) derives its own base.
    text, _ = read_ref_text(
        _ref_location(ref, base_path),
        base_path,
        resolve_path=lambda _base, location: location,
        path_exists=os.path.exists,
        encoding=None,
        url_error_types=(urllib.error.URLError, urllib.error.HTTPError),
        on_url_error=lambda r, e: SubsystemRefError(
            f"Failed to fetch subsystem ref URL '{r}': {e}"
        ),
        on_missing=lambda _r, p: SubsystemRefError(
            f"Subsystem ref file not found: '{p}' (resolved from '{ref}' relative to '{base_path}')"
        ),
    )
    return text


def _subsystem_ref_bindings(sub_value: dict[str, Any], where: str) -> dict[str, Any]:
    """Extract the optional metaparameter ``bindings`` of a §4.7 subsystem
    ref (esm-spec §9.7.6 binding site 3). A value may be a *metaparameter
    expression* — an integer literal, a name in the MOUNTING document's
    metaparameter scope, or a ``{op: +|-|*|/, args}`` tree over the same (e.g.
    ``NTGT = NX*NY``). Values are returned UNFOLDED; :func:`_load_ref_data` folds
    them against the mounting document's closed environment before closing the
    referenced document's metaparameters."""
    from .template_imports import require_meta_expr

    bindings: dict[str, Any] = {}
    raw = sub_value.get("bindings")
    if isinstance(raw, dict):
        for bk, bv in raw.items():
            bindings[str(bk)] = require_meta_expr(bv, f"{where}: binding '{bk}'")
    return bindings


def _subsystem_ref_injected_imports(sub_value: dict[str, Any]) -> list[Any]:
    """The optional ``expression_template_imports`` of a §4.7 subsystem-ref edge
    (esm-spec §9.7.10 form A): raw §9.7.2 import entries the mounting document
    injects into the REFERENCED component's own template scope. Returned as a
    list of raw dicts (empty when absent); schema-validated as an array of
    TemplateImport before this runs."""
    raw = sub_value.get("operator_imports")
    if isinstance(raw, list):
        return list(raw)
    return []


def _absolutize_injected_imports(
    injected_imports: list[Any] | None,
    mount_base: str,
) -> list[Any]:
    """Rewrite each §9.7.10 form-A injected import entry's relative ``ref`` to an
    absolute path anchored at the MOUNTING document's directory (``mount_base``).

    The ref edge's ``expression_template_imports`` are authored relative to the
    document that CARRIES the edge (the assembler), but they are folded into the
    REFERENCED component's own scope and then resolved relative to THAT
    component's directory (``new_base``). Without this rewrite an injected rule
    ``../earthscidiscretizations/...`` would resolve under the leaf's directory
    (``…/earthscimodels/components/…/earthscidiscretizations/…``) and 404.
    Absolutizing here — mirroring the Julia reference, which absolutizes the edge
    imports against the assembler dir before splicing — makes each injected
    library resolve from the assembler regardless of where the leaf lives;
    absolute refs bypass the per-component ``base_dir`` in ``_load_import_raw``.
    URLs and already-absolute refs pass through unchanged, and every other field
    on the entry (``bindings`` / ``only`` / ``as``) is preserved.

    A ``${VAR}`` token is expanded (esm-spec §4.7) BEFORE the absolute-vs-relative
    test and written back expanded, as the Julia reference does in
    ``_absolutize_nested_refs!``. Classifying first would anchor an expanded
    ABSOLUTE ref at ``mount_base`` as though it were relative — the
    ``${ESD_ROOT}/…`` sibling-library form is exactly that case."""
    if not injected_imports:
        return []
    out: list[Any] = []
    for entry in injected_imports:
        e = copy.deepcopy(entry)
        if isinstance(e, dict):
            ref = e.get("ref")
            if isinstance(ref, str) and ref:
                ref = expand_ref_env(ref, mount_base)
                if not ref.startswith(("http://", "https://")) and not os.path.isabs(ref):
                    ref = os.path.abspath(os.path.join(mount_base, ref))
                e["ref"] = ref
        out.append(e)
    return out


#: The ``index_set_rename`` maps of the mount edges whose documents are still
#: resolving, innermost first. A rename rewrites the whole resolved document,
#: nested content included (esm-spec §4.7 "Mount-edge index-set renaming",
#: "Reach"), and this binding renames a document before its own mounts resolve,
#: so each document those mounts bring in follows the same maps.
_ENCLOSING_RENAMES: contextvars.ContextVar[tuple[dict[str, str], ...]] = contextvars.ContextVar(
    "_ENCLOSING_RENAMES", default=()
)


@contextlib.contextmanager
def _below_edge(edge: dict[str, Any]) -> Iterator[None]:
    """Resolve what the document mounted by ``edge`` mounts itself. A lifting
    edge renames after that (:func:`_apply_edge_lift`), so nothing it encloses
    is renamed on the way in."""
    renames: tuple[dict[str, str], ...] = ()
    if LIFT_OVER_KEY not in edge:
        renames = (edge.get("index_set_rename") or {}, *_ENCLOSING_RENAMES.get())
    token = _ENCLOSING_RENAMES.set(renames)
    try:
        yield
    finally:
        _ENCLOSING_RENAMES.reset(token)


@dataclass(frozen=True)
class _Received:
    """What the component being mounted receives from the coupling of the
    documents that mount it (esm-spec §10.4). ``transforms`` holds each
    expression transform as ``(path, entry)``: the raw coupling entry, and its
    ``to`` below the component. ``library`` says a ``coupling_import`` binds the
    component, so a transform not known yet may ask for any of its
    definitions. ``reads`` holds the transforms an enclosing component receives:
    it resolves them, against a registry this component's definitions join."""

    transforms: tuple[tuple[str, dict[str, Any]], ...] = ()
    library: bool = False
    reads: tuple[Any, ...] = ()

    @classmethod
    def by_component(cls, document: dict[str, Any]) -> dict[str, _Received]:
        """What each top-level component of ``document`` receives from its
        ``coupling``."""
        from .lower_expression_templates import _variable_map_transforms, library_bound_components

        transforms: dict[str, list[tuple[str, dict[str, Any]]]] = {}
        for _idx, entry, name in _variable_map_transforms(document):
            transforms.setdefault(name, []).append((entry["to"][len(name) :], entry))
        bound = library_bound_components(document)
        return {
            name: cls(tuple(transforms.get(name, ())), name in bound)
            for name in transforms.keys() | bound
        }

    def expressions(self) -> tuple[Any, ...]:
        """Every transform that may read the component's definitions."""
        return (*self.reads, *(entry["transform"] for _path, entry in self.transforms))

    def below(self, name: str) -> _Received:
        """What the component's subsystem ``name`` receives."""
        prefix = f".{name}"
        own = tuple(
            (path[len(prefix) :], entry)
            for path, entry in self.transforms
            if path.startswith(prefix + ".")
        )
        return _Received(own, self.library, self.expressions())

    def lower(self, document: dict[str, Any], name: str) -> dict[str, Any]:
        """``document`` lowered with these transforms as entries its component
        ``name`` receives, each left as that lowering wrote it. The document's
        own coupling is not its component's to resolve."""
        from .lower_expression_templates import _lower_expression_templates_kept

        coupling = [
            {"type": "variable_map", "to": name + path, "transform": entry["transform"]}
            for path, entry in self.transforms
        ]
        lowered = _lower_expression_templates_kept({**document, "coupling": coupling})
        for (_path, entry), resolved in zip(self.transforms, lowered.pop("coupling")):
            entry["transform"] = resolved["transform"]
        if "coupling" in document:
            lowered["coupling"] = document["coupling"]
        return lowered


#: What the component whose mounts are resolving receives.
_RECEIVED: contextvars.ContextVar[_Received] = contextvars.ContextVar(
    "_RECEIVED", default=_Received()
)


@contextlib.contextmanager
def _receiving(received: _Received | None) -> Iterator[None]:
    token = _RECEIVED.set(received or _Received())
    try:
        yield
    finally:
        _RECEIVED.reset(token)


def _load_ref_data(
    ref_str: str,
    base_path: str,
    bindings: dict[str, Any],
    kind: str,
    injected_imports: list[Any] | None = None,
    loader_metaparameters: dict[str, int] | None = None,
    parent_metaparameters: dict[str, int] | None = None,
    edge: dict[str, Any] | None = None,
    rename_where: str = "mount edge",
    forwarded: dict[str, int] | None = None,
    mount_pointer: str | None = None,
) -> tuple:
    """Fetch, gate, schema-validate, §9.7-resolve, and template-lower a
    referenced ESM document (esm-spec §4.7 / §9.7.6 binding site 3).

    Returns ``(ref_data, new_base, leaf_env, forward, templates)`` where
    ``ref_data`` is the resolved, lowered raw dict (ready for
    ``_parse_esm_data``), ``new_base`` the directory anchoring the referenced
    file's own nested refs, ``leaf_env`` the leaf's closed metaparameter
    environment, ``forward`` the forwarded edge bindings its OWN mount edges
    receive (see below), and ``templates`` the leaf's reference-preserving
    form (:class:`_LeafTemplates`, see :func:`_mounted_template_form`). A ref that
    targets a template-library file is rejected with the stable
    ``subsystem_ref_is_template_library`` diagnostic (esm-spec §9.7.1): the
    two reference mechanisms are disjoint.

    ``injected_imports`` are the §4.7 ref edge's
    ``expression_template_imports`` (esm-spec §9.7.10 form A): they are
    appended to the referenced document's single component's own scope BEFORE
    resolution, so the §9.6.3 fixpoint lowers its rewrite-targets at the mount
    under the assembler-chosen discretization. Their relative refs are
    absolutized against ``base_path`` (the MOUNTING document's dir) first — they
    are authored relative to the assembler that carries the edge, not the leaf
    they land in.

    ``loader_metaparameters`` are the ``metaparameters`` passed to
    :func:`load_path` / :func:`load_string` / :func:`load_document` (esm-spec
    §9.7.6 binding site 4). Those the referenced document DECLARES are propagated
    into its close so a leaf mounted with no explicit edge ``bindings`` still
    resolves under the loader's grid (e.g. NX/NY), matching the Julia/Rust
    single-root-resolve semantics; explicit edge ``bindings`` (site 3) win over
    them, and names the leaf does not declare are dropped (never forwarded, so
    they cannot raise ``template_import_unknown_name`` against the leaf).

    ``forwarded`` are edge bindings forwarded from an edge ABOVE this one
    (esm-spec §4.7 "Bindings reach through an assembly"). The leaf sees them as
    it sees the loader-API bindings (filtered to the names it declares, a
    forwarded binding winning over a loader-API one, its own edge ``bindings``
    winning over both), but unlike the loader-API bindings, which reach every
    depth (§9.7.6 site 4) and travel down separately, a forwarded binding stops
    at the first document on each mount path that declares the name. See
    :func:`_forward_edge_bindings` for what ``forward`` carries.

    ``mount_pointer``, given by a mount edge of either form, is that edge's JSON
    Pointer: a leaf file that cannot be found, fetched or parsed as JSON is
    then ``unresolved_subsystem_ref`` there. Without it those failures stay
    codeless for the caller to label.
    """
    from .lower_expression_templates import (
        ExpressionTemplateError,
        _lower_expression_templates_kept,
        expand_document,
        marking_template_origins,
    )
    from .template_imports import (
        _is_template_library_doc,
        apply_scope_injections,
        resolve_template_machinery,
    )

    ref_str = expand_ref_env(ref_str, base_path)  # esm-spec §4.7 ${VAR} / esm:std expansion
    if mount_pointer is None:
        ref_data = decode_document(_fetch_ref_content(ref_str, base_path), ref_str)
    else:
        # A leaf file that cannot be found, fetched or parsed is a failure of
        # THIS edge, so it carries the edge's code and pointer. Everything
        # raised further down (the leaf's schema, its own mounts) keeps its own.
        try:
            ref_data = decode_document(_fetch_ref_content(ref_str, base_path), ref_str)
        except SubsystemRefError as exc:
            exc.code = exc.code or UNRESOLVED_SUBSYSTEM_REF
            exc.path = exc.path or mount_pointer
            raise
        except ParseError as exc:
            # A source document's reader refused it (esm-spec §1.2.1).
            if getattr(exc, "code", None) == REMOVED_OP:
                raise
            raise SubsystemRefError(
                f"{kind} ref '{ref_str}' did not parse: {exc}",
                code=UNRESOLVED_SUBSYSTEM_REF,
                path=mount_pointer,
            ) from exc
        except json.JSONDecodeError as exc:
            raise SubsystemRefError(
                f"{kind} ref '{ref_str}' did not parse as JSON: {exc}",
                code=UNRESOLVED_SUBSYSTEM_REF,
                path=mount_pointer,
            ) from exc
    # A REFERENCED document is a document: same wire boundary as the root
    # (docs/content/rfcs/faq-node-rename.md §5.2). Without this a removed op in
    # a child would survive a `{ref}` all the way into `emit`.
    ref_data = _at_wire_boundary(ref_data, copy_input=False)

    # Determine the new base_path for nested refs (and template imports): a
    # relative ref inside a URL-loaded document joined onto its URL directory.
    new_base = _ref_directory(_ref_location(ref_str, base_path))

    # Each file is held to its OWN declared `esm` (esm-spec §4.7), so a mounted
    # leaf runs the same file-level version gates as the root.
    _reject_file_version_gates(ref_data)

    # A §4.7 subsystem ref MUST NOT target a template-library file — the two
    # reference mechanisms are disjoint (esm-spec §9.7.1).
    if _is_template_library_doc(ref_data):
        raise ExpressionTemplateError(
            SUBSYSTEM_REF_IS_OPERATOR_LIBRARY,
            f"Subsystem ref '{ref_str}' targets a template-library file; "
            "libraries are imported via operator_imports "
            "(esm-spec §9.7.1)",
        )

    # A §4.7 subsystem ref MUST NOT target a coupling-library file either —
    # a coupling library is imported via a coupling_import coupling entry, not
    # mounted as a subsystem (esm-spec §10.9).
    from .coupling_imports import is_coupling_library_doc

    if is_coupling_library_doc(ref_data):
        raise ExpressionTemplateError(
            SUBSYSTEM_REF_IS_COUPLING_LIBRARY,
            f"Subsystem ref '{ref_str}' targets a coupling-library file; "
            "libraries are imported via a coupling_import coupling entry "
            "(esm-spec §10.9)",
        )

    # Validate the referenced file against the schema.
    try:
        require_valid(ref_data)
    except jsonschema.ValidationError as e:
        _check_lift_edge_schema(ref_data)
        raise SubsystemRefError(
            f"Schema validation failed for {kind} ref '{ref_str}': {e.message}"
        ) from e

    # esm-spec §9.7.10 form A: fold the ref edge's injected imports into the
    # referenced document's single component's own `expression_template_imports`
    # before resolution (returns None when there is nothing to inject, keeping
    # the fast path). The injected refs are absolutized against the MOUNTING
    # document's dir (`base_path`) first, so they resolve from the assembler that
    # authored them rather than from the leaf they are folded into.
    injected_abs = _absolutize_injected_imports(injected_imports, base_path)
    injected_root = apply_scope_injections(ref_data, injected_abs)
    if injected_root is not None:
        ref_data = injected_root

    # Close the referenced document's metaparameters (esm-spec §9.7.6): explicit
    # edge `bindings` (site 3) take precedence, backfilled by the loader-API
    # bindings (site 4) for names the leaf declares — so a leaf mounted with no
    # edge bindings still inherits the loader's grid instead of falling to its
    # own defaults. Names the leaf does not declare are never forwarded.
    leaf_decls = set((ref_data.get("metaparameters") or {}).keys())
    effective_bindings: dict[str, int] = {
        k: v
        for k, v in {**(loader_metaparameters or {}), **(forwarded or {})}.items()
        if k in leaf_decls
    }
    # Fold each edge binding VALUE (a metaparameter expression, esm-spec §9.7.6)
    # to a concrete integer against the MOUNTING document's closed metaparameter
    # environment. A subsystem ref is resolved as a complete document and folded
    # to concrete integers at the mount, so — unlike an import edge — its binding
    # values cannot be carried symbolically; they fold here against the parent's
    # already-closed metaparameters (the parent closes before its refs resolve).
    from .template_imports import eval_meta_expr

    for bk, bv in (bindings or {}).items():
        effective_bindings[bk] = eval_meta_expr(
            bv, parent_metaparameters or {}, f"mount of '{ref_str}', binding '{bk}'"
        )

    # The leaf's CLOSED metaparameter environment: its own declared integer
    # defaults, overlaid with the effective edge bindings that close it (§9.7.6
    # site 3 — an explicit edge binding wins over the leaf's own default), for
    # the names the leaf DECLARES. Captured HERE, before resolution consumes the
    # `metaparameters` block. It is the environment everything this leaf's OWN
    # mounts contribute folds against (esm-spec §4.7 "Which environment a
    # contribution folds against"), and it leaves this function because those
    # mounts resolve in the caller.
    leaf_env: dict[str, int] = {}
    for _mn, _md in (ref_data.get("metaparameters") or {}).items():
        if (
            isinstance(_md, dict)
            and isinstance(_md.get("default"), int)
            and not isinstance(_md.get("default"), bool)
        ):
            leaf_env[str(_mn)] = _md["default"]
    for _bk, _bv in effective_bindings.items():
        if _bk in leaf_decls:
            leaf_env[_bk] = _bv

    # Resolve the referenced document's §9.7 machinery under the effective
    # metaparameter close, then run the §9.6.3 rewrite fixpoint so the inlined
    # component carries only normal Expression ASTs (Option A round-trip).
    # `mounted_leaf=True`: this IS a §4.7 mount edge. The leaf resolves in its
    # own scope, but its `index_sets` then merge into the MOUNTING document's
    # registry and close there, so an axis sized by a name only the assembler
    # declares stays symbolic rather than failing here (§9.7.6 site 5).
    # `mount_declared` covers the leaf's OWN nested mounts, so the widening
    # composes down the reference DAG.
    forward, mount_declared = _forward_edge_bindings(
        ref_data, new_base, leaf_decls, bindings, effective_bindings, forwarded
    )

    resolved = resolve_template_machinery(
        ref_data,
        new_base,
        metaparameters=effective_bindings,
        mount_declared=mount_declared,
        mounted_leaf=True,
    )
    if resolved is not None:
        ref_data = resolved

    enclosing = _ENCLOSING_RENAMES.get()
    lifting = edge is not None and LIFT_OVER_KEY in edge

    def finish(doc: dict[str, Any]) -> dict[str, Any]:
        # esm-spec §9.3: the referenced document's `enum` ops resolve against
        # ITS OWN `enums` block, here, while that block is still at hand. The
        # mounting document's block is a different one and `enums` do not merge
        # across a mount, so an importer declaring an enum of the same name
        # cannot change what the leaf computes. The leaf's own nested mounts
        # resolve after this returns, each lowered at its own edge.
        from .enums import EnumLoweringError, lower_mounted_document_enums

        try:
            doc = lower_mounted_document_enums(doc)
        except EnumLoweringError as e:
            raise ExpressionTemplateError(
                e.code,
                f"{kind} ref '{ref_str}': {e.message} — an `enum` op in a mounted file "
                "resolves against that file's own `enums` block (esm-spec §9.3)",
            ) from e

        # esm-spec §4.7 "Mount-edge index-set renaming", pipeline step 2. The
        # referenced document has now resolved in its OWN scope — its imports,
        # this edge's `bindings` and injection, its metaparameter close and
        # fold, the §9.6.3 fixpoint — so its `index_sets` are the
        # post-resolution vocabulary the edge's `index_set_rename` speaks.
        # Its own mounts resolve after this and follow the same map
        # (`_below_edge`). Absent or empty => identity. A lifting edge renames
        # once those mounts have merged instead (`_apply_edge_lift`).
        if not lifting:

            def nested_edge(axis: str) -> list[NestedAxisEdge] | None:
                return _find_nested_axis_edge(
                    doc,
                    axis,
                    new_base,
                    _ref_location(ref_str, base_path),
                    api_meta=loader_metaparameters,
                    forwarded=forward,
                    env=_child_fold_env(parent_metaparameters, leaf_env),
                )

            _apply_edge_renames(doc, edge or {}, enclosing, rename_where, nested_edge)
        return doc

    # Option B (esm-spec §9.6.4): the §9.6.3 fixpoint lowers the leaf in its
    # own file and its references survive. The leaf keeps them, and each of its
    # components keeps its match-less definitions, which join the mounting
    # component's registry (esm-spec §9.6.4 rule 1): `templates` carries that
    # reference-preserving form to the mount (`_mounted_template_form`). The
    # mounted component also feeds this binding's typed IR via
    # `_parse_esm_data`, which is the Expand image (RFC §7.7) as at the root:
    # `expand_document` substitutes each body into the leaf's own expressions,
    # so a body's free names read the leaf's own names, as they do in the
    # mounting document (plain substitution).
    lowered = _lower_expression_templates_kept(ref_data)
    templates = _LeafTemplates(ref_data, lowered, finish)
    with marking_template_origins():
        ref_data = expand_document(lowered)
    ref_data = finish(ref_data)

    return ref_data, new_base, leaf_env, forward, templates


# ---------------------------------------------------------------------------
# A mounted leaf's reference-preserving form (esm-spec §9.6.4 rule 1)
# ---------------------------------------------------------------------------
#
# This binding's typed IR is the Expand image (RFC §7.7), so a mounted leaf's
# typed component carries no reference. Its registry still joins the mounting
# top-level component's (`EsmFile.component_templates`, which flatten merges):
# the leaf keeps its references and each component its match-less definitions,
# and the mounting document lowers them in with its own (`lower_expression_
# templates` hoists every subsystem block into its top-level component). That
# reference-preserving form is computed here, bottom up along the mount tree,
# and travels on the typed component until the mounting document consumes it.

#: The attribute a typed mounted component carries its reference-preserving
#: form under, until the mounting document splices it in. A leaf with no
#: template machinery whose own mounts carry none either carries a
#: :class:`_DeferredForm` instead: its form matters only to a mounting document
#: that has template machinery (a `match` rule there fires on its content).
_MOUNTED_FORM_ATTR = "_esa_mounted_template_form"


@dataclass
class _DeferredForm:
    """A mounted form not computed yet; :func:`_take_mounted_form` computes it
    when a mounting document splices it in."""

    compute: Callable[[], dict[str, Any] | None]


@dataclass
class _LeafTemplates:
    """What a mount edge keeps of the leaf for its reference-preserving form:
    the leaf document as it stood just before the §9.6.3 fixpoint (``pre``),
    that document lowered on its own (``lowered``), and the edge's remaining
    steps (``finish``: the leaf's own ``enum`` lowering and the edge's
    ``index_set_rename``)."""

    pre: dict[str, Any]
    lowered: dict[str, Any]
    finish: Callable[[dict[str, Any]], dict[str, Any]]


def _is_ref_entry(v: Any) -> bool:
    return isinstance(v, dict) and "ref" in v


def _take_mounted_form(component: Any) -> dict[str, Any] | None:
    state = getattr(component, "__dict__", None)
    form = state.pop(_MOUNTED_FORM_ATTR, None) if isinstance(state, dict) else None
    return form.compute() if isinstance(form, _DeferredForm) else form


def _splice_subsystem_forms(raw: dict[str, Any], typed: Any) -> bool:
    subs = raw.get("subsystems")
    tsubs = getattr(typed, "subsystems", None)
    if not isinstance(subs, dict) or not isinstance(tsubs, dict):
        return False
    spliced = False
    for k, v in list(subs.items()):
        t = tsubs.get(k)
        if t is None:
            continue
        if _is_ref_entry(v):
            form = _take_mounted_form(t)
            if form is not None:
                subs[k] = form
                spliced = True
        elif isinstance(v, dict):
            spliced = _splice_subsystem_forms(v, t) or spliced
    return spliced


def _splice_mounted_forms(doc: dict[str, Any], typed_file: Any) -> bool:
    """Replace, in the raw document ``doc``, each ``{ref}`` mount (top-level or
    subsystem, at any depth) whose resolved typed component in ``typed_file``
    carries a reference-preserving form (:func:`_mounted_template_form`) by
    that form, consuming it. Returns whether anything was spliced."""
    spliced = False
    for section in ("models", "reaction_systems"):
        comps = doc.get(section)
        typed = getattr(typed_file, section, None)
        if not isinstance(comps, dict) or not isinstance(typed, dict):
            continue
        for name, entry in list(comps.items()):
            t = typed.get(name)
            if t is None:
                continue
            if _is_ref_entry(entry):
                form = _take_mounted_form(t)
                if form is not None:
                    comps[name] = form
                    spliced = True
            elif isinstance(entry, dict):
                spliced = _splice_subsystem_forms(entry, t) or spliced
    return spliced


def _attach_mounted_template_form(templates: _LeafTemplates, parsed: Any, component: Any) -> None:
    """Compute the reference-preserving form of the mounted ``component``
    (resolved from the leaf ``parsed``, its own mounts included) and keep it on
    the component for the mounting document (:func:`_splice_mounted_forms`).

    The form is the leaf's component as the leaf's own lowering leaves it
    (esm-spec §9.6.4 rule 1): the leaf's own mounts spliced in as their forms
    first, so their blocks join the leaf's registry in the same merge as the
    leaf's authored ones (mirroring the Julia edge, which inlines a leaf's
    mounts before its fixpoint); then the fixpoint (`lower_expression_
    templates`, references kept); then each component keeps only its
    match-less definitions, and none when no reference reads them
    (`mounted_registries`); then the edge's remaining steps. A leaf with no
    template machinery keeps its content as its form too: a `match` rule of a
    component that mounts it fires on that content (esm-spec §9.6.3), so the
    mounting document's fixpoint must see it. When neither the leaf nor any of
    its mounts has template machinery, that form is deferred
    (:class:`_DeferredForm`) and computed only if a mounting document splices
    it in.

    The leaf's own `match` rules fire on its mounts' content in the same
    fixpoint, so when the leaf's component declares one, its mounted subsystems'
    typed expressions are taken again from that fixpoint
    (:func:`_graft_mounted_rewrites`).

    The rules of the leaf's component rewrite the coupling transforms it receives
    in that fixpoint too, and the definitions a transform
    reads are kept (esm-spec §10.4, :data:`_RECEIVED`)."""
    from .lower_expression_templates import (
        _has_template_machinery,
        _lower_expression_templates_kept,
        expand_document,
        marking_template_origins,
        mounted_registries,
    )

    section = key = None
    for sec in ("models", "reaction_systems"):
        for k, v in (getattr(parsed, sec, None) or {}).items():
            if v is component:
                section, key = sec, k
                break
        if section is not None:
            break
    if section is None:
        return

    received = _RECEIVED.get()

    def compute() -> dict[str, Any] | None:
        doc = copy.deepcopy(templates.pre)
        spliced = _splice_mounted_forms(doc, parsed)
        if received.transforms and _has_template_machinery(doc):
            lowered = received.lower(doc, key)
        elif spliced:
            lowered = _lower_expression_templates_kept(doc)
        elif _has_template_machinery(templates.pre):
            lowered = copy.deepcopy(templates.lowered)
        else:
            lowered = doc
        if spliced:
            pre_comp = (templates.pre.get(section) or {}).get(key)
            if _declares_definition(pre_comp):
                with marking_template_origins():
                    expanded = templates.finish(expand_document(lowered))
                _graft_mounted_rewrites(pre_comp, (expanded.get(section) or {}).get(key), component)
        lowered = templates.finish(
            mounted_registries(lowered, received.expressions(), received.library)
        )
        form = (lowered.get(section) or {}).get(key)
        return form if isinstance(form, dict) else None

    if _has_template_machinery(templates.pre) or _any_mounted_form(parsed, computed_only=True):
        form = compute()
        if form is not None:
            setattr(component, _MOUNTED_FORM_ATTR, form)
    else:
        setattr(component, _MOUNTED_FORM_ATTR, _DeferredForm(compute))


def _apply_edge_renames(
    doc: dict[str, Any],
    edge: dict[str, Any],
    enclosing: tuple[dict[str, str], ...],
    where: str,
    nested_edge: Callable[[str], list[NestedAxisEdge] | None] = lambda _axis: None,
) -> None:
    """Apply ``edge``'s own ``index_set_rename`` to the document it mounts, then
    the maps of the edges around it. ``nested_edge`` serves the diagnostic of
    :func:`~earthsci_ast.template_imports.apply_mount_index_set_rename`."""
    from .template_imports import apply_mount_index_set_rename, rename_index_sets

    apply_mount_index_set_rename(doc, edge.get("index_set_rename"), where, nested_edge)
    for renames in enclosing:
        rename_index_sets(doc, renames, where)


#: Set while :func:`_find_nested_axis_edge` resolves a document, so a refusal
#: met on the way does not start another search.
_SEARCHING_NESTED_AXIS: contextvars.ContextVar[bool] = contextvars.ContextVar(
    "_SEARCHING_NESTED_AXIS", default=False
)


def _find_nested_axis_edge(
    doc: dict[str, Any],
    axis: str,
    base_path: str,
    location: str,
    *,
    api_meta: dict[str, int] | None,
    forwarded: dict[str, int] | None,
    env: dict[str, int],
) -> list[NestedAxisEdge] | None:
    """The mount edge nested inside the mounted document ``doc`` (read from
    ``location``) that contributes ``axis`` to it, or ``None``.

    Only for the diagnostic that refuses to rename ``axis`` at the outer edge.
    This binding renames a document before its own mounts resolve, so it
    resolves them here, on a copy, to see what they contribute. When they do not
    resolve there is nothing to point to, and the refusal stands on its own."""
    if _SEARCHING_NESTED_AXIS.get():
        return None
    searching = _SEARCHING_NESTED_AXIS.set(True)
    renames = _ENCLOSING_RENAMES.set(())
    try:
        parsed = _parse_esm_data(copy.deepcopy(doc))
        host_index_sets = dict(parsed.index_sets)
        resolve_model_refs(
            parsed,
            base_path,
            loader_metaparameters=api_meta,
            parent_metaparameters=env,
            _mount_chain=(location,),
            _forwarded=forwarded,
        )
        for model in parsed.models.values():
            _resolve_model_subsystems(
                model,
                base_path,
                {location},
                _axis_target(parsed),
                (location,),
                api_meta=api_meta,
                forwarded=forwarded,
                root_env=env,
                host_index_sets=host_index_sets,
                lifted_siblings=parsed._lifted_mount_names,
            )
        origin = _axis_target(parsed).origins.get(axis)
    except Exception:
        return None
    finally:
        _ENCLOSING_RENAMES.reset(renames)
        _SEARCHING_NESTED_AXIS.reset(searching)
    return None if origin is None else _rename_edges(origin, location)


def _apply_edge_lift(
    component: Model | ReactionSystem,
    edge: dict[str, Any],
    parsed: EsmFile,
    host_index_sets: dict[str, Any],
    host_env: dict[str, int] | None,
    pointer: str,
    lifted_siblings: frozenset[str] = frozenset(),
    self_name: str | None = None,
) -> Model | ReactionSystem:
    """Lift the resolved component and give the host's fixpoint its lifted AST.

    The lifted component holds no reference of its own. It keeps the definitions
    a transform it receives reads (esm-spec §10.4, :data:`_RECEIVED`)."""
    if LIFT_OVER_KEY not in edge:
        return component

    from .lower_expression_templates import mounted_registries
    from .serialize import _serialize_data_source, _serialize_subsystem

    raw = _serialize_subsystem(component)
    form = getattr(component, _MOUNTED_FORM_ATTR, None)
    operators = form.get("operators") if isinstance(form, dict) else None
    enclosing = _ENCLOSING_RENAMES.get()
    if edge.get("index_set_rename") or enclosing:
        # Lifting edges defer rename until the leaf's own mounts have merged
        # their axes and sources. The same substitution rewrites those too.
        sources = {key: _serialize_data_source(ds) for key, ds in parsed.data_sources.items()}
        resolved = {
            "component": raw,
            "operators": operators,
            "index_sets": parsed.index_sets,
            "data_sources": sources,
        }
        _apply_edge_renames(resolved, edge, enclosing, pointer)
        renamed = _MountedAxes(resolved["index_sets"])
        renamed.origins = {
            n: origin
            for n, origin in getattr(parsed.index_sets, "origins", {}).items()
            if n in renamed
        }
        parsed.index_sets = renamed
        for key, source in sources.items():
            ds = _parse_data_source(source)
            ds.name = key
            parsed.data_sources[key] = ds

    try:
        axes = read_lift_axes(edge[LIFT_OVER_KEY], pointer)
        lift_component(
            raw,
            axes,
            parsed.index_sets,
            host_index_sets,
            host_env or {},
            pointer,
            lifted_siblings,
            self_name,
        )
    except MountLiftError as exc:
        raise SubsystemRefError(str(exc), code=exc.code, path=pointer) from exc

    parse_component = (
        _parse_reaction_system if isinstance(component, ReactionSystem) else _parse_model
    )
    lifted = parse_component(raw)
    lifted.name = component.name
    if operators:
        raw["operators"] = operators
        received = _RECEIVED.get()
        mounted_registries({"models": {"": raw}}, received.expressions(), received.library)
    setattr(lifted, _MOUNTED_FORM_ATTR, raw if "operators" in raw else _DeferredForm(lambda: raw))
    return lifted


def _declares_definition(comp: Any) -> bool:
    """Whether the raw component ``comp`` or an authored subsystem below it
    declares a definition that applies to the content it mounts (a mount
    point's own definitions applied in its file)."""
    from .lower_expression_templates import _is_reference_only

    if not isinstance(comp, dict) or _is_ref_entry(comp):
        return False
    blk = comp.get("operators")
    if isinstance(blk, dict) and any(not _is_reference_only(d) for d in blk.values()):
        return True
    subs = comp.get("subsystems")
    return isinstance(subs, dict) and any(_declares_definition(v) for v in subs.values())


def _graft_mounted_rewrites(pre: Any, expanded: Any, typed: Any) -> None:
    """Take the typed expressions of each subsystem mounted below the component
    ``typed`` from ``expanded``, the Expand image of the mounting document's
    fixpoint run with the mounts spliced in as their forms.

    This binding resolves a mount on the typed tree, from the leaf's own Expand
    image, after the mounting document's fixpoint has run without the leaf's
    content. A definition of the mounting component applies to that content
    as to its own (esm-spec §9.6.3: the fixpoint walks the component's
    subsystems, mounted or authored), and ``expanded`` is where it did.
    ``pre`` is the mounting component before the fixpoint: its ``{ref}``
    entries mark the mount points; an authored subsystem already holds the
    rewrites, so the walk only passes through it."""
    if not isinstance(pre, dict) or not isinstance(expanded, dict):
        return
    pre_subs = pre.get("subsystems")
    raw_subs = expanded.get("subsystems")
    typed_subs = getattr(typed, "subsystems", None)
    if not (
        isinstance(pre_subs, dict) and isinstance(raw_subs, dict) and isinstance(typed_subs, dict)
    ):
        return
    for k, pv in pre_subs.items():
        raw = raw_subs.get(k)
        t = typed_subs.get(k)
        if t is None or isinstance(t, dict) or not isinstance(raw, dict) or _is_ref_entry(raw):
            continue
        if _is_ref_entry(pv):
            _graft_component_expressions(t, raw)
        else:
            _graft_mounted_rewrites(pv, raw, t)


def _graft_component_expressions(dst: Any, raw: dict[str, Any]) -> None:
    """Replace every expression site of the typed component ``dst`` (and of its
    subsystems) by the one the raw component ``raw`` holds."""
    if isinstance(dst, ReactionSystem):
        src = _parse_reaction_system(raw)
        for d, s in zip(dst.reactions, src.reactions):
            d.rate_constant = s.rate_constant
        dst.constraint_equations[:] = src.constraint_equations
        sparams = {p.name: p for p in src.parameters}
        for p in dst.parameters:
            sp = sparams.get(p.name)
            if sp is not None:
                p.update = sp.update
    else:
        src = _parse_model(raw)
        dst.equations[:] = src.equations
        dst.initialization_equations[:] = src.initialization_equations
        dst.guesses = src.guesses
        for vname, var in dst.variables.items():
            sv = src.variables.get(vname)
            if sv is not None:
                var.update = sv.update
                var.lb = sv.lb
                var.ub = sv.ub
    dst.continuous_events[:] = src.continuous_events
    dst.discrete_events[:] = src.discrete_events
    for sname, sub in (src.subsystems or {}).items():
        t = (dst.subsystems or {}).get(sname)
        raw_sub = (raw.get("subsystems") or {}).get(sname)
        if (
            t is None
            or isinstance(t, dict)
            or isinstance(sub, dict)
            or not isinstance(raw_sub, dict)
        ):
            continue
        _graft_component_expressions(t, raw_sub)


def _graft_rule_rewrites_into_mounts(pre: dict[str, Any], lowered: Any, esm_file: Any) -> None:
    """For each top-level component of the root document ``pre`` (before its
    fixpoint) that declares definitions, take its mounted subsystems' typed
    expressions from the Expand image of ``lowered`` (the fixpoint run with the
    mounts spliced in; :func:`_graft_mounted_rewrites`)."""
    from .lower_expression_templates import expand_document, marking_template_origins

    expanded = None
    for section in ("models", "reaction_systems"):
        comps = pre.get(section)
        typed = getattr(esm_file, section, None)
        if not isinstance(comps, dict) or not isinstance(typed, dict):
            continue
        for name, comp in comps.items():
            if not _declares_definition(comp):
                continue
            if expanded is None:
                with marking_template_origins():
                    expanded = expand_document(lowered)
            t = typed.get(name)
            if t is not None:
                _graft_mounted_rewrites(comp, (expanded.get(section) or {}).get(name), t)


def _graft_mounted_receiver_transforms(pre: dict[str, Any], lowered: Any, esm_file: Any) -> None:
    """Take each ``variable_map`` transform whose receiving component is, or
    holds, a ``{ref}`` mount of the root document ``pre`` from the Expand image of
    ``lowered``, the fixpoint run with the mounts spliced in: the transform resolves
    against the receiving component's definitions (esm-spec §10.4), which the
    document's own fixpoint ran without."""
    from .lower_expression_templates import (
        _variable_map_transforms,
        awaits_mount,
        expand_document,
        marking_template_origins,
    )

    receivers = {**(pre.get("reaction_systems") or {}), **(pre.get("models") or {})}
    mounted = [
        idx
        for idx, _entry, name in _variable_map_transforms(pre)
        if awaits_mount(receivers.get(name))
    ]
    if not mounted:
        return
    with marking_template_origins():
        expanded = expand_document(lowered)["coupling"]
    for idx in mounted:
        esm_file.coupling[idx].transform = _parse_expression(expanded[idx]["transform"])


def _iter_mounted_states(esm_file: Any) -> Iterator[dict[str, Any]]:
    """The attribute dicts of every component of ``esm_file``, subsystems at
    any depth, that carry a mounted form (computed or deferred)."""

    def walk(c: Any) -> Iterator[dict[str, Any]]:
        state = getattr(c, "__dict__", None)
        if isinstance(state, dict) and _MOUNTED_FORM_ATTR in state:
            yield state
        subs = getattr(c, "subsystems", None)
        if isinstance(subs, dict):
            for v in subs.values():
                yield from walk(v)

    for sec in ("models", "reaction_systems"):
        for c in (getattr(esm_file, sec, None) or {}).values():
            yield from walk(c)


def _any_mounted_form(esm_file: Any, *, computed_only: bool = False) -> bool:
    """Whether a component of ``esm_file`` carries a mounted form; with
    ``computed_only``, one that is not a :class:`_DeferredForm`."""
    return any(
        not (computed_only and isinstance(state[_MOUNTED_FORM_ATTR], _DeferredForm))
        for state in _iter_mounted_states(esm_file)
    )


def _drop_mounted_forms(esm_file: Any) -> None:
    """Discard every mounted form ``esm_file`` still carries."""
    for state in list(_iter_mounted_states(esm_file)):
        state.pop(_MOUNTED_FORM_ATTR, None)


def _forward_edge_bindings(
    ref_data: dict[str, Any],
    new_base: str,
    leaf_decls: set[str],
    bindings: dict[str, Any] | None,
    effective_bindings: dict[str, int],
    forwarded: dict[str, int] | None,
) -> tuple[dict[str, int], frozenset[str]]:
    """The edge bindings a mounted leaf L hands its OWN mount edges (esm-spec
    §4.7 "Bindings reach through an assembly"), shared by both mount forms.

    Returns ``(forward, mount_declared)``. ``forward`` is the ``forwarded``
    entries whose name L does not declare (a forwarded binding stops at the
    first document on each mount path that declares the name), overridden by
    L's edge ``bindings`` whose name L does not declare but a document in L's
    mount tree does, already folded (``effective_bindings``). The loader-API
    bindings are not part of it: they travel down separately.

    ``mount_declared`` is the names L's mount tree declares, which widens the
    unknown-name check for those edge bindings. The walk runs only when the
    edge carries a binding L does not declare; it is strict, so an unreadable
    nested ref reports its read failure rather than an unknown name.
    """
    forward = {k: v for k, v in (forwarded or {}).items() if k not in leaf_decls}
    undeclared = [bk for bk in bindings or {} if bk not in leaf_decls]
    if not undeclared:
        return forward, frozenset()
    from .template_imports import collect_mount_declared_metaparameters

    mount_declared = collect_mount_declared_metaparameters(ref_data, new_base, strict=True)
    for bk in undeclared:
        if bk in mount_declared:
            forward[bk] = effective_bindings[bk]
    return forward, mount_declared


class _MountedSources(dict):
    """A document's ``data_sources`` while its mounts merge into it (esm-spec
    §4.7 "A mounted document's data sources").

    Remembers which names the document declares ITSELF (``own``: those win over
    anything it mounts) and which edge first contributed each other name
    (``edges``), so a second mount contributing that name with a different
    entry is reported naming both edges. One per document, shared by its
    top-level and subsystem mounts, which are siblings for this rule.
    """

    def __init__(self, own: dict[str, Any]) -> None:
        super().__init__(own)
        self.own = frozenset(own)
        self.edges: dict[str, str] = {}


def _mount_target(doc: Any) -> _MountedSources:
    """``doc.data_sources`` as the merge target of its mounts, created on first
    use, so its ``own`` names are the document's declared entries."""
    target = doc.data_sources
    if not isinstance(target, _MountedSources):
        target = _MountedSources(target or {})
        doc.data_sources = target
    return target


def _merge_mounted_data_sources(
    leaf: Any,
    edge: Any,
    binder_dir: str,
    leaf_dir: str,
    where: str,
    target: _MountedSources,
    label: str,
) -> None:
    """Carry a mounted document's ``data_sources`` across its mount edge
    (esm-spec §4.7 "A mounted document's data sources"), at either mount form.

    ``leaf`` is the referenced document, already carrying what its OWN mounts
    merged into it. In order: (1) the edge's ``url_substitutions`` bind its
    placeholders, a leading value anchoring on ``binder_dir`` (the MOUNTING
    document's directory); (2) every location still relative resolves by §8.2.1
    against ``leaf_dir``, the file that wrote it; (3) the entries merge into
    ``target``, the mounting document's ``data_sources``, whose own entry wins a
    name clash. Two mounts contributing one name must contribute equal entries
    (every field, compared structurally), which merge once; otherwise the load
    fails with ``data_source_merge_conflict`` naming the source and both edges
    (``label`` names this one). Entries thus travel up one edge at a time.
    """
    from ._data_source_urls import apply_mount_url_substitutions, resolve_data_source_urls

    sources = leaf.data_sources
    raw = {
        "data_sources": {
            n: {"source": {"url_template": ds.source.url_template, "mirrors": ds.source.mirrors}}
            for n, ds in sources.items()
        }
    }
    apply_mount_url_substitutions(raw, edge, binder_dir, where)
    resolve_data_source_urls(raw, leaf_dir)
    for n, ds in sources.items():
        loc = raw["data_sources"][n]["source"]
        ds.source = DataSourceLocation(url_template=loc["url_template"], mirrors=loc["mirrors"])
        if n in target.own:
            continue
        prev = target.get(n)
        if prev is None:
            target[n] = ds
            target.edges[n] = label
        elif prev != ds:
            raise ExpressionTemplateError(
                DATA_SOURCE_MERGE_CONFLICT,
                f"data source '{n}' is contributed by two mounts with different "
                f"entries — {target.edges.get(n, 'an earlier mount')} and {label} — "
                "after url_substitutions and location resolution (esm-spec §4.7 "
                '"A mounted document\'s data sources"). Give them different names, '
                f"bind them alike, or declare '{n}' in the mounting document to "
                "override both.",
            )


# Index-set declaration fields compared by the §4.7 / §9.7.5 deep-equal test
# (the semantic shape of an axis; description / metadata are ignored, mirroring
# the Julia reference's field-wise `_index_set_deep_equal`).
_ISET_SEMANTIC_KEYS = (
    "kind",
    "size",
    "members",
    "of",
    "offsets",
    "values",
    "from_faq",
)


def _index_set_deep_equal(a: Any, b: Any) -> bool:
    """Structural equality of two index-set declarations (esm-spec §4.7 /
    §9.7.5): equal ``kind`` / ``size`` / ``members`` / ``of`` / ``offsets`` /
    ``values`` / ``from_faq`` / ``records``. ``"records": false`` and an absent
    ``records`` are the same declaration (esm-spec §8.5.1). Non-semantic fields
    (``description``) do not affect the judgment, matching the Julia reference."""
    if not (isinstance(a, dict) and isinstance(b, dict)):
        return a == b
    if (a.get("records") is True) != (b.get("records") is True):
        return False
    return all(a.get(k) == b.get(k) for k in _ISET_SEMANTIC_KEYS)


def _index_set_show(s: Any) -> str:
    if not isinstance(s, dict):
        return repr(s)
    parts = []
    for k in ("kind", "size", "members", "of", "from_faq"):
        if s.get(k) is not None:
            parts.append(f"{k}={s[k]}")
    if s.get("records") is True:
        parts.append("records=True")
    return ", ".join(parts)


def _child_fold_env(
    enclosing_env: dict[str, int] | None, leaf_env: dict[str, int] | None
) -> dict[str, int]:
    """The fold environment for everything a mounted leaf's OWN mounts contribute
    (esm-spec §4.7 "Which environment a contribution folds against").

    This binding threads ONE registry, so a nested contribution lands in the
    root's — but the SCOPE that sizes it is the leaf's. So: the enclosing
    environment, overlaid with the leaf's closed one. ``leaf_env`` holds only the
    names the leaf DECLARES (see :func:`_load_ref_data`), which is the same filter
    §9.7.6 site 4 applies to the backfill: an outer metaparameter the leaf never
    declared cannot size an axis here, and a name only an outer scope declares
    still folds against that outer scope. Without the overlay one resolved
    document disagrees with itself — an axis the leaf declares folds to the bound
    value, an axis its own nested mount contributes to the unbound default."""
    out = dict(enclosing_env or {})
    out.update(leaf_env or {})
    return out


@dataclass(frozen=True)
class _AxisOrigin:
    """Which of a document's own mounts brought it an axis: the mount's ``ref``,
    and ``key``, the axis's name in the mounted document before the edge's
    ``index_set_rename``. ``nested`` is the edge to rename the axis at when it
    reached the mounted document through a mount nested inside that one."""

    ref: str
    key: str
    nested: list[NestedAxisEdge] | None


def _rename_edges(origins: list[_AxisOrigin], file: str) -> list[NestedAxisEdge]:
    return [
        edge
        for origin in origins
        for edge in (origin.nested or [NestedAxisEdge(file, origin.ref, origin.key)])
    ]


class _MountedAxes(dict):
    """A document's ``index_sets`` while its mounts merge into it (esm-spec §4.7
    "Index-set merge"), with the origin of each axis a mount added."""

    def __init__(self, own: dict[str, Any]) -> None:
        super().__init__(own)
        self.origins: dict[str, list[_AxisOrigin]] = {}


def _axis_target(doc: EsmFile) -> _MountedAxes:
    """``doc.index_sets`` as the merge target of its mounts, created on first use."""
    target = doc.index_sets
    if not isinstance(target, _MountedAxes):
        target = _MountedAxes(target if isinstance(target, dict) else {})
        doc.index_sets = target
    return target


def _merge_subsystem_index_sets(
    registry: _MountedAxes,
    leaf: EsmFile,
    leaf_file: str,
    edge: dict[str, Any],
    ref: str,
    root_env: dict[str, int] | None = None,
) -> None:
    """Merge the top-level ``index_sets`` of ``leaf``, the document read from
    ``leaf_file`` that ``edge`` (a mount of ``ref``) references, into the
    importing document's registry (esm-spec §4.7, mirroring the §9.7.5
    template-import merge). Deep-equal redeclaration is idempotent; a non-equal
    collision raises ``subsystem_index_set_conflict`` (§9.6.6) — the mounted-mesh
    failure mode this makes loud: a mesh file whose axis size disagrees with the
    importer's declaration must fail at load, not silently resolve against the
    importer."""
    if not isinstance(leaf.index_sets, dict):
        return
    from .lower_expression_templates import (
        ExpressionTemplateError,
        reject_negative_index_set_sizes,
    )
    from .template_imports import fold_mount_contribution

    # Undo enclosing renames first, then this edge's own rename.
    inverses = [
        {new: old for old, new in renames.items()}
        for renames in reversed((edge.get("index_set_rename") or {}, *_ENCLOSING_RENAMES.get()))
    ]
    leaf_origins = getattr(leaf.index_sets, "origins", {})
    for n, decl in leaf.index_sets.items():
        # esm-spec §4.7 "Index-set merge": a §4.7 mount resolves POST-CLOSE, so
        # the registry side has already folded to integers. Fold the incoming
        # contribution against the MOUNTING document's closed environment before
        # comparing, or two identical declarations collide (issue #198) and a
        # contribution the leaf could not size is published still symbolic.
        decl = fold_mount_contribution(decl, root_env or {})
        reject_negative_index_set_sizes({n: decl})
        nested = _rename_edges(leaf_origins[n], leaf_file) if n in leaf_origins else None
        key = n
        for inverse in inverses:
            key = inverse.get(key, key)
        origin = _AxisOrigin(ref, key, nested)
        if n not in registry:
            registry[n] = decl
            registry.origins[n] = [origin]
        elif _index_set_deep_equal(registry[n], decl):
            if n in registry.origins:
                registry.origins[n].append(origin)
        else:
            advice = (
                f", e.g. {rename_example(ref, origin.key, f'{n}_2')}."
                if nested is None
                else f". {rename_advice(nested, n, f'{n}_2')}"
            )
            raise ExpressionTemplateError(
                "subsystem_index_set_conflict",
                f"index set '{n}' from subsystem ref '{ref}' "
                f"({_index_set_show(decl)}) collides with a non-deep-equal "
                "declaration already in the importing document's registry "
                f"({_index_set_show(registry[n])}) — contributed by the "
                "document's own `index_sets` or by an earlier mount. A "
                "referenced subsystem file's top-level index_sets merge into "
                "the importing document's registry; deep-equal redeclaration "
                "is idempotent, a size/kind disagreement is a load-time error "
                "(esm-spec §4.7). If the two are genuinely different axes "
                "that happen to share a name, rename one at its mount edge "
                'with `index_set_rename` (esm-spec §4.7 "Mount-edge '
                f'index-set renaming"){advice}',
            )


# esm-spec §11.3: a document that declares no `domain.element_type` evaluates in
# binary64 — but only at a ROOT. A mounted document that declares none adopts
# its mounter's (esm-spec §4.7 "Working precision crosses a mount").
_DEFAULT_ELEMENT_TYPE = "Float64"


def _declared_element_type(esm_file: Any) -> str | None:
    """The ``domain.element_type`` a parsed document declares, or ``None``."""
    domain = getattr(esm_file, "domain", None)
    return getattr(domain, "element_type", None) if domain is not None else None


def _carry_mounted_element_type(
    component: Any, leaf: str | None, enclosing: str, where: str
) -> None:
    """Carry a mounted document's declared working precision onto the component
    it splices in (esm-spec §4.7 "Working precision crosses a mount").

    A leaf that declares no ``domain.element_type`` declares no precision and
    adopts the mounting document's, so nothing is written; nor when its
    declaration equals the mounting document's EFFECTIVE precision. Otherwise
    every variable of the component, and of every subsystem it carries at any
    depth, that declares no ``element_type`` of its own gets the leaf's. A
    reaction system cannot carry it (species and parameters have no
    ``element_type``) and is refused with ``element_type_uncarried``.
    """
    if leaf is None or leaf == enclosing:
        return
    _stamp_element_type(component, leaf, enclosing, where, "")


def _element_type_uncarried_message(where: str, leaf: str, enclosing: str, at: str) -> str:
    """The ``element_type_uncarried`` refusal: what the leaf declares, why the
    component cannot carry it, what the mounting document's precision is, and
    how to fix it. ``enclosing`` is a precision name or ``"unspecified"``."""
    if enclosing == "unspecified":
        mounter = (
            "The document mounting it has unspecified precision (neither it nor any "
            "document mounting it declares `domain.element_type`; esm-spec §11.3.3)"
        )
    else:
        mounter = f"The document mounting it evaluates in {enclosing}"
    return (
        f'{where}: the mounted document declares `domain.element_type: "{leaf}"`, but the '
        f"component is, or carries, a reaction system{at} whose species and parameters "
        f"cannot declare a precision of their own. {mounter}, so the mount cannot keep the "
        f'leaf\'s precision (esm-spec §4.7 "Working precision crosses a mount"). Declare '
        f'`domain.element_type: "{leaf}"` on the mounting document, or remove it from the leaf'
    )


def _stamp_element_type(system: Any, leaf: str, enclosing: str, where: str, path: str) -> None:
    if isinstance(system, ReactionSystem):
        at = f" (subsystem '{path}')" if path else ""
        raise SubsystemRefError(
            _element_type_uncarried_message(where, leaf, enclosing, at),
            code=ELEMENT_TYPE_UNCARRIED,
        )
    if not isinstance(system, Model):
        return
    for var in system.variables.values():
        if getattr(var, "element_type", None) is None:
            var.element_type = leaf
    for name, sub in (system.subsystems or {}).items():
        _stamp_element_type(sub, leaf, enclosing, where, f"{path}.{name}" if path else name)


def _resolve_subsystems_generic(
    component: Any,
    base_path: str,
    seen_refs: set,
    chain: tuple[str, ...],
    *,
    resolve_ref: Callable[..., Any],
    recurse_resolved: Callable[[Any, str, set, tuple[str, ...]], None],
    api_meta: dict[str, int] | None = None,
    forwarded: dict[str, int] | None = None,
    sources: _MountedSources | None = None,
    registry: _MountedAxes | None = None,
    host_index_sets: dict[str, Any],
    lifted_siblings: frozenset[str] = frozenset(),
    root_env: dict[str, int] | None,
) -> None:
    """Shared skeleton behind :func:`_resolve_model_subsystems` and
    :func:`_resolve_reaction_system_subsystems`.

    Walks ``component.subsystems`` and, for each entry:

    * an unresolved ``{"ref": ...}`` dict is canonicalized (esm-spec §4.7:
      URLs as-is, local refs ``normpath``-joined against ``base_path``),
      circular-checked (raising :class:`CircularReferenceError` with the
      ordered ``chain``), then loaded via :func:`_load_ref_data` under its
      edge ``bindings`` / injected imports and parsed. The parsed document,
      the mount key, the loaded file's ``new_base``, and the extended
      ``new_seen`` / ``new_chain`` are handed to ``resolve_ref``, whose return
      value becomes the resolved subsystem. ``resolve_ref`` owns the
      component-kind-specific work (which top-level component to extract, the
      recursion into nested refs, and the "no component" error wording). The
      shared walk applies any lift and merges axes and sources into the host.
    * an already-resolved component is passed to ``recurse_resolved`` (which
      recurses into it in place when it is the matching kind) and kept as-is.

    ``component.subsystems`` is rebuilt from the resolved values. Keeping the
    canonicalization / circular guard / ref-load here — the genuinely-shared
    inner loop — makes the two public resolvers thin policy wrappers with
    byte-identical resolution order and error messages.
    """
    if not component.subsystems:
        return

    enclosing = _RECEIVED.get()
    resolved_subsystems: dict[str, Any] = {}
    for sub_name, sub_value in component.subsystems.items():
        received = enclosing.below(sub_name)
        # During parsing, a ref object comes through as a dict with a "ref" key
        # before being coerced to a component.
        if isinstance(sub_value, dict) and "ref" in sub_value:
            ref_str = sub_value["ref"]

            # Circular reference detection
            canonical = _ref_location(ref_str, base_path)
            if canonical in seen_refs:
                raise CircularReferenceError(
                    f"Circular subsystem reference detected: '{ref_str}' "
                    f"(chain: {' -> '.join((*chain, canonical))})"
                )
            new_seen = seen_refs | {canonical}
            new_chain = (*chain, canonical)

            # Optional `bindings` close the referenced document's open
            # metaparameters at this edge (esm-spec §9.7.6 binding site 3);
            # optional `expression_template_imports` inject a discretization
            # into the referenced component's scope (esm-spec §9.7.10 form A).
            bindings = _subsystem_ref_bindings(sub_value, f"subsystems.{sub_name}")
            injected = _subsystem_ref_injected_imports(sub_value)
            # The JSON Pointer of THIS mount. This edge's own failures (a leaf
            # file that cannot be found, fetched or parsed, and an ambiguous
            # leaf) carry it with their code; an error raised deeper inside the
            # leaf keeps its own code and pointer.
            kind = "reaction_systems" if isinstance(component, ReactionSystem) else "models"
            mount_pointer = (
                f"/{kind}/{pointer_token(component.name)}/subsystems/{pointer_token(sub_name)}"
            )
            try:
                ref_data, new_base, leaf_env, forward, templates = _load_ref_data(
                    ref_str,
                    base_path,
                    bindings,
                    "subsystem",
                    injected,
                    # §4.7 "Two mount forms, one mechanism": the loader-API
                    # bindings (§9.7.6 site 4) seed this edge's close for the
                    # names the LEAF declares, exactly as at a top-level
                    # `models.<k>` mount. Without it a discovered `extent`
                    # (§8.9.4) reached a top-level-mounted leaf and not a
                    # subsystem-mounted one, so the same two documents sized
                    # the same axis differently depending only on which
                    # attachment point the assembler picked.
                    loader_metaparameters=api_meta,
                    parent_metaparameters=root_env,
                    edge=sub_value,
                    rename_where=f"subsystem ref '{ref_str}'",
                    forwarded=forwarded,
                    mount_pointer=mount_pointer,
                )

                parsed = _parse_esm_data(ref_data)
                # esm-spec §4.7: a mount names exactly ONE component. A file with
                # several top-level systems gives no rule for choosing among them,
                # so silently taking the first (which is what `next(iter(...))`
                # below does) picks an arbitrary one — dependent on dict order.
                if _count_top_level_systems(parsed) > 1:
                    raise SubsystemRefError(
                        f"Subsystem reference '{ref_str}' resolves to a file containing "
                        f"multiple top-level systems; exactly one is required",
                        code=AMBIGUOUS_SUBSYSTEM_REF,
                        path=mount_pointer,
                    )
                with _below_edge(sub_value), _receiving(received):
                    resolved = resolve_ref(
                        parsed, sub_name, new_base, new_seen, new_chain, ref_str, leaf_env, forward
                    )
                # The leaf's references and definitions, for the mounting
                # component's registry (esm-spec §9.6.4 rule 1).
                with _receiving(received):
                    _attach_mounted_template_form(templates, parsed, resolved)
                    resolved_subsystems[sub_name] = _apply_edge_lift(
                        resolved,
                        sub_value,
                        parsed,
                        host_index_sets,
                        root_env,
                        mount_pointer,
                        lifted_siblings,
                    )
                if registry is not None:
                    _merge_subsystem_index_sets(
                        registry, parsed, canonical, sub_value, ref_str, root_env
                    )
                # esm-spec §4.7 "A mounted document's data sources", at this
                # form as at the top-level one: after the leaf's own mounts
                # resolved (inside `resolve_ref`) and merged into it.
                _merge_mounted_data_sources(
                    parsed,
                    sub_value,
                    base_path,
                    new_base,
                    f"subsystem ref '{ref_str}'",
                    _MountedSources({}) if sources is None else sources,
                    f"{kind}.{component.name}.subsystems.{sub_name} (ref '{ref_str}')",
                )
            except SubsystemRefError as exc:
                if getattr(exc, "path", "") == mount_pointer:
                    exc.details = {
                        "ref": ref_str,
                        "subsystem": sub_name,
                        "parent_model": component.name,
                    }
                raise
        else:
            # Already a component object, just recurse into it.
            with _receiving(received):
                recurse_resolved(sub_value, base_path, seen_refs, chain)
            resolved_subsystems[sub_name] = sub_value

    component.subsystems = resolved_subsystems


def _resolve_model_subsystems(
    model: Model,
    base_path: str,
    seen_refs: set,
    registry: _MountedAxes,
    chain: tuple[str, ...] = (),
    *,
    api_meta: dict[str, int] | None = None,
    forwarded: dict[str, int] | None = None,
    root_env: dict[str, int] | None = None,
    precision: str = _DEFAULT_ELEMENT_TYPE,
    sources: _MountedSources | None = None,
    host_index_sets: dict[str, Any],
    lifted_siblings: frozenset[str] = frozenset(),
) -> None:
    """Recursively resolve subsystem refs within a Model.

    Args:
        model: The model whose subsystems should be resolved
        base_path: The base directory for resolving relative paths
        seen_refs: Set of already-seen ref strings for circular detection
        registry: The importing document's index-set registry
            (``EsmFile.index_sets``); every referenced subsystem file's
            top-level ``index_sets`` merge into it at resolution time
            (esm-spec §4.7).
        chain: The already-seen refs in resolution order (parallel to
            ``seen_refs``, which is unordered); used only to print a
            deterministic chain in the circular-reference error.
        api_meta: The loader-API bindings (esm-spec §9.7.6 site 4); they reach
            every depth unchanged.
        forwarded: The edge bindings forwarded through an assembly to this
            document's mount edges (esm-spec §4.7 "Bindings reach through an
            assembly"); see :func:`_forward_edge_bindings`.
        sources: The ``data_sources`` of the document ``model`` belongs to;
            every mounted leaf's sources merge into it (esm-spec §4.7).
    """

    def resolve_ref(parsed, sub_name, new_base, new_seen, new_chain, ref_str, leaf_env, forward):
        # The mounted file may itself be an ASSEMBLY, whose own `models.<k>`
        # entries are `{ref}` mount edges. Which attachment point mounted it
        # does not change what it IS, and esm-spec §4.7 "Two mount forms, one
        # mechanism" forbids answering an assembly differently at the two — so
        # the leaf's own top-level mounts resolve here exactly as they do at a
        # top-level mount, in the leaf's directory and against the leaf's own
        # registry, before the merge below carries the result up.
        #
        # Without it `next(iter(parsed.models.values()))` below picks the leaf's
        # UNRESOLVED `{ref}` dict and `sub_model.name = sub_name` raises
        # `AttributeError: 'dict' object has no attribute 'name'`.
        # Everything this LEAF's own mounts contribute folds against the leaf's
        # closed scope overlaid on the enclosing one (esm-spec §4.7), and the
        # loader-API bindings keep travelling down the walk (§9.7.6 site 4).
        child_env = _child_fold_env(root_env, leaf_env)
        # esm-spec §4.7 "Working precision crosses a mount": the leaf's own
        # edges compare against ITS effective precision.
        leaf_index_sets = dict(parsed.index_sets)
        leaf_precision = _declared_element_type(parsed)
        leaf_effective = leaf_precision or precision
        resolve_model_refs(
            parsed,
            new_base,
            loader_metaparameters=api_meta,
            parent_metaparameters=child_env,
            _mount_chain=tuple(new_chain),
            _enclosing_precision=precision,
            _forwarded=forward,
        )

        # Extract the single top-level model. A data source is NOT a component
        # from 1.0.0, so a referenced file carrying only `data_sources` no longer
        # resolves as a subsystem mount: a model consumes a source by declaring a
        # parameter whose `update` names it.
        if parsed.models:
            # Take the first (and expected-only) model
            sub_model = next(iter(parsed.models.values()))
            sub_model.name = sub_name
            # Resolve in the leaf's own registry before it contributes any
            # axes to its mounter (esm-spec §4.7).
            _resolve_model_subsystems(
                sub_model,
                new_base,
                new_seen,
                _axis_target(parsed),
                new_chain,
                api_meta=api_meta,
                forwarded=forward,
                root_env=child_env,
                precision=leaf_effective,
                sources=_mount_target(parsed),
                host_index_sets=leaf_index_sets,
                lifted_siblings=parsed._lifted_mount_names,
            )
            _carry_mounted_element_type(
                sub_model, leaf_precision, precision, f"subsystem ref '{ref_str}'"
            )
            return sub_model
        raise SubsystemRefError(f"Subsystem ref '{ref_str}' does not contain a model")

    def recurse_resolved(sub_value, sub_base, sub_seen, sub_chain):
        if isinstance(sub_value, Model):
            _resolve_model_subsystems(
                sub_value,
                sub_base,
                sub_seen,
                registry,
                sub_chain,
                api_meta=api_meta,
                forwarded=forwarded,
                root_env=root_env,
                precision=precision,
                sources=sources,
                host_index_sets=host_index_sets,
                lifted_siblings=lifted_siblings,
            )

    _resolve_subsystems_generic(
        model,
        base_path,
        seen_refs,
        chain,
        resolve_ref=resolve_ref,
        recurse_resolved=recurse_resolved,
        api_meta=api_meta,
        forwarded=forwarded,
        sources=sources,
        registry=registry,
        host_index_sets=host_index_sets,
        lifted_siblings=lifted_siblings,
        root_env=root_env,
    )


def _resolve_reaction_system_subsystems(
    rs: ReactionSystem,
    base_path: str,
    seen_refs: set,
    chain: tuple[str, ...] = (),
    *,
    api_meta: dict[str, int] | None = None,
    forwarded: dict[str, int] | None = None,
    precision: str = _DEFAULT_ELEMENT_TYPE,
    sources: _MountedSources | None = None,
    host_index_sets: dict[str, Any],
    lifted_siblings: frozenset[str] = frozenset(),
    root_env: dict[str, int] | None = None,
) -> None:
    """Recursively resolve subsystem refs within a ReactionSystem.

    Args:
        rs: The reaction system whose subsystems should be resolved
        base_path: The base directory for resolving relative paths
        seen_refs: Set of already-seen ref strings for circular detection
        chain: The already-seen refs in resolution order (parallel to
            ``seen_refs``); used only to print a deterministic chain in the
            circular-reference error.
    """

    def resolve_ref(parsed, sub_name, new_base, new_seen, new_chain, ref_str, leaf_env, forward):
        # Extract the single top-level reaction system
        if parsed.reaction_systems:
            sub_rs = next(iter(parsed.reaction_systems.values()))
            sub_rs.name = sub_name
            leaf_precision = _declared_element_type(parsed)
            _resolve_reaction_system_subsystems(
                sub_rs,
                new_base,
                new_seen,
                new_chain,
                api_meta=api_meta,
                forwarded=forward,
                precision=leaf_precision or precision,
                sources=_mount_target(parsed),
                host_index_sets=dict(parsed.index_sets),
                lifted_siblings=_lifted_top_level_names(parsed),
                root_env=_child_fold_env(root_env, leaf_env),
            )
            _carry_mounted_element_type(
                sub_rs, leaf_precision, precision, f"subsystem ref '{ref_str}'"
            )
            return sub_rs
        raise SubsystemRefError(f"Subsystem ref '{ref_str}' does not contain a reaction system")

    def recurse_resolved(sub_value, sub_base, sub_seen, sub_chain):
        if isinstance(sub_value, ReactionSystem):
            _resolve_reaction_system_subsystems(
                sub_value,
                sub_base,
                sub_seen,
                sub_chain,
                api_meta=api_meta,
                forwarded=forwarded,
                precision=precision,
                sources=sources,
                host_index_sets=host_index_sets,
                lifted_siblings=lifted_siblings,
                root_env=root_env,
            )

    _resolve_subsystems_generic(
        rs,
        base_path,
        seen_refs,
        chain,
        resolve_ref=resolve_ref,
        recurse_resolved=recurse_resolved,
        api_meta=api_meta,
        forwarded=forwarded,
        sources=sources,
        host_index_sets=host_index_sets,
        lifted_siblings=lifted_siblings,
        root_env=root_env,
    )


def resolve_subsystem_refs(
    esm_file: EsmFile,
    base_path: str,
    loader_metaparameters: dict[str, int] | None = None,
    parent_metaparameters: dict[str, int] | None = None,
    *,
    _host_index_sets: dict[str, Any] | None = None,
    _received: dict[str, _Received] | None = None,
) -> None:
    """Resolve all subsystem references in an ESM file.

    Walks all subsystems in models and reaction_systems. For each subsystem
    value with a ``ref`` field:

    - If the ref starts with ``http://`` or ``https://``, the content is
      fetched via urllib.
    - Otherwise the ref is resolved relative to *base_path* and read from
      the filesystem.

    The referenced file is parsed, the single top-level model or reaction
    system is extracted, and the reference is replaced with the resolved
    content. Resolution is recursive, and circular references are detected.

    Args:
        esm_file: The parsed ESM file to resolve references in (modified in place)
        base_path: The base directory for resolving relative file paths

    Raises:
        CircularReferenceError: If circular subsystem references are detected
        SubsystemRefError: If a reference cannot be resolved or is invalid
    """
    seen: set = set()
    api_meta = dict(loader_metaparameters or {})
    # The MOUNTING document's already-closed metaparameter environment, against
    # which each §4.7 contribution folds as it merges (esm-spec §4.7).
    root_env = dict(parent_metaparameters or {})

    # The importing document's index-set registry (esm-spec §4.7): threaded
    # down the model subsystem walk so every referenced subsystem file's
    # top-level index_sets merge into it (deep-equal-or-error). Reaction-system
    # subsystems do not merge (matching the Julia reference).
    registry = _axis_target(esm_file)
    host_index_sets = dict(registry) if _host_index_sets is None else _host_index_sets

    # esm-spec §4.7 "Working precision crosses a mount": this document's own
    # declaration, else the root default.
    precision = _declared_element_type(esm_file) or _omitted_precision(esm_file.esm)
    received = _received or {}
    for name, model in esm_file.models.items():
        with _receiving(received.get(name)):
            _resolve_model_subsystems(
                model,
                base_path,
                seen,
                registry,
                api_meta=api_meta,
                root_env=root_env,
                precision=precision,
                sources=_mount_target(esm_file),
                host_index_sets=host_index_sets,
                lifted_siblings=esm_file._lifted_mount_names,
            )

    for name, rs in esm_file.reaction_systems.items():
        with _receiving(received.get(name)):
            _resolve_reaction_system_subsystems(
                rs,
                base_path,
                seen,
                api_meta=api_meta,
                precision=precision,
                sources=_mount_target(esm_file),
                host_index_sets=host_index_sets,
                lifted_siblings=esm_file._lifted_mount_names,
                root_env=root_env,
            )


def _refuse_sibling_reads(esm_file: EsmFile, lifted: set[str]) -> None:
    """:func:`refuse_sibling_reads` on a document whose mounts have resolved."""
    if not lifted:
        return
    from .serialize import _serialize_subsystem

    models = {name: _serialize_subsystem(model) for name, model in esm_file.models.items()}
    try:
        refuse_sibling_reads(models, lifted)
    except MountLiftError as exc:
        raise SubsystemRefError(str(exc), code=exc.code, path=exc.path) from exc


def _lifted_top_level_names(esm_file: EsmFile) -> frozenset[str]:
    return frozenset(
        name
        for block in (esm_file.models, esm_file.reaction_systems)
        for name, edge in block.items()
        if isinstance(edge, dict) and "ref" in edge and LIFT_OVER_KEY in edge
    )


def resolve_model_refs(
    esm_file: EsmFile,
    base_path: str,
    loader_metaparameters: dict[str, int] | None = None,
    parent_metaparameters: dict[str, int] | None = None,
    _mount_chain: tuple[str, ...] = (),
    _enclosing_precision: str | None = None,
    _forwarded: dict[str, int] | None = None,
    _received: dict[str, _Received] | None = None,
    *,
    _defer_sibling_check: bool = False,
) -> None:
    """Resolve all top-level model and reaction-system references in an ESM file.

    The top-level analog of :func:`resolve_subsystem_refs`. Walks
    ``esm_file.models``; any entry whose value is an unresolved
    ``{"ref": "<file|url>"}`` dict — carried verbatim by ``_parse_esm_data``
    and permitted by the schema's top-level ``models``
    ``oneOf[Model, SubsystemRef]`` — is fetched, schema-validated, and its
    single top-level model is spliced into ``models[X]`` under the SAME key
    ``X`` with ``name = X``. A top-level ``reaction_systems.<k>`` ``{ref}`` (a
    ``ref`` and no ``species``) is the same edge at the other attachment point
    (esm-spec §4.7 "Two mount forms, one mechanism") and runs the same
    pipeline, :func:`_resolve_toplevel_mount`; its leaf yields its single
    reaction system or the one the edge's ``reaction_system`` selector names.

    Because flatten collects the spliced model with prefix ``X``, its flat
    variable names ``X.<var>`` already equal the coupling-edge endpoint names —
    a coupled document that imports its components by name assembles with zero
    coupling-edge rewrites. This generalizes the existing ref mechanism to the
    top-level ``models`` map; it introduces no new primitive.

    Resolution reuses ``_fetch_ref_content`` + ``_parse_esm_data`` and then
    recursively resolves the spliced model's own subsystem refs (relative to
    the referenced file's directory) via ``_resolve_model_subsystems``.

    Must run BEFORE :func:`resolve_subsystem_refs` so that every top-level
    entry is a concrete ``Model`` before the subsystem walk — which assumes
    ``model.subsystems`` exists — visits it.

    Args:
        esm_file: The parsed ESM file to resolve references in (modified in place)
        base_path: The base directory for resolving relative file paths
        loader_metaparameters: The ``metaparameters`` passed to the
            ``load_*`` entry point (esm-spec §9.7.6 binding site 4). Forwarded to each mounted
            leaf's resolution so a §9.7.10 form-A mount edge closes the leaf's
            declared metaparameters (e.g. NX/NY) under the loader's grid when the
            edge itself carries no explicit ``bindings``.

        parent_metaparameters: The MOUNTING document's closed metaparameter
            environment, the scope each edge's ``bindings`` expressions fold
            against (esm-spec §9.7.6 binding site 3).
        _mount_chain: Private. The canonical paths of the top-level mounts
            currently on the resolution path, so that an assembly mounting an
            assembly that mounts back is a ``CircularReferenceError`` rather
            than unbounded recursion. Path-scoped, not visit-once: the same
            component file may be mounted by several keys.
        _forwarded: Private. Edge bindings forwarded through an assembly to
            this document's mount edges (esm-spec §4.7 "Bindings reach through
            an assembly"), kept apart from ``loader_metaparameters``, which
            reach every depth: see :func:`_forward_edge_bindings`.
        _received: Private. What each component receives from the coupling
            (:class:`_Received`); absent, what the enclosing component does.
        _defer_sibling_check: Private. The loader validates after resolving
            subsystem mounts, which may supply a sibling variable's shape.

    Raises:
        CircularReferenceError: If circular references are detected
        SubsystemRefError: If a reference cannot be resolved or does not
            contain a top-level model
    """
    registry = _axis_target(esm_file)
    host_index_sets = dict(registry)
    # esm-spec §4.7 "Working precision crosses a mount": THIS document's
    # effective precision — its own declaration, else its mounter's (the root
    # default at depth zero). Every edge below compares its leaf against it.
    precision = (
        _declared_element_type(esm_file) or _enclosing_precision or _omitted_precision(esm_file.esm)
    )
    lifted = _lifted_top_level_names(esm_file) | esm_file._lifted_mount_names
    bare_readers = set() if _defer_sibling_check else lifted_models(esm_file.models)
    mounted = False
    for form in (_MODEL_MOUNT, _REACTION_SYSTEM_MOUNT):
        resolved: dict[str, Any] = {}
        resolved_lifts: set[str] = set()
        for name, value in getattr(esm_file, form.block).items():
            # An already-parsed component (inline definition) passes through
            # unchanged; only a `{ref}` stub carried verbatim by
            # `_parse_esm_data` is a mount edge.
            if not (isinstance(value, dict) and "ref" in value):
                resolved[name] = value
                continue
            with _receiving(_RECEIVED.get() if _received is None else _received.get(name)):
                resolved[name] = _resolve_toplevel_mount(
                    form,
                    esm_file,
                    name,
                    value,
                    base_path,
                    registry,
                    host_index_sets,
                    precision,
                    loader_metaparameters=loader_metaparameters,
                    parent_metaparameters=parent_metaparameters,
                    mount_chain=_mount_chain,
                    forwarded=_forwarded,
                    lifted_siblings=lifted,
                )
            if LIFT_OVER_KEY in value:
                resolved_lifts.add(name)
            mounted = True
        setattr(esm_file, form.block, resolved)
        if resolved_lifts:
            esm_file._lifted_mount_names |= resolved_lifts
    _refuse_sibling_reads(esm_file, bare_readers)
    if mounted:
        _reaggregate_component_events(esm_file)


def _reaggregate_component_events(esm_file: EsmFile) -> None:
    """Rebuild the flat ``EsmFile.events`` view once top-level mounts resolve.

    ``_parse_esm_data`` aggregates component-owned events while a ``{ref}``
    entry is still a raw dict, so a mounted component's events are missing
    from that view. Rebuild it in the same order ``_parse_esm_data`` uses
    (``models`` then ``reaction_systems``, each component's discrete events
    before its continuous ones), keeping the SAME event objects, and keep any
    event no component owns after them.
    """
    owned: list[Any] = []
    for component in list(esm_file.models.values()) + list(esm_file.reaction_systems.values()):
        if isinstance(component, dict):
            continue
        owned.extend(component.discrete_events)
        owned.extend(component.continuous_events)
    owned_ids = {id(ev) for ev in owned}
    orphans = [ev for ev in esm_file.events if id(ev) not in owned_ids]
    esm_file.events = owned + orphans


@dataclass(frozen=True)
class _TopLevelMountForm:
    """One of the two top-level attachment points of a §4.7 ``{ref}`` mount.

    esm-spec §4.7 "Two mount forms, one mechanism": a ``models.<k>`` and a
    ``reaction_systems.<k>`` ``{ref}`` run the SAME edge pipeline and differ only
    in which block the leaf's component is taken from and spliced into, so
    :func:`_resolve_toplevel_mount` is written once over this descriptor.
    """

    #: The top-level block the entry lives in, and the leaf block the
    #: component is extracted from (also the ``EsmFile`` attribute).
    block: str
    #: The edge's optional selector key naming one component of a leaf that
    #: declares several.
    selector: str
    #: ``"model"`` / ``"reaction system"``, for diagnostics.
    noun: str


_MODEL_MOUNT = _TopLevelMountForm(block="models", selector="model", noun="model")
_REACTION_SYSTEM_MOUNT = _TopLevelMountForm(
    block="reaction_systems", selector="reaction_system", noun="reaction system"
)


def _extract_toplevel_component(
    form: _TopLevelMountForm, parsed: EsmFile, edge: dict[str, Any], ref_str: str, pointer: str
) -> Any:
    """The component a top-level ``{ref}`` mount splices in: the leaf's single
    component of ``form``'s kind, or the one the edge's selector names.

    Both forms apply the same rule (esm-spec §4.7 "Two mount forms, one
    mechanism"): a leaf with no component of the form's kind, a leaf with
    several and no selector, and a selector naming one the leaf does not
    declare are each ``unresolved_subsystem_ref`` at ``pointer``
    (``/<block>/<k>``), which is the code the Julia reference raises there.
    """
    systems = getattr(parsed, form.block)

    def refuse(message: str) -> SubsystemRefError:
        return SubsystemRefError(message, code=UNRESOLVED_SUBSYSTEM_REF, path=pointer)

    if not systems:
        raise refuse(
            f"top-level {form.noun} ref '{ref_str}' resolves to a file with no {form.block} block"
        )
    available = ", ".join(sorted(systems))
    sel = edge.get(form.selector)
    if sel is not None:
        if sel not in systems:
            raise refuse(
                f"top-level {form.noun} ref '{ref_str}' has no {form.noun} '{sel}' "
                f"(available: {available})"
            )
        return systems[sel]
    if len(systems) > 1:
        raise refuse(
            f"top-level {form.noun} ref '{ref_str}' resolves to a file with several "
            f"{form.block} ({available}); name one with the `{form.selector}` selector"
        )
    return next(iter(systems.values()))


def _resolve_toplevel_mount(
    form: _TopLevelMountForm,
    esm_file: EsmFile,
    name: str,
    edge: dict[str, Any],
    base_path: str,
    registry: _MountedAxes,
    host_index_sets: dict[str, Any],
    precision: str,
    *,
    loader_metaparameters: dict[str, int] | None,
    parent_metaparameters: dict[str, int] | None,
    mount_chain: tuple[str, ...],
    forwarded: dict[str, int] | None,
    lifted_siblings: frozenset[str],
) -> Any:
    """Resolve one top-level ``<form.block>.<name>`` ``{ref}`` mount edge and
    return the component to splice in under ``name`` (see
    :func:`resolve_model_refs`).

    The failures that belong to THIS edge — a leaf file that cannot be found or
    read, and a leaf that does not yield exactly one component of the form's
    kind — are ``unresolved_subsystem_ref`` at ``/<form.block>/<name>``. Errors
    raised from inside the leaf's own resolution (its schema validation, its own
    nested mounts) keep their own code and path.
    """
    ref_str = edge["ref"]
    where = f"top-level {form.noun} ref '{ref_str}'"
    pointer = f"/{form.block}/{pointer_token(name)}"

    # Circular reference detection. Seed the chain with this ref so a
    # subsystem inside the referenced file that points back is caught.
    canonical = _ref_location(ref_str, base_path)
    seen = {canonical}
    # ... and the same check across the TOP-LEVEL mount chain, which the
    # per-mount `seen` above cannot see: `seen` is seeded fresh for each
    # entry, so an assembly that mounts an assembly that mounts back would
    # recurse forever without this.
    if canonical in mount_chain:
        raise CircularReferenceError(
            f"Circular top-level {form.noun} reference detected: '{ref_str}' "
            f"(chain: {' -> '.join((*mount_chain, canonical))})"
        )

    bindings = _subsystem_ref_bindings(edge, f"{form.block}.{name}")
    injected = _subsystem_ref_injected_imports(edge)
    ref_data, new_base, leaf_env, forward, templates = _load_ref_data(
        ref_str,
        base_path,
        bindings,
        form.noun,
        injected,
        loader_metaparameters=loader_metaparameters,
        parent_metaparameters=parent_metaparameters,
        edge=edge,
        rename_where=where,
        forwarded=forwarded,
        mount_pointer=pointer,
    )

    parsed = _parse_esm_data(ref_data)
    leaf_names = getattr(parsed, form.block)
    leaf_index_sets = dict(parsed.index_sets)
    leaf_precision = _declared_element_type(parsed)

    # The referenced document may itself be an ASSEMBLY — one whose own
    # top-level `models.<k>` / `reaction_systems.<k>` entries are `{ref}` mount
    # edges. esm-spec §4.7's top-level form lands its component as a top-level
    # system precisely so an assembly can be named by file and mounted onward,
    # so the form has to compose with itself.
    #
    # Resolved HERE, in the leaf's own directory and against the LEAF's
    # registry — edge-pipeline step (1) is "the leaf resolves in its OWN
    # scope" — and BEFORE the merge below, so what the leaf's own mounts
    # brought in is part of what merges up. The leaf's own close and fold
    # happened inside `_load_ref_data` above, so its nested edge binding
    # EXPRESSIONS arrive already concrete (esm-spec §9.7.6: refs resolve
    # post-close) — but the axes its mounts contribute still fold against the
    # leaf's CLOSED environment, so that is forwarded (esm-spec §4.7 "Which
    # environment a contribution folds against"). Mirrors the Julia reference's
    # `_inline_toplevel_refs!(comp, compdir, visited)` and Rust.
    #
    # Without it, the extraction below picks the leaf's UNRESOLVED `{ref}`
    # dict and the next line raises `AttributeError: 'dict' object has no
    # attribute 'name'` — a raw language-level error where a diagnostic belongs.
    child_env = _child_fold_env(parent_metaparameters, leaf_env)
    with _below_edge(edge):
        resolve_model_refs(
            parsed,
            new_base,
            loader_metaparameters=loader_metaparameters,
            parent_metaparameters=child_env,
            _mount_chain=(*mount_chain, canonical),
            _enclosing_precision=precision,
            _forwarded=forward,
            _received={edge.get(form.selector) or next(iter(leaf_names), ""): _RECEIVED.get()},
        )

    # A top-level ref must resolve to exactly one component of its form's kind
    # (or the one its selector names). Unlike a subsystem ref, a component of
    # the other kind is not a valid stand-in.
    component = _extract_toplevel_component(form, parsed, edge, ref_str, pointer)
    component.name = name
    # esm-spec §6.6: inline tests do NOT cross a mount edge. They are
    # assertions about the leaf under the leaf's OWN standalone conditions,
    # and this document may couple it — replacing a parameter, reshaping it,
    # feeding it another component's state — so re-running them here would
    # check a claim the leaf's author never made. They run when the leaf's
    # own file is the test target, which a directory-wide `esm test` reaches
    # anyway.
    component.tests = []
    # Resolve nested subsystem mounts in the leaf's registry so their axes
    # travel with the leaf (esm-spec §4.7).
    with _below_edge(edge):
        if isinstance(component, ReactionSystem):
            _resolve_reaction_system_subsystems(
                component,
                new_base,
                seen,
                (canonical,),
                api_meta=loader_metaparameters,
                forwarded=forward,
                precision=leaf_precision or precision,
                sources=_mount_target(parsed),
                host_index_sets=leaf_index_sets,
                lifted_siblings=parsed._lifted_mount_names,
                root_env=child_env,
            )
        else:
            _resolve_model_subsystems(
                component,
                new_base,
                seen,
                _axis_target(parsed),
                (canonical,),
                api_meta=loader_metaparameters,
                forwarded=forward,
                root_env=child_env,
                precision=leaf_precision or precision,
                sources=_mount_target(parsed),
                host_index_sets=leaf_index_sets,
                lifted_siblings=parsed._lifted_mount_names,
            )
    _carry_mounted_element_type(component, leaf_precision, precision, where)
    # The leaf's references and definitions, for this document's registry
    # (esm-spec §9.6.4 rule 1).
    _attach_mounted_template_form(templates, parsed, component)
    component = _apply_edge_lift(
        component,
        edge,
        parsed,
        host_index_sets,
        parent_metaparameters,
        pointer,
        lifted_siblings,
        name,
    )
    _merge_subsystem_index_sets(
        registry, parsed, canonical, edge, ref_str, dict(parent_metaparameters or {})
    )
    # esm-spec §4.7 "A mounted document's data sources": the leaf's own
    # sources, plus what its own mounts (both forms, resolved above) merged
    # into it, cross this edge into THIS document.
    _merge_mounted_data_sources(
        parsed,
        edge,
        base_path,
        new_base,
        where,
        _mount_target(esm_file),
        f"{form.block}.{name} (ref '{ref_str}')",
    )
    return component


# Operator arity requirements: (min_args, max_args). None = unlimited.
# ---------------------------------------------------------------------------
# The raw-dict structural-validation suite (operator arity, symbol tables,
# scoped-reference resolution, unit/dimension consistency, metadata formats,
# and the other _check_* passes) lives in structural_checks.py.
# ---------------------------------------------------------------------------
from .structural_checks import (  # noqa: E402
    _has_unmounted_refs,
    _refuse_circular_dependency,
    _refuse_variable_bounds,
    _validate_structural,  # used by load(); re-exported for compatibility
    _validate_called_definitions,
    _validate_template_joins,
    reject_unwalkable_names,
)

_LOAD_ARGS_DOC = """
    Args:
        metaparameters: Optional name → integer bindings closing the ROOT
            document's open metaparameters at the loader API (esm-spec §9.7.6
            binding site 4): already-closed edge bindings win, API bindings
            beat ``default``\\ s. Binding a name the document does not declare
            raises ``template_import_unknown_name``.
        base_path: Optional directory anchoring relative
            ``expression_template_imports`` refs and ``{ref}`` subsystem refs
            (esm-spec §9.7.2, §4.7).

    Returns:
        EsmFile object with parsed data

    Raises:
        json.JSONDecodeError: If the JSON is malformed
        SchemaValidationError: If the JSON doesn't match the schema (raised in
            place of the underlying ``jsonschema.ValidationError``)
"""


def _capture_component_templates(
    data: Any, authored: dict[str, list[str]] | None = None
) -> dict[str, Any]:
    """The per-component ``expression_templates`` blocks of an Option-B loaded
    document, keyed ``"<section>.<component>"``, each as emit materializes it
    (esm-spec §9.6.4 rule 5,
    :func:`~earthsci_ast.lower_expression_templates.materialize_component_block`):
    the entries authored in-file (``authored``, from the source before
    resolution) first, in authored order, then the closure of the component's
    surviving references, sorted — the registry flatten merges, as the Julia
    ``_materialize_components!`` gives the typed load path.

    Snapshot taken on the tree BETWEEN ``lower_expression_templates`` (which
    preserves the blocks) and ``expand_document`` (which strips them). Deep
    copied so a later in-place pass over ``data`` cannot mutate the snapshot.
    Components with an empty block are omitted, so the common document yields
    ``{}`` and flatten's registry merge is a no-op.
    """
    from .lower_expression_templates import (
        materialize_component_block,
        received_transform_refs,
    )

    authored = authored or {}
    out: dict[str, Any] = {}
    if not isinstance(data, dict):
        return out
    received = received_transform_refs(data)
    for section in ("models", "reaction_systems"):
        comps = data.get(section)
        if not isinstance(comps, dict):
            continue
        for cname, comp in comps.items():
            if not isinstance(comp, dict):
                continue
            refs = received.pop(cname, None)
            block = comp.get("operators")
            if not (isinstance(block, dict) and block):
                continue
            mat, _, _ = materialize_component_block(
                comp, authored.get(f"{section}.{cname}", []), refs
            )
            if mat:
                out[f"{section}.{cname}"] = copy.deepcopy(mat)
    return out


def _lexical_dir(path: str | os.PathLike[str]) -> str:
    """``path`` as an absolute directory, dot segments removed lexically (§2.2.6)."""
    from .solver import _absolute_directory

    return _absolute_directory(path)


def load_path(
    path: str | Path,
    *,
    metaparameters: dict[str, int] | None = None,
    base_path: str | os.PathLike[str] | None = None,
) -> EsmFile:
    """Read and parse an ESM document from a filesystem path.

    ``base_path`` defaults to the file's own directory.

    Args:
        path: Filesystem path to the document: ``.esm`` JSON, or a Markdown
            (``.md``) or Typst (``.typ``) source document, by its extension
            (esm-spec §1.2.1).
        metaparameters: See :func:`load_string`.
        base_path: Overrides the file's own directory as the ref anchor.

    Raises:
        FileNotFoundError: If the file path doesn't exist.
    """
    base_path = os.fspath(base_path) if base_path is not None else None
    file_path = Path(path)
    resolved_base = base_path if base_path is not None else str(file_path.parent.resolve())
    with open(file_path) as f:
        data = decode_document(f.read(), file_path)
    esm_file = _load_data(data, resolved_base, metaparameters, file_path)
    _warn_deprecated_records_per_sample(esm_file)
    # esm-spec §10.10 / §4.7: relative `coupling_import` refs resolve against this
    # file's directory, which `flatten` would otherwise never learn.
    esm_file.coupling_import_base = resolved_base
    # esm-spec §2.2.6: D for `solver.external`, taken lexically (no symlink
    # resolution) because the location is a string function of the document.
    esm_file.document_base = _lexical_dir(
        base_path if base_path is not None else os.path.dirname(os.path.abspath(file_path))
    )
    return esm_file


def load_string(
    json_text: str,
    *,
    metaparameters: dict[str, int] | None = None,
    base_path: str | os.PathLike[str] | None = None,
) -> EsmFile:
    """Parse an ESM document from JSON TEXT.

    Args:
        json_text: The document as a JSON string.
    """
    base_path = os.fspath(base_path) if base_path is not None else None
    data = json.loads(json_text)
    esm_file = _load_data(
        data, base_path if base_path is not None else os.getcwd(), metaparameters, None
    )
    _warn_deprecated_records_per_sample(esm_file)
    # esm-spec §10.10 / §4.7: an explicit base anchors relative `coupling_import`
    # refs; without one `flatten`'s own base applies.
    esm_file.coupling_import_base = base_path
    # esm-spec §2.2.6: D for `solver.external` is the explicit base, else the
    # process working directory.
    esm_file.document_base = _lexical_dir(base_path if base_path is not None else os.getcwd())
    return esm_file


def load_document(
    document: dict,
    *,
    metaparameters: dict[str, int] | None = None,
    base_path: str | os.PathLike[str] | None = None,
) -> EsmFile:
    """Parse an ESM document that is ALREADY a Python ``dict`` — the same
    document a ``.esm`` file holds, just already ``json.load``ed.

    Args:
        document: The already-parsed document.
    """
    base_path = os.fspath(base_path) if base_path is not None else None
    esm_file = _load_data(
        document,
        base_path if base_path is not None else os.getcwd(),
        metaparameters,
        None,
        copy_input=True,
    )
    _warn_deprecated_records_per_sample(esm_file)
    # esm-spec §10.10 / §4.7: an explicit base anchors relative `coupling_import`
    # refs; without one `flatten`'s own base applies.
    esm_file.coupling_import_base = base_path
    # esm-spec §2.2.6: D for `solver.external` is the explicit base, else the
    # process working directory.
    esm_file.document_base = _lexical_dir(base_path if base_path is not None else os.getcwd())
    return esm_file


load_path.__doc__ = (load_path.__doc__ or "") + _LOAD_ARGS_DOC
load_string.__doc__ = (load_string.__doc__ or "") + _LOAD_ARGS_DOC
load_document.__doc__ = (load_document.__doc__ or "") + _LOAD_ARGS_DOC


def _reject_file_version_gates(data: object) -> None:
    """Run every file-level ``esm`` version gate on one document.

    Shared by the root (:func:`_load_data`) and every mounted leaf
    (:func:`_load_ref_data`): each file is held to its OWN declared ``esm``,
    as raised by :func:`prepare_document_ops` (esm-spec §4.7). Every gate is
    surfaced before schema validation so the user sees the version hint
    instead of a generic schema error. The 1.3.0 gates on ``solver.external``
    and ``solver.time_span`` are NOT here: those fields describe one run of
    the root, and a mounted document's are not refused for their version
    (esm-spec §2.2.6, §2.2.7 "Mounting").
    """
    from .lower_expression_templates import reject_expression_templates_pre_v04
    from .solver import reject_solver_pre_v11
    from .template_imports import reject_template_imports_pre_v08
    from .units import reject_const_units_pre_v12
    from .placeholder_axes import reject_placeholder_too_old
    from .variable_bounds import reject_variable_bounds_too_old

    # expression_templates / apply_expression_template arrive at esm 0.4.0
    # (RFC §5.4 spec-version gate).
    reject_expression_templates_pre_v04(data)
    # §9.7 constructs (expression_template_imports, top-level
    # expression_templates, metaparameters) arrive at esm 0.8.0 (§9.6.5).
    reject_template_imports_pre_v08(data)
    # The top-level `solver` block arrives at esm 1.1.0 (§2.2.4).
    reject_solver_pre_v11(data)
    # Declared `units` on a `const` node arrive at esm 1.2.0 (§4.8.5).
    reject_const_units_pre_v12(data)
    # Variable bounds `lb` / `ub` arrive at esm 2.1.0, and the expression
    # form at 2.7.0 (§6.3.2).
    reject_variable_bounds_too_old(data)
    # An operator model's `placeholder` arrives at esm 2.8.0 (§6.4).
    reject_placeholder_too_old(data)


def _at_wire_boundary(document: Any, *, copy_input: bool) -> Any:
    """``document`` after :func:`prepare_document_ops`, in containers the load
    may edit: a deep copy with ``copy_input``, else ``document`` itself.

    Under :func:`~.sharing.sharing_expressions` the equal expression nodes of
    the result are one object, unless a pass would treat two occurrences of a
    node differently: a respelling names each site it rewrote, and an operator
    reference is resolved in the scope that holds it. Such a document is shared
    once its references are expanded, in :func:`_load_data`.
    """
    if sharing_is_on():
        shared = share_expressions(document)
        words = vocabulary(shared)
        if not (_respelled(words) or words.keys & _REFERENCE_KEYS or APPLY_OP in words.ops):
            prepare_document_ops(shared, words)
            return shared
    if copy_input:
        document = copy.deepcopy(document)
    prepare_document_ops(document)
    return document


def _load_data(
    data: dict,
    base_path: str,
    metaparameters: dict[str, int] | None,
    file_path: Path | None,
    *,
    copy_input: bool = False,
) -> EsmFile:
    """The pipeline shared by :func:`load_path`, :func:`load_string` and
    :func:`load_document`.

    There used to be ONE ``load(path_or_string_or_dict)`` that sniffed its
    argument: ``os.path.exists(s)`` decided whether a string was a path or
    JSON text. The same call meant a PATH in Julia and Go, JSON TEXT in
    TypeScript and Rust, and here it depended on the filesystem — so the same
    program could change meaning when a file appeared or vanished. The three
    entry points above say which they are.

    The pipeline edits ``data`` in place, at any depth. ``copy_input`` says that
    it belongs to the caller, and the edits go to a copy.
    """

    # Reject removed op spellings (`aggregate`, `arrayop`, the esm 2.0.0 ops)
    # and fields at the wire boundary, ahead of every other pass, so none of
    # them reaches the version gates, the schema or the open rewrite-target tier.
    data = _at_wire_boundary(data, copy_input=copy_input)

    # Strip top-level events (not allowed by schema, but accepted for tooling roundtrip)
    top_continuous_events = data.pop("continuous_events", None) if isinstance(data, dict) else None
    top_discrete_events = data.pop("discrete_events", None) if isinstance(data, dict) else None

    from ._data_source_urls import resolve_data_source_urls
    from .coupling_imports import _reject_impure_coupling_library
    from .lower_expression_templates import (
        _authored_template_names,
        _expand_all,
        _has_template_machinery,
        _lower_expression_templates_kept,
        expand_document,
        marking_template_origins,
    )
    from .solver import (
        reject_solver_external_pre_v13,
        reject_solver_external_unresolved,
        reject_solver_time_span_invalid,
        reject_solver_time_span_pre_v13,
    )
    from .template_imports import (
        apply_scope_injections,
        check_data_source_extents,
        collect_mount_declared_metaparameters,
        document_declares_an_extent,
        extent_bound_index_sets,
        reject_impure_template_library,
        resolve_template_machinery,
    )

    _reject_file_version_gates(data)
    _reject_impure_coupling_library(data)

    # Top-level `expression_templates` beside a component payload is a
    # template-library payload no component can see (esm-spec §9.7.1).
    reject_impure_template_library(data)

    # `solver.external` and `solver.time_span` arrive at esm 1.3.0 (§2.2.4
    # requirement 4); a `${` in `external` is refused rather than expanded
    # (§2.2.6), and a `time_span` whose `end` is not after its `start` -- or
    # whose timestamps name no calendar day, or whose time origin cannot be
    # read -- is refused (§2.2.7). Root only: these fields describe one run, so
    # a mounted document's are not checked. The 1.1.0 gate on the whole block
    # has already run, so a pre-1.1.0 block is reported as such.
    reject_solver_external_pre_v13(data)
    reject_solver_time_span_pre_v13(data)
    reject_solver_external_unresolved(data)
    reject_solver_time_span_invalid(data)

    # esm-spec §8.2.1: resolve every `data_sources[*].source` location against
    # this document's own directory, BEFORE schema validation and before typed
    # coercion, so the typed `DataSourceLocation`, the ingest providers and
    # `emit` all see one resolved form and none of them needs a base directory.
    # Idempotent (the output is scheme-led), so parse -> emit -> parse is stable.
    resolve_data_source_urls(data, base_path)

    # Load and validate against schema. Collect EVERY schema violation (not just
    # the first) and carry them on the raised error, so `validation.validate` can
    # surface one structured `schema_error` per offending node — a JSON-Pointer
    # path + the failing JSON-Schema keyword — instead of collapsing them into a
    # single opaque blob at the document root (CONFORMANCE_SPEC §7.1.2).
    _schema_errors = schema_errors(data)
    if _schema_errors:
        _check_lift_edge_schema(data)
        # The schema refuses a dotted or empty walked key and a dotted
        # independent variable too (`$defs/ComponentKey`, the pattern on
        # `independent_variable`); report each under its own code (esm-spec
        # §4.9.1.3, §4.9.1.5, §4.9.1.6).
        reject_unwalkable_names(data)
        # The human-readable message keeps the original `jsonschema.validate`
        # behaviour: `best_match` descends combinator (`anyOf`/`oneOf`) context to
        # surface the most relevant LEAF error (so the message still names the
        # failing keyword). The full un-collapsed list is carried on the error for
        # `validation.validate` to fan out into per-node structured records.
        primary = jsonschema.exceptions.best_match(_schema_errors)
        exc = SchemaValidationError(str(primary if primary is not None else _schema_errors[0]))
        exc.schema_errors = _schema_errors
        raise exc

    # Check version compatibility
    _check_version_compatibility(data.get("esm", ""))

    # esm-spec §9.7.10 form B: fold any coupling-entry injection map into the
    # named target components' own `expression_template_imports` BEFORE
    # resolution, so the ordinary import resolver + §9.6.3 fixpoint lower the
    # target under the assembler-chosen discretization. The injection map is
    # consumed (does not survive parse → emit). Returns None (fast path) when
    # no coupling entry carries an injection. Form A (subsystem-ref edge) is
    # threaded through subsystem resolution; form C (test) is applied per-run
    # by the PDE runner.
    injected_root = apply_scope_injections(data, [])
    if injected_root is not None:
        data = injected_root

    # Capture the ROOT document's closed metaparameter environment (declared
    # defaults overlaid with the loader-API bindings) BEFORE resolution consumes
    # the `metaparameters` block. This is the scope against which a §4.7 mount
    # edge's binding EXPRESSIONS fold (e.g. `NTGT = NX*NY`, esm-spec §9.7.6).
    root_meta_env: dict[str, int] = {}
    _root_meta_decls = data.get("metaparameters")
    if isinstance(_root_meta_decls, dict):
        for _mn, _md in _root_meta_decls.items():
            if (
                isinstance(_md, dict)
                and isinstance(_md.get("default"), int)
                and not isinstance(_md.get("default"), bool)
            ):
                root_meta_env[str(_mn)] = _md["default"]
    if metaparameters:
        root_meta_env.update({str(k): v for k, v in metaparameters.items()})

    # Top-level `expression_templates` / `metaparameters` are DECLARATIONS
    # (esm-spec §9.7.1), peers of `index_sets` — not `apply_expression_template`
    # call sites. Option A expands the call sites; it does NOT delete the
    # declarations (§9.6.4 rule 5), and they survive `parse -> emit` VERBATIM.
    # Both §9.7 resolution and template lowering consume them, so they must be
    # captured HERE, on the raw document, while they are still visible.
    _raw_expression_templates = copy.deepcopy(data.get("operators") or {})
    _operators_declared = isinstance(data.get("operators"), dict)
    # esm-spec §10.9 `coupling_roles`, captured on the same grounds and written
    # back verbatim: presence of the key is the sole positive identifier of the
    # coupling-library file kind, so dropping it makes a library unrepresentable.
    _raw_coupling_roles = copy.deepcopy(data.get("coupling_roles") or {})
    _raw_metaparameters = copy.deepcopy(data.get("metaparameters") or {})

    # A PURE TEMPLATE LIBRARY — templates and no component — is generic: its
    # metaparameters are bound per import EDGE, not here. Closing them against
    # their defaults and folding the result into `index_sets` would emit
    # `size: 8` where the author wrote `size: "N"`, hard-wiring the library to
    # its default and silently destroying the genericity that makes it a library
    # (re-importing the emitted form with `{"N": 16}` would no longer resize it).
    # That is the same mistake as dropping the registry — a load-time transform
    # applied to a DECLARATION that must survive (§9.6.4 rule 5: a library file
    # MUST round-trip to itself) — so the authored registry is kept. Nothing in
    # the document can consume these sizes: a library declares no model,
    # reaction system or data source.
    #
    # The exception is a caller who BINDS at the loader API (§9.7.6 site 4):
    # `load(lib, metaparameters={"N": 12})` is a request to INSTANTIATE the
    # library at that size, so the fold is what was asked for and the concrete
    # sizes stand.
    _is_pure_library = _operators_declared and not (
        data.get("models") or data.get("reaction_systems") or data.get("data_sources")
    )
    _raw_index_sets = (
        copy.deepcopy(data.get("index_sets") or {})
        if (_is_pure_library and not metaparameters)
        else None
    )

    # Resolve esm-spec §9.7 machinery — template-library imports (depth-first
    # post-order, per-edge metaparameter instantiation), index_sets merge,
    # metaparameter close+fold — BEFORE any validator sees the tree (esm-spec
    # §9.7: "All resolution happens at load, before validation and before the
    # §9.6.3 fixpoint"). Returns None for documents without §9.7 machinery.
    #
    # `mount_declared` is the metaparameter names every document this one MOUNTS
    # declares (§4.7, either form, transitively). It widens the §9.7.6 site-4
    # check: a loader-API binding — which is how a discovered §8.9.4 `extent`
    # arrives — may name a metaparameter the LEAF declares and this document has
    # no reason to restate. The edge forwards it into the leaf's own close, so
    # the name is meaningful; only a name NO document in the assembly declares is
    # the typo the check exists to catch.
    # Guarded: the widening can only matter when the load carries loader-API
    # bindings or the document declares an `extent`. A document with neither
    # pays no extra ref reads — which also keeps a remote `{ref}` from being
    # fetched twice on the ordinary path.
    _mount_declared = (
        collect_mount_declared_metaparameters(data, base_path)
        if (metaparameters or document_declares_an_extent(data))
        else frozenset()
    )
    # §8.9.4, statically: an `extent` naming a metaparameter nobody declares is
    # refused HERE rather than when the source is finally sampled at build.
    #
    # ON THE AUTHORED TREE, and that placement is load-bearing rather than
    # incidental (esm-spec §8.9.4 "When the check is evaluated"). Both this check
    # and `_mount_declared` above read the UNRESOLVED `{ref}` mount edges: a §4.7
    # mount CONSUMES the leaf's `metaparameters` at its edge (§9.7.6 site 3), so
    # once refs are resolved the names a conforming `extent` legitimately reaches
    # are gone. Resolving refs ahead of the root machinery is a legitimate thing
    # to want — a rewrite target inside a mounted component only lowers if the
    # content is spliced in first — so if that ever happens in this binding it
    # must happen BELOW this line, not above it.
    #
    # Moving the check after the close is not the alternative it looks like: the
    # close folds this document's own `index_sets` sizes to integers, which makes
    # `document_is_in_resolved_shape` true for any mount-less document and
    # exempts it, so a single file whose `extent` misspells a metaparameter it
    # declares itself stops being caught. Measured both ways.
    check_data_source_extents(data, base_path, _mount_declared)
    # The template names authored in-file, before resolution merges imports
    # into the blocks: the typed registry keeps them in authored position
    # (esm-spec §9.6.4 rule 5, `_capture_component_templates`).
    _authored_templates = _authored_template_names(data)
    # The axes an `extent` sizes at build (§8.9.4), read before the close
    # folds their metaparameter away: no load-time extent (esm-spec §6.3).
    _extent_bound = extent_bound_index_sets(data)
    resolved = resolve_template_machinery(
        data, base_path, metaparameters=metaparameters, mount_declared=_mount_declared
    )
    if resolved is not None:
        data = resolved

    # Structural validation (runs on the resolved, folded form — §9.6.4)
    _validate_structural(data, file_path=file_path, extent_bound_index_sets=_extent_bound)

    # Run the §9.6.3 rewrite fixpoint under Option B (esm-spec §9.6.4): `match`
    # rules fire and each firing writes a reference to its rule (§9.6.3
    # constraint 7), rules rewrite the template bodies the references reach
    # (§9.6.4 rule 3), and the `apply_expression_template` references and the
    # per-component `expression_templates` registries SURVIVE on the returned
    # tree.
    # The document before the fixpoint, kept for the registries the mounted
    # leaves join (below, after the mounts resolve).
    _pre_lower = data
    if isinstance(data, dict) and data.get("coupling"):
        # A mount writes back the transforms it resolves (`_Received`).
        _pre_lower = {**data, "coupling": [copy.copy(e) for e in data["coupling"]]}
    received = _Received.by_component(_pre_lower)
    data = _lower_expression_templates_kept(data)

    def instantiate_site(expr, component, location):
        return _expand_all(expr, component.get("operators") or {}, location)

    join_document = data if _has_template_machinery(data) else None
    if join_document is not None:
        # Run the checks that need to see a referenced body at its call site
        # against one expression at a time, before building the typed tree.
        _validate_structural(data, file_path=file_path, template_sites=instantiate_site)
    # Capture the per-component registries while the Option-B image still holds
    # them: `expand_document` below strips every `expression_templates` block,
    # and esm-libraries-spec §4.7.5 step 4 requires `flatten` to carry the MERGED
    # registry as a first-class field of the flattened representation. Keyed
    # `"models.<name>"` / `"reaction_systems.<name>"` (the Julia
    # `component_templates` key shape).
    _raw_component_templates = _capture_component_templates(data, _authored_templates)
    # esm 2.4.0 (esm-spec §9.6.5, §9.6.12): a loaded document that keeps a
    # component `operators` block is written with the esm-2.4.0 names, so it
    # declares 2.4.0 or later — the floor `emit_document` stamps (§9.6.4 rule 8).
    if _raw_component_templates and isinstance(data, dict):
        from .lower_expression_templates import _OPERATORS_MIN_ESM, _parse_semver_tuple

        declared = _parse_semver_tuple(data.get("esm"))
        if declared is None or declared < _OPERATORS_MIN_ESM:
            data["esm"] = ".".join(str(v) for v in _OPERATORS_MIN_ESM)
    # esm-spec §9.6.4 Option B: the typed IR / build path (simulate, flatten,
    # codegen) is Expand-at-build (RFC out-of-line-expression-templates §7.7) —
    # call `Expand` once here so `_parse_esm_data` sees the fully-expanded
    # Option-A image (no surviving references, no `expression_templates`
    # blocks); numeric results stay bit-identical. The reference-preserving form
    # travels only into emit (§9.6.4 rule 5, `emit_document`).
    with marking_template_origins():
        data = expand_document(data)
    if sharing_is_on():
        data = share_expressions(data)

    # Parse into ESM objects
    esm_file = _parse_esm_data(data)

    esm_file.expression_templates = _raw_expression_templates
    esm_file.operators_declared = _operators_declared
    esm_file.coupling_roles = _raw_coupling_roles
    esm_file.metaparameters = _raw_metaparameters
    esm_file.component_templates = _raw_component_templates
    if _raw_index_sets is not None:
        esm_file.index_sets = _raw_index_sets

    host_index_sets = dict(esm_file.index_sets)
    lifted = lifted_models(esm_file.models)
    # Resolve top-level model references first so every entry in
    # esm_file.models is a concrete Model (rather than a `{ref: ...}` dict)
    # before resolve_subsystem_refs — which assumes `model.subsystems` exists
    # — walks them. A model imported by reference splices in under its own key,
    # so its flat names `X.<var>` already equal the coupling-edge names. The
    # loader-API metaparameters are threaded in so a §9.7.10 form-A mount edge
    # resolves its leaf's discretization under the loader's grid (NX/NY) even
    # when the edge carries no explicit `bindings` — matching the Julia/Rust
    # single-root-resolve semantics so the SAME file runs identically.
    resolve_model_refs(
        esm_file,
        base_path,
        loader_metaparameters=metaparameters,
        parent_metaparameters=root_meta_env,
        _received=received,
        _defer_sibling_check=True,
    )

    # Resolve subsystem references so subsystems land as concrete Model
    # / ReactionSystem objects (rather than `{ref: ...}` dicts) before the
    # enum-lowering pass walks their expression trees.
    # The loader-API bindings reach this mount form too (§4.7 "Two mount forms,
    # one mechanism"): a leaf mounted as a subsystem gets the same site-4
    # backfill a top-level-mounted leaf gets, so a discovered `extent` sizes its
    # axis at either attachment point.
    resolve_subsystem_refs(
        esm_file,
        base_path,
        loader_metaparameters=metaparameters,
        parent_metaparameters=root_meta_env,
        _host_index_sets=host_index_sets,
        _received=received,
    )
    _refuse_sibling_reads(esm_file, lifted)
    # esm-spec §9.6.4 rule 1: a mounted leaf keeps its references and its
    # definitions join the registry of the top-level component it is mounted
    # under. This binding resolves mounts on the typed tree, after the
    # document's own fixpoint, so the registries are taken again from the
    # document with each mount spliced in as its reference-preserving form
    # (`_attach_mounted_template_form`) and lowered once, which hoists every
    # subsystem block into its top-level component in one merge. Only deferred
    # forms (no template machinery anywhere below) and no machinery here means
    # nothing to merge and no rule to fire.
    if _has_template_machinery(_pre_lower) or _any_mounted_form(esm_file, computed_only=True):
        _shadow = copy.deepcopy(_pre_lower)
        if _splice_mounted_forms(_shadow, esm_file):
            _lowered_shadow = _lower_expression_templates_kept(_shadow)
            join_document = _lowered_shadow
            esm_file.component_templates = _capture_component_templates(
                _lowered_shadow, _authored_templates
            )
            # A component's definitions apply to the content of the models it
            # mounts (esm-spec §9.6.3), which the typed mounts above took from
            # each leaf's own Expand image.
            _graft_rule_rewrites_into_mounts(_pre_lower, _lowered_shadow, esm_file)
            _graft_mounted_receiver_transforms(_pre_lower, _lowered_shadow, esm_file)
            # The esm-2.4.0 floor of an `operators` block (see above), now that
            # the mounts' definitions have joined the registries.
            if esm_file.component_templates:
                from .lower_expression_templates import (
                    _OPERATORS_MIN_ESM,
                    _parse_semver_tuple,
                )

                declared = _parse_semver_tuple(esm_file.version)
                if declared is None or declared < _OPERATORS_MIN_ESM:
                    esm_file.version = ".".join(str(v) for v in _OPERATORS_MIN_ESM)
    if join_document is not None:
        # A mounted call uses the assembly's merged index sets and the lowered
        # registry of its top-level owner, including any host-side rewrites.
        _validate_called_definitions(join_document, instantiate_site)
        _validate_template_joins(
            {**join_document, "index_sets": esm_file.index_sets}, instantiate_site
        )
    _drop_mounted_forms(esm_file)
    # The mounts have merged; the merge bookkeeping does not outlive the load.
    esm_file.data_sources = dict(esm_file.data_sources)
    # esm-spec §4.9.7 over the RESOLVED tree. The structural pass above ran on
    # the authored dict, where a `{"ref"}` mount is not yet a model node, so a
    # cycle through a mounted model or subsystem is only visible now.
    if _has_unmounted_refs(data):
        _refuse_circular_dependency(esm_file)
        _refuse_variable_bounds(esm_file)

    # Lower `enum` op nodes to `const` integers using the file's `enums` block
    # (esm-spec §9.3). Runs after subsystem resolution so every expression
    # tree — including those in resolved subsystems — sees the integer values.
    # The MUTATING twin: `lower_enums` is pure (API_SPEC.md §8 item 15) and
    # returns a new document, but subsystem resolution just above may have
    # aliased Model / ReactionSystem objects into places that must see the
    # lowered trees, so the load path lowers `esm_file` in place.
    from .enums import lower_enums_mut

    lower_enums_mut(esm_file)

    if join_document is not None:
        from .lower_expression_templates import _variable_map_transforms
        from .template_imports import _collect_apply_names

        for idx, entry, _ in _variable_map_transforms(join_document):
            source = entry["transform"]
            if _collect_apply_names([], source):
                edge = esm_file.coupling[idx]
                assert isinstance(edge, VariableMapCoupling) and edge.transform is not None
                edge._transform_source = (entry["to"], source, copy.deepcopy(edge.transform))

    # Append top-level events that were stripped earlier
    if top_continuous_events:
        for ev in top_continuous_events:
            esm_file.events.append(_parse_continuous_event(ev))
    if top_discrete_events:
        for ev in top_discrete_events:
            esm_file.events.append(_parse_discrete_event(ev))

    return esm_file


def _find_op(node: object, op: str, at: str = "") -> str | None:
    """Path of the first node carrying ``"op": <op>``, or ``None``."""
    if isinstance(node, dict):
        if node.get("op") == op:
            return at
        for key, child in node.items():
            hit = _find_op(child, op, f"{at}/{pointer_token(key)}")
            if hit is not None:
                return hit
    elif isinstance(node, list):
        for i, child in enumerate(node):
            hit = _find_op(child, op, f"{at}/{i}")
            if hit is not None:
                return hit
    return None


#: The ops that arrive at esm 2.6.0 (esm-spec §4.2 "Version gate").
SPECIAL_FUNCTION_OPS = frozenset({"gamma", "loggamma", "erf", "erfc"})


def _find_special_function(node: object, at: str = "") -> tuple[str, str] | None:
    """Path and op of the first node (pre-order) whose ``op`` is one of
    :data:`SPECIAL_FUNCTION_OPS`, or ``None``."""
    if isinstance(node, dict):
        op = node.get("op")
        if isinstance(op, str) and op in SPECIAL_FUNCTION_OPS:
            return at, op
        for key, child in node.items():
            hit = _find_special_function(child, f"{at}/{pointer_token(key)}")
            if hit is not None:
                return hit
    elif isinstance(node, list):
        for i, child in enumerate(node):
            hit = _find_special_function(child, f"{at}/{i}")
            if hit is not None:
                return hit
    return None


def _declares_below(data: object, version: tuple[int, int]) -> bool:
    """Does ``data`` declare an ``esm`` version whose (major, minor) is below
    ``version``? False when it declares none or one that does not parse."""
    from .solver import _declared_minor

    declared = _declared_minor(data) if isinstance(data, dict) else None
    return declared is not None and declared < version


def _version_below_v11(data: object) -> bool:
    """Does ``data`` declare an ``esm`` version below 1.1.0?"""
    if not isinstance(data, dict):
        return False
    esm = data.get("esm")
    if not isinstance(esm, str):
        return False
    parts = esm.split(".")
    try:
        major, minor = int(parts[0]), int(parts[1])
    except (IndexError, ValueError):
        return False
    return (major, minor) < (1, 1)


class EsmDeprecationWarning(UserWarning):
    """A deprecated ESM construct was accepted.

    Subclasses :class:`UserWarning`, not :class:`DeprecationWarning`, on
    purpose: Python filters ``DeprecationWarning`` outside ``__main__``, so a
    library-issued one is invisible to exactly the users who need it — the four
    other bindings all print unconditionally.
    """


def deprecated_records_per_sample_sites(file: EsmFile) -> list[str]:
    """The JSON pointers at which a loaded document writes the deprecated
    ``records_per_sample`` (esm-spec §8.3, §8.5.1; removed at esm 3.0.0),
    sorted by plain string order:
    ``/data_sources/<S>/temporal/records_per_sample`` and
    ``/models/<M>[/subsystems/<S>...]/variables/<v>/update[/<i>]/from/records_per_sample``
    and
    ``/reaction_systems/<R>[/subsystems/<S>...]/parameters/<p>/update[/<i>]/from/records_per_sample``
    (``/<i>`` only for an array-form ``update``). Mounted components are walked
    at the place they are mounted. The top-level loaders warn once, naming
    these, when the list is non-empty."""
    sites: list[str] = []
    for sname, source in (file.data_sources or {}).items():
        temporal = getattr(source, "temporal", None)
        if temporal is not None and getattr(temporal, "records_per_sample", None) is not None:
            sites.append(f"/data_sources/{pointer_token(sname)}/temporal/records_per_sample")

    def walk(model: Any, pointer: str) -> None:
        if isinstance(model, ReactionSystem):
            decls = [(p.name, p) for p in model.parameters]
            section = "parameters"
        else:
            decls = list((getattr(model, "variables", None) or {}).items())
            section = "variables"
        for vname, var in decls:
            update = getattr(var, "update", None)
            if update is None:
                continue
            rules = (
                [(f"/{i}", r) for i, r in enumerate(update)]
                if isinstance(update, list)
                else [("", update)]
            )
            for suffix, rule in rules:
                binding = getattr(rule, "from_source", None)
                if binding is not None and getattr(binding, "records_per_sample", None) is not None:
                    sites.append(
                        f"{pointer}/{section}/{pointer_token(vname)}/update{suffix}"
                        "/from/records_per_sample"
                    )
        for sub_name, sub in (getattr(model, "subsystems", None) or {}).items():
            walk(sub, f"{pointer}/subsystems/{pointer_token(sub_name)}")

    for mname, model in (file.models or {}).items():
        walk(model, f"/models/{pointer_token(mname)}")
    for rname, rs in (file.reaction_systems or {}).items():
        walk(rs, f"/reaction_systems/{pointer_token(rname)}")
    return sorted(sites)


def _warn_deprecated_records_per_sample(file: EsmFile) -> None:
    """One ``deprecated_records_per_sample`` warning per top-level load (refs
    mounted) when the document writes the deprecated field anywhere. Called
    only by the public loaders, never by a nested (ref-mounted) load."""
    sites = deprecated_records_per_sample_sites(file)
    if not sites:
        return
    warnings.warn(
        "deprecated_records_per_sample: `records_per_sample` is deprecated and is "
        "removed at esm 3.0.0; the number of records a data-fed parameter receives is "
        "said by its record shape, two when its first axis is an interval index set "
        'with "records": true (esm-spec §8.5.1). Written at: ' + ", ".join(sites) + ".",
        EsmDeprecationWarning,
        stacklevel=3,
    )


#: Ops removed at esm 2.0.0, rejected BY NAME with ``removed_op``. Each is a
#: well-formed identifier, so the open rewrite-target tier (esm-spec §4.2) would
#: otherwise admit it and the document would fail much later as
#: ``unlowered_operator``.
_REMOVED_OPS_2_0_0: frozenset[str] = frozenset(
    op for op, version in op_registry.REMOVED_OPS.items() if version == "2.0.0"
)

#: The codemod a ``removed_op`` message points at.
_CODEMOD_HINT = (
    "Run the codemod (`python -m earthsci_ast.migrate`) to rewrite the document to "
    "esm 2.0.0 (`aggregate` -> `faq`, removed ops -> esm:std/... templates)."
)


def _find_removed(node: object, at: str = "") -> tuple[str, str, str] | None:
    """The first removed construct in ``node``, as ``(kind, name, path)``:
    ``("op", <op>, <path>)`` for a node whose ``op`` is in
    :data:`_REMOVED_OPS_2_0_0`, ``("field", "function_tables", <path>)`` for a
    ``function_tables`` key (top-level or on a component). ``None`` if there is
    none."""
    if isinstance(node, dict):
        op = node.get("op")
        if isinstance(op, str) and op in _REMOVED_OPS_2_0_0:
            return ("op", op, at)
        if "function_tables" in node:
            return ("field", "function_tables", f"{at}/function_tables")
        for key, child in node.items():
            hit = _find_removed(child, f"{at}/{pointer_token(key)}")
            if hit is not None:
                return hit
    elif isinstance(node, list):
        for i, child in enumerate(node):
            hit = _find_removed(child, f"{at}/{i}")
            if hit is not None:
                return hit
    return None


def reject_removed_constructs(data: object) -> None:
    """Raise ``removed_op`` (a :class:`ParseError` carrying ``code``) for the
    first op or field ``data`` spells that the format has removed: ``arrayop``
    (esm 0.8.0); the ops in :data:`_REMOVED_OPS_2_0_0` and the
    ``function_tables`` block (esm 2.0.0). The message names the op or field
    and its node path."""
    path = _find_op(data, "arrayop")
    if path is not None:
        err = ParseError(
            f'removed_op at {path}: \'"op": "arrayop"\' was removed at esm 0.8.0 and is '
            'not a deprecated alias; use \'"op": "faq"\' (the Functional Aggregate Query '
            "node). See docs/content/rfcs/faq-node-rename.md."
        )
        err.code = REMOVED_OP
        raise err
    hit = _find_removed(data)
    if hit is None:
        return
    kind, name, at = hit
    what = f'\'"op": "{name}"\'' if kind == "op" else f"the `{name}` block"
    err = ParseError(f"removed_op at {at or '/'}: {what} was removed at esm 2.0.0. {_CODEMOD_HINT}")
    err.code = REMOVED_OP
    raise err


# ---------------------------------------------------------------------------
# esm 2.4.0 "one operator type": old spellings read at the wire boundary
# (esm-spec §9.6.12 "Old names (no refusal)", §4.2 "Reading earlier documents")
# ---------------------------------------------------------------------------

#: Old field spelling -> new (warning ``deprecated_field``).
_DEPRECATED_FIELDS: tuple[tuple[str, str], ...] = (
    ("expression_templates", "operators"),
    ("expression_template_imports", "operator_imports"),
)
#: The old op spelling of the reference node (warning ``deprecated_op``).
_OLD_APPLY_OP = "apply_expression_template"
#: The other spellings of the spatial derivative (warning ``deprecated_op``).
_PARTIAL_SPELLINGS = frozenset({"δ", "∂"})


def _old_spelling_name_maps() -> frozenset[str]:
    """Objects whose keys are author-chosen names, not fields: a field spelling
    is never renamed among them (a variable may be called
    ``expression_templates``)."""
    from .template_imports import _NAME_KEYED_MAP_KEYS

    return _NAME_KEYED_MAP_KEYS | {
        "models",
        "reaction_systems",
        "data_sources",
        "index_sets",
        "enums",
        "metaparameters",
        "domains",
        "coupling_roles",
    }


def _rename_field_inplace(node: dict, old: str, new: str) -> bool:
    """Rename the key ``old`` of ``node`` to ``new`` in place, keeping its
    position. Both spellings in one object is ``operator_invalid_definition``:
    there is nothing to choose between silently."""
    if old not in node:
        return False
    if new in node:
        raise ExpressionTemplateError(
            OPERATOR_INVALID_DEFINITION,
            f"an object carries both `{old}` and its esm-2.4.0 spelling `{new}`; "
            f"write only `{new}` (esm-spec §9.6.12)",
        )
    items = list(node.items())
    node.clear()
    for k, v in items:
        node[new if k == old else k] = v
    return True


def _document_iv_rename(doc: object) -> str | None:
    """The document's own renamed independent variable
    (``domain.independent_variable`` when declared and not ``"t"``), or ``None``
    (esm-spec §4.2 "The derivative axis")."""
    if not isinstance(doc, dict):
        return None
    dom = doc.get("domain")
    if not isinstance(dom, dict):
        return None
    iv = dom.get("independent_variable")
    return iv if isinstance(iv, str) and iv != "t" else None


def _old_spellings_walk(
    node: object,
    at: str,
    namemap: bool,
    params: frozenset[str] | None,
    name_maps: frozenset[str],
    fsites: list[str],
    osites: list[str],
    iv: str | None = None,
) -> None:
    if isinstance(node, dict):
        if not namemap:
            for old, new in _DEPRECATED_FIELDS:
                if _rename_field_inplace(node, old, new):
                    fsites.append(f"{at}/{pointer_token(new)} ({old})")
            op = node.get("op")
            if isinstance(op, str):
                if op == _OLD_APPLY_OP:
                    node["op"] = "apply_operator"
                    osites.append(f"{at} ({op})")
                elif op in _PARTIAL_SPELLINGS:
                    node["op"] = "partial"
                    osites.append(f"{at} ({op})")
                elif op == "D":
                    w = node.get("wrt")
                    is_param = isinstance(w, str) and params is not None and w in params
                    if w is not None and iv is not None and w == iv and not is_param:
                        # esm-spec §4.2 "The derivative axis": a `wrt` naming the
                        # document's renamed independent variable is the time
                        # derivative, read with the literal axis (no warning).
                        node["wrt"] = "t"
                    elif (
                        w is not None
                        and w != "t"
                        and not (isinstance(w, str) and params is not None and w in params)
                    ):
                        node["op"] = "partial"
                        osites.append(f"{at} (D)")
        for k, v in node.items():
            if not isinstance(v, (dict, list)):
                continue
            ks = str(k)
            here = f"{at}/{pointer_token(ks)}"
            if not namemap and ks == "operators" and isinstance(v, dict):
                # A definition block: each entry's own params decide a `D` whose
                # `wrt` names one of them (decided per instance, §9.6.4 rule 3).
                for dn, dv in v.items():
                    if not isinstance(dv, (dict, list)):
                        continue
                    p = dv.get("params") if isinstance(dv, dict) else None
                    P = (
                        frozenset(x for x in p if isinstance(x, str))
                        if isinstance(p, list)
                        else None
                    )
                    _old_spellings_walk(
                        dv,
                        f"{here}/{pointer_token(dn)}",
                        False,
                        P,
                        name_maps,
                        fsites,
                        osites,
                        iv,
                    )
                continue
            _old_spellings_walk(
                v, here, (not namemap) and ks in name_maps, params, name_maps, fsites, osites, iv
            )
    elif isinstance(node, list):
        for i, v in enumerate(node):
            if isinstance(v, (dict, list)):
                _old_spellings_walk(v, f"{at}/{i}", False, params, name_maps, fsites, osites, iv)


def rewrite_old_spellings(data: object) -> tuple[list[str], list[str]]:
    """esm 2.4.0 (esm-spec §9.6.12, §4.2): read the spellings an earlier
    document wrote, IN PLACE, on every document a load touches, never refusing
    one:

    - the field ``expression_templates`` as ``operators`` and
      ``expression_template_imports`` as ``operator_imports``, keeping the key's
      position, wherever a field of that name appears (never among the keys of
      a name-keyed map);
    - the op ``apply_expression_template`` as ``apply_operator``, and the
      spatial derivative — a ``D`` whose ``wrt`` is present and is not the
      literal ``"t"``, and the spellings ``δ`` and ``∂`` — as ``partial``,
      every other field kept. A ``D`` whose ``wrt`` is one of the enclosing
      definition's ``params`` is left as written: it is decided per definition
      instance (§9.6.4 rule 3, ``template_instances._instance_partial``).
    - a ``D`` whose ``wrt`` names the document's own renamed independent
      variable (``domain.independent_variable``, a string other than ``"t"``)
      as the time derivative ``wrt: "t"`` (esm-spec §4.2 "The derivative
      axis"), with no warning and no site.

    Returns ``(field sites, op sites)``, each ``<pointer> (<old spelling>)``.
    Idempotent: a second pass finds nothing."""
    fsites: list[str] = []
    osites: list[str] = []
    _old_spellings_walk(
        data, "", False, None, _old_spelling_name_maps(), fsites, osites, _document_iv_rename(data)
    )
    return fsites, osites


def _warn_old_spellings(
    fsites: list[str], osites: list[str], isites: list[str] | tuple[str, ...] = ()
) -> None:
    """One ``deprecated_field`` and one ``deprecated_op`` warning per document,
    each naming every site it read. ``isites`` are the models whose deprecated
    ``initialization_equations`` block was rewritten (esm-spec §11.4.4)."""
    if fsites or isites:
        parts = []
        if fsites:
            parts.append(
                "the fields `expression_templates` and `expression_template_imports` are "
                "read as `operators` and `operator_imports` (esm 2.4.0, esm-spec §9.6.12)"
            )
        if isites:
            parts.append(
                "`initialization_equations` is rewritten into `ic` equations in `equations` "
                "(every unknown w read as ic(w), every D(w) as ic(D(w))), or into `guesses` "
                "for a model with no time derivative, and an initial condition of a "
                "parameter into its `default` (esm 2.5.0, esm-spec §11.4.4)"
            )
        warnings.warn(
            f"{DEPRECATED_FIELD}: "
            + "; ".join(parts)
            + ". Read at: "
            + ", ".join([*fsites, *isites])
            + ".",
            EsmDeprecationWarning,
            stacklevel=4,
        )
    if osites:
        warnings.warn(
            f"{DEPRECATED_OP}: `apply_expression_template` is read as `apply_operator`, "
            "and a spatial `D` (and `δ`, `∂`) as `partial` (esm 2.4.0, esm-spec §4.2, "
            "§9.6.12). Rewritten at: " + ", ".join(osites) + ".",
            EsmDeprecationWarning,
            stacklevel=4,
        )


def _has_old_spellings(x: object) -> bool:
    words = vocabulary(x)
    return _spells_old(words) or "initialization_equations" in words.keys


def wire_old_spellings(raw: Any) -> Any:
    """``raw`` itself when it spells nothing an earlier document wrote
    (esm-spec §9.6.12, §4.2), else a deep copy read through
    :func:`rewrite_old_spellings` (with its warnings). For entry points a
    caller may reach without the load's wire boundary
    (``lower_expression_templates``, ``resolve_template_machinery``)."""
    if not isinstance(raw, dict) or not _has_old_spellings(raw):
        return raw
    doc = copy.deepcopy(raw)
    fsites, osites = rewrite_old_spellings(doc)
    _warn_old_spellings(fsites, osites, migrate_initialization_equations(doc))
    return doc


def _rewrite_deprecated(node: object, at: str, sites: list[str]) -> None:
    if isinstance(node, dict):
        op = node.get("op")
        args = node.get("args")
        if (
            isinstance(op, str)
            and op in op_registry.DEPRECATED_OPS
            and isinstance(args, list)
            and len(args) == op_registry.DEPRECATED_OP_ARITY[op]
        ):
            node["op"] = op_registry.DEPRECATED_OPS[op]
            sites.append(f"{at} ({op})")
        elif (
            op == "broadcast"
            and node.get("fn") == "neg"
            and isinstance(args, list)
            and len(args) == op_registry.DEPRECATED_OP_ARITY["neg"]
        ):
            # `neg` is strictly unary, so a broadcast of it with any other
            # operand count keeps its arity error (`invalid_broadcast_fn`).
            node["fn"] = "-"
            sites.append(f"{at} (broadcast fn neg)")
        for key, child in node.items():
            _rewrite_deprecated(child, f"{at}/{pointer_token(key)}", sites)
    elif isinstance(node, list):
        for i, child in enumerate(node):
            _rewrite_deprecated(child, f"{at}/{i}", sites)


def rewrite_deprecated_ops(data: object) -> list[str]:
    """Rewrite the deprecated op spellings in ``data`` IN PLACE (esm-spec §4.2
    "Deprecated ops") and return one site per rewritten node, in pre-order:
    its RFC 6901 JSON pointer (``""`` for the root) followed by the spelling it
    had, as ``<pointer> (neg)``, ``<pointer> (pow)`` or ``<pointer> (broadcast
    fn neg)`` — the format every binding's ``deprecated_op`` warning uses.
    ``neg`` with one operand becomes unary ``-``, ``pow`` with two becomes
    ``^``, and a one-operand ``broadcast`` whose ``fn`` is ``neg`` gets
    ``fn: "-"``. Every other field is kept. A use with the wrong operand count
    is left as written, so its arity error is unchanged."""
    sites: list[str] = []
    _rewrite_deprecated(data, "", sites)
    return sites


def _warn_deprecated_ops(sites: list[str]) -> None:
    """The one ``deprecated_op`` warning for a document, naming every site."""
    if not sites:
        return
    warnings.warn(
        f"{DEPRECATED_OP}: the deprecated op spellings `neg` (write unary `-`) and "
        "`pow` (write `^`) were rewritten on load; they will be removed in a later "
        'major version (esm-spec §4.2 "Deprecated ops"). Rewritten at: ' + ", ".join(sites) + ".",
        EsmDeprecationWarning,
        stacklevel=4,
    )


def _pde_system_kind_sites(models: object, at: str, sites: list[str]) -> None:
    if not isinstance(models, dict):
        return
    for name, model in models.items():
        if not isinstance(model, dict):
            continue
        here = f"{at}/{pointer_token(name)}"
        if model.get("system_kind") == "pde":
            sites.append(f"{here}/system_kind")
        _pde_system_kind_sites(model.get("subsystems"), f"{here}/subsystems", sites)


def deprecated_system_kind_sites(data: object) -> list[str]:
    """The JSON pointer of every model ``system_kind`` field in ``data`` that
    declares ``"pde"`` (deprecated at esm 2.4.0), in document order."""
    sites: list[str] = []
    if isinstance(data, dict):
        _pde_system_kind_sites(data.get("models"), "/models", sites)
    return sites


def _warn_deprecated_system_kind(sites: list[str]) -> None:
    """The one ``deprecated_system_kind`` warning for a document, naming every
    model that declares ``system_kind: "pde"``. The field is kept as written;
    classification treats it as absent."""
    if not sites:
        return
    warnings.warn(
        f'{DEPRECATED_SYSTEM_KIND}: the system_kind value "pde" is deprecated '
        "(esm 2.4.0) and ignored; the model is treated as its derived kind "
        "(esm-spec §6.3.1). Declared at: " + ", ".join(sites) + ".",
        EsmDeprecationWarning,
        stacklevel=4,
    )


#: Keys whose value a load resolves in the scope of the component holding them.
_REFERENCE_KEYS = frozenset({"operators", "operator_imports"})


def _spells_old(words: Vocabulary) -> bool:
    """Whether :func:`rewrite_old_spellings` could find something to rewrite."""
    return (
        words.derivative_off_time
        or not words.ops.isdisjoint({_OLD_APPLY_OP, *_PARTIAL_SPELLINGS})
        or not words.keys.isdisjoint(old for old, _new in _DEPRECATED_FIELDS)
    )


def _spells_deprecated_op(words: Vocabulary) -> bool:
    """Whether :func:`rewrite_deprecated_ops` could find something to rewrite."""
    return words.broadcasts_neg or not words.ops.isdisjoint(op_registry.DEPRECATED_OPS)


def _respelled(words: Vocabulary) -> bool:
    """Whether the wire boundary could write to an expression node."""
    return _spells_old(words) or _spells_deprecated_op(words)


def prepare_document_ops(data: object, words: Vocabulary | None = None) -> None:
    """The wire boundary for expression-node ``op`` spellings, applied to EVERY
    document — root, ``{ref}``-loaded child, template library, coupling library.

    Two steps, in this order:

    1. Removed constructs are rejected BY NAME with ``removed_op``
       (:func:`reject_removed_constructs`): ``arrayop`` (esm 0.8.0), and at esm
       2.0.0 the ``aggregate`` alias of ``faq``, ``fn``, ``table_lookup``,
       ``skolem``, ``rank``,
       ``intersect_polygon``, ``polygon_intersection_area``, ``argmin``,
       ``argmax`` and the ``function_tables`` block. Each op is a well-formed
       identifier, so esm-spec §4.2 would otherwise admit it as an OPEN
       rewrite-target op: the document would load silently and fail much later
       as ``unlowered_operator``, or never.
    2. The esm-2.3 spellings are read as the esm-2.4.0 ones, IN PLACE
       (esm-spec §9.6.12, §4.2, :func:`rewrite_old_spellings`):
       ``expression_templates`` / ``expression_template_imports`` as
       ``operators`` / ``operator_imports`` (one ``deprecated_field``
       warning), ``apply_expression_template`` as ``apply_operator`` and a
       spatial ``D`` (and ``δ``, ``∂``) as ``partial`` (one ``deprecated_op``
       warning). Then deprecated op spellings are rewritten IN PLACE (esm-spec
       §4.2 "Deprecated ops", :func:`rewrite_deprecated_ops`): ``neg`` to unary
       ``-``, ``pow`` to ``^``, a ``broadcast`` ``fn`` of ``neg`` to ``-``,
       with one ``deprecated_op`` warning for the document naming every site.
    3. The ``faq`` version gate — ``faq`` arrives at esm 1.1.0 (esm-spec
       §2.2.4, same rule as the top-level ``solver`` block).
    4. The special-function version gate — ``gamma``, ``loggamma``, ``erf``
       and ``erfc`` arrive at esm 2.6.0 (esm-spec §4.2 "Version gate").

    It also issues the one ``deprecated_system_kind`` warning for a document
    whose models declare ``system_kind: "pde"`` (deprecated at esm 2.4.0).

    ``words`` is the document's :func:`~.sharing.vocabulary`, read here when
    not given. Each step walks the document for its exact sites only when the
    vocabulary holds a spelling the step looks for.

    See ``docs/content/rfcs/faq-node-rename.md``.
    """
    if words is None:
        words = vocabulary(data)
    if (
        "arrayop" in words.ops
        or "function_tables" in words.keys
        or not words.ops.isdisjoint(_REMOVED_OPS_2_0_0)
    ):
        reject_removed_constructs(data)
    fsites, osites = rewrite_old_spellings(data) if _spells_old(words) else ([], [])
    # esm 2.5.0 (esm-spec §11.4.4): a deprecated `initialization_equations`
    # block is rewritten into `ic` equations (or `guesses`), after the op
    # spellings so a spatial `D` is already `partial`.
    isites = migrate_initialization_equations(data)
    _warn_old_spellings(fsites, osites, isites)
    if "ic" in words.ops or isites:
        check_ic_arguments(data)
    if _spells_deprecated_op(words):
        _warn_deprecated_ops(rewrite_deprecated_ops(data))
    _warn_deprecated_system_kind(deprecated_system_kind_sites(data))
    if "faq" in words.ops and _version_below_v11(data):
        faq_at = _find_op(data, "faq")
        declared = data.get("esm") if isinstance(data, dict) else None
        raise ParseError(
            f"faq_version_too_old at {faq_at}: the `faq` op arrives at esm 1.1.0; file "
            f"declares {declared}. Raise the declared version. "
            "See docs/content/rfcs/faq-node-rename.md."
        )
    if not words.ops.isdisjoint(SPECIAL_FUNCTION_OPS) and _declares_below(data, (2, 6)):
        special_at = _find_special_function(data)
        assert special_at is not None
        path, op = special_at
        declared = data.get("esm") if isinstance(data, dict) else None
        error = ParseError(
            f"special_function_version_too_old at {path}: the `{op}` op arrives at esm "
            f"2.6.0; file declares {declared}. Raise the declared version."
        )
        error.code = SPECIAL_FUNCTION_VERSION_TOO_OLD
        raise error
