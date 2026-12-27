"""
NumPy AST interpreter for array/tensor expression nodes.

This module provides a recursive evaluator for the ESM expression AST that
returns NumPy scalars or ndarrays. It is the Python counterpart of the Rust
``ndarray`` runtime and the Julia ``SymbolicUtils.ArrayOp`` path, and is used
by :mod:`earthsci_ast.simulation` when the flattened system contains any
array op (``faq``, ``makearray``, ``index``, ``broadcast``, ``reshape``,
``transpose``, ``concat``).

Design notes
------------
- The evaluator is driven by a tiny context containing the current state,
  parameters, observed values, and the flat-state layout (``{name: slice}``
  plus ``{name: shape}``). It views slices of the flat state vector as
  ndarrays of the appropriate shape.
- Index symbols inside an ``faq`` body are threaded through a ``locals``
  dict. The body is evaluated once per point in the output box; results are
  assembled into an output ndarray.
- Simple contraction bodies such as ``index(A, i, k) * index(B, k, j)`` are
  folded over a broadcast product box in :func:`_eval_faq_vectorized`. Join-gated products with
  an invariant prefix can reuse it via :func:`_eval_faq_operator_cached`.
- Shapes are 1-based to match the schema's Julia heritage. When reading an
  element ``u[i]`` we subtract 1 from the declared integer index.
"""

from __future__ import annotations

import functools
import math
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass, field, replace
from typing import Any, Callable

import numpy as np

from . import broad_phase, op_registry, recurrence, special_functions
from . import compiler as _compiler
from .cadence import Partition
from .cadence import partition as _partition_model
from .cell_reads import CellReader, UnreadableCellError
from .classification import faq_loop_symbols
from .error_handling import (
    FLOAT_JOIN_KEY,
    JOIN_KEY_KIND,
    RECURRENCE_NOT_WELLFOUNDED,
    UNEVALUABLE_OPERATOR,
)
from .errors import EarthSciAstError
from .esm_types import ARRAY_OPS, Expr, ExprNode
from .expr_walk import any_child, iter_children, iter_free_names, walk_once
from .index_ranges import expand_range as _expand_range
from .index_ranges import index_values, is_empty_region, makearray_extents, region_value_axes

Shape = tuple[int, ...]


# --- Named interpreter limits (were scattered magic numbers) ---


@dataclass
class EvalContext:
    """Runtime data passed to each recursive evaluation step."""

    state_layout: dict[str, slice]
    state_shapes: dict[str, Shape]
    param_values: dict[str, float]
    observed_values: dict[str, float]
    y: np.ndarray
    t: float
    locals: dict[str, int] = field(default_factory=dict)
    # Document-scoped index-set registry (RFC semiring-faq-unified-ir §5.2),
    # keyed by name. Used to resolve faq range references of the
    # form {"from": <name>}. Empty ⇒ no named sets are declared.
    index_sets: dict[str, Any] = field(default_factory=dict)
    # Materialized ARRAY-valued observeds, keyed by (flattened) name, readable as
    # a bare symbol or through `index`. Empty ⇒ none materialized yet.
    derived_rings: dict[str, np.ndarray] = field(default_factory=dict)
    # Build-time value-invention derived-index-set extents (RFC §6.1 / §5.5),
    # keyed by the producing aggregate's `id` (the `from_faq` target). Populated
    # ONCE at setup by `value_invention.materialize_value_invention` — the
    # `distinct` engine runs off the per-step hot path and hands its
    # distinct-set cardinality here. A `kind:"derived"` set whose `from_faq` is
    # here resolves to the dense extent `[1, n]`. Empty ⇒ none.
    derived_extents: dict[str, int] = field(default_factory=dict)
    # Externally-injected read-only input arrays (RFC pure-io-data-loaders §4.3),
    # keyed by the flattened observed-array symbol (e.g. ``ERA5.pl.u``). The
    # simulator executes each data loader at its cadence and binds the resulting
    # array here so a consumer equation that referenced the loader field (via a
    # coupling edge) resolves it as a value. Distinct from ``derived_rings``
    # (computed per step from observed equations): these are inputs, refreshed
    # only at cadence boundaries, so the RHS is pure within a segment. Empty ⇒ no
    # data-loader fields are bound. See `simulation._simulate_with_loaders`.
    input_arrays: dict[str, np.ndarray] = field(default_factory=dict)
    # Names in ``input_arrays`` whose value is DECLARED axis-valued — bound to
    # an index-set axis by construction, not by inspecting the runtime array:
    # the engine-derived pushdown products (the ``member_factor`` feedback
    # vectors and gated compact slabs, simulation_array hooks 1–2). The
    # bare-reference scalarisation in :func:`_resolve_symbol` must never
    # collapse these: a derived set with exactly ONE member yields a size-1
    # member-factor vector that is still an axis, and collapsing it to a float
    # breaks the generated ``index(F, index(<member_factor>, c))`` gathers.
    # A name NOT listed keeps the value-based behaviour (a genuine scalar
    # loader field referenced bare resolves to its value). Empty ⇒ no
    # engine-derived axis-valued inputs are bound.
    axis_valued_input_names: frozenset[str] = field(default_factory=frozenset)
    # Keyed-factor scope map (esm-spec §5.4 / RFC semiring-faq-unified-ir §5.2):
    # a RAGGED index set's `offsets` / `values` keyed factors bind by BARE name
    # in the model scope (the grids' wiring contract), but flattening prefixes
    # every variable with its owning component path ("nEdgesOnCell" →
    # "Divergence.nEdgesOnCell") while the document-scoped index-set registry
    # keeps the authored bare name. This maps each bare factor name to the
    # in-scope (possibly namespaced) variable that backs it — built ONCE at
    # setup by :func:`ragged_factor_scope` (exact name wins; else the unique
    # dot-suffix match at the shallowest namespace depth; ambiguity keeps the
    # bare name so the existing unresolved-symbol error surfaces). Empty ⇒ bare
    # names resolve as-is (the pre-namespacing behaviour, byte-identical).
    factor_scope: dict[str, str] = field(default_factory=dict)
    # Reusable invariant product prefixes for join-gated contractions during
    # cadence rebuilds, keyed by aggregate node id. The current field and join
    # determine which terms are folded on each evaluation. Single-shot builds
    # leave this as None and use the general gated reduction.
    op_cache: dict[int, Any] | None = None
    # Names materialized in the loader-invariant partition during the build.
    # Every gather in a cached prefix must read one of these names.
    invariant_names: frozenset[str] = field(default_factory=frozenset)
    # FIRST declared shape INDEX SET of each document array, keyed by the
    # (flattened) variable name.
    # A §5.5.6 ``join.overlap`` gate names its envelope FACTORS, not loop
    # symbols, and resolves each side to a range symbol through the first
    # factor's declared shape's FIRST axis — rank-agnostic on purpose, so an
    # arity-1 ``[pos, verts, coord]`` ring factor resolves like a 1-D column
    # (CONFORMANCE_SPEC §5.5.6; the Julia geometry-setup resolver applies the
    # same first-axis rule). Variables with no named first axis are absent.
    # Empty ⇒ no overlap gate can resolve, which is exactly the fail-closed
    # behaviour a document without one wants.
    var_index_sets: dict[str, str] = field(default_factory=dict)
    # The partially materialized array of the recurrence currently sweeping, if
    # any (esm-spec §4.3.1.1). An `index` gather whose operand names
    # ``recur.name`` resolves HERE — before state, observed, parameters and
    # loader inputs — because during the sweep the array exists nowhere else;
    # and unlike every other gather channel it resolves FAIL-CLOSED, never
    # falling back on the §5.5.5 zero ghost.
    #
    # ``None`` on every path in the runtime except the sweep itself, which is
    # what makes the construct cost nothing for a document that does not use it:
    # one ``is None`` test on the `index` fast path and one on each reordering
    # array path's entry gate.
    recur: Any = None
    # Per-variable declared ``element_type`` (esm-spec §11.3.1), keyed by the
    # flattened variable name; a name absent here follows the document's. Read
    # by the recurrence sweep, whose carried value is a cell of the variable
    # being defined and so must be rounded to that variable's precision at EVERY
    # cell of the fold (CONFORMANCE_SPEC §5.19.3a). Empty ⇒ no variable declares
    # its own precision, which is every document that does not say otherwise.
    element_types: dict[str, str] = field(default_factory=dict)
    # Names of the observeds defined by a ``const`` array (esm-spec §4.3.3). An
    # ``index`` on one of them, or on a ``const`` literal written inline, is a
    # const-array gather: an out-of-range index raises
    # ``E_TREEWALK_CONSTARRAY_OOB`` (CONFORMANCE_SPEC §5.5.5).
    const_array_names: frozenset[str] = field(default_factory=frozenset)
    const_array_boundaries: Mapping[str, Sequence[str]] = field(default_factory=dict)
    # Ranges of active Cartesian vector loops, for indexed FAQs that capture them.
    index_box: dict[str, Sequence[int]] = field(default_factory=dict)
    # Local to one evaluation of the eager operations sharing an operand.
    shared_values: dict[int, Any] | None = None


def ragged_factor_scope(
    index_sets: dict[str, Any] | None,
    var_names: Sequence[str],
) -> dict[str, str]:
    """Map each ragged set's bare keyed-factor name to its in-scope variable.

    Mirrors the Julia tree-walk ``_factor_scope`` (tree_walk.jl) exactly: for
    every ``kind: "ragged"`` index set's ``offsets`` and ``values`` factors,
    an EXACT-name variable wins (no map entry — the bare name already
    resolves); otherwise the dot-suffix matches (``*.<factor>``) at the
    SHALLOWEST namespace depth are considered — the model's own re-exposed
    alias (``Divergence.nEdgesOnCell``), not the mounted subsystem's original
    (``Divergence.mesh.nEdgesOnCell``). A unique shallowest match binds; a
    genuine ambiguity (two candidates at the same shallowest depth) leaves the
    name bare so the existing unresolved-symbol error surfaces rather than an
    arbitrary pick. Empty for documents without ragged index sets.
    """
    scope: dict[str, str] = {}
    names = list(var_names)
    for entry in (index_sets or {}).values():
        if not (isinstance(entry, dict) and entry.get("kind") == "ragged"):
            continue
        for factor in (entry.get("offsets"), entry.get("values")):
            if factor is None:
                continue
            fname = str(factor)
            if fname in scope or fname in names:
                continue
            cands = [n for n in names if n.endswith("." + fname)]
            if not cands:
                continue
            mindepth = min(n.count(".") for n in cands)
            best = [n for n in cands if n.count(".") == mindepth]
            if len(best) == 1:
                scope[fname] = best[0]
    return scope


class NumpyInterpreterError(EarthSciAstError):
    """Raised when an expression cannot be evaluated by the NumPy interpreter."""


class DocumentFaultError(NumpyInterpreterError):
    """A fault in the document itself, never an observed that is merely not
    evaluable yet, so a tolerant build pass must not skip it."""


class ConstArrayOutOfRangeError(DocumentFaultError):
    """``E_TREEWALK_CONSTARRAY_OOB``: a const-array gather read outside an axis
    (CONFORMANCE_SPEC §5.5.5)."""


class IndexOnScalarError(NumpyInterpreterError):
    """``E_TREEWALK_INDEX_ON_SCALAR``: a subscript applied to a value with no
    axes (CONFORMANCE_SPEC §7.1)."""

    def __init__(self) -> None:
        super().__init__("E_TREEWALK_INDEX_ON_SCALAR: index applied to scalar value")


class FloatJoinKeyError(DocumentFaultError):
    """``float_join_key``: a declared data column used as a ``join.on`` key
    holds a value that is not finite and exactly integral (CONFORMANCE_SPEC
    §5.5.8)."""

    code = FLOAT_JOIN_KEY


class JoinKeyKindError(DocumentFaultError):
    """``join_key_kind``: a ``join.on`` key naming a ragged or derived range
    directly (its loop symbol or the index set), which has no agreed key value
    per position (CONFORMANCE_SPEC §5.5.8). ``validate()`` reports it at load."""

    code = JOIN_KEY_KIND


class UnreachableSpatialOperatorError(NumpyInterpreterError):
    """Raised when an unlowered rewrite-target operator reaches the simulator's
    RHS evaluator — a spatial/right-hand-side ``D``, ``integral``, or any other
    op that is not evaluable-core such as a custom ``godunov_hamiltonian``
    (esm-spec §4.2 / §9.6.8). All are treated identically — none is privileged.

    These ops carry NO evaluator: a discretization rule MUST rewrite them into an
    ``faq``/``makearray`` stencil before evaluation. Encountering one here
    means no rule lowered it — silently substituting zero (the previous
    behaviour) would mask the broken pipeline. The gate fires before evaluation
    with the uniform, cross-binding ``code = "unlowered_operator"`` diagnostic
    (RFC open-op-namespace-fixpoint-rewrite Change B/C, superseding the old
    per-binding UnreachableSpatialOperator / UnsupportedDimensionality codes).
    """

    #: Stable cross-binding diagnostic code (esm-spec §9.6.6). Every surfaced
    #: unlowered-operator error carries this, regardless of the exception class.
    code = "unlowered_operator"

    def __init__(self, op: str, explanation: str | None = None) -> None:
        self.op = op
        # esm-spec §9.6.6: for an unresolved call of a defined operator, each
        # definition of it in scope and why it was not eligible, or that none is
        # (a placeholder).
        self.explanation = explanation
        why = f" ({explanation})" if explanation else ""
        super().__init__(
            f"unlowered_operator: rewrite-target op '{op}'{why} reached simulation "
            f"evaluation with no rule to lower it to a stencil. Any op that is "
            f"not a core operator (a spatial/right-hand-side `D`, `partial`, "
            f"`integral`, or another defined operator) "
            f"must be resolved to a definition before evaluation "
            f"(esm-spec §4.2 / §9.6.8 / §9.6.12). Pipeline contract violated."
        )


class UnevaluableOperatorError(NumpyInterpreterError):
    """An op that IS in the esm-spec §4.2 evaluable core, but that this
    interpreter has no evaluation rule for, reached it (esm-spec §9.6.6).

    The complement of :class:`UnreachableSpatialOperatorError`, which is for an
    op OUTSIDE the core that no rewrite rule lowered: this op needs an earlier
    pipeline stage (value invention, or a load-time lowering pass), not a
    rewrite rule. A subclass of :class:`NumpyInterpreterError`, so an existing
    ``except NumpyInterpreterError`` still catches it.
    """

    #: Stable cross-binding diagnostic code (esm-spec §9.6.6).
    code = UNEVALUABLE_OPERATOR

    def __init__(self, op: str, remedy: str | None = None) -> None:
        self.op = op
        if remedy is None:
            remedy = (
                "an earlier pipeline stage (value invention, or a load-time lowering "
                "pass) must eliminate it, or the document belongs to a runtime that "
                "evaluates it"
            )
        super().__init__(
            f"unevaluable_operator: operator '{op}' is an evaluable-core op with no "
            f"evaluation rule in the NumPy interpreter: {remedy} (esm-spec §4.2 / §9.6.6)."
        )


def _enum_not_lowered() -> UnevaluableOperatorError:
    return UnevaluableOperatorError(
        "enum", "`lower_enums(file)` must lower it to `const` during load (esm-spec §9.3)"
    )


def _as_array(x: Any) -> np.ndarray:
    if isinstance(x, np.ndarray):
        return x
    return np.asarray(x, dtype=float)


def _view_state_array(name: str, ctx: EvalContext) -> np.ndarray:
    """Return an ndarray view of ``name`` into the flat state vector."""
    sl = ctx.state_layout[name]
    shape = ctx.state_shapes[name]
    data = ctx.y[sl]
    if shape == ():
        return np.asarray(float(data[0]))
    return data.reshape(shape, order="C")


_MISSING = object()


def _resolve_symbol(name: str, ctx: EvalContext) -> float | np.ndarray:
    """Resolve a bare name reference."""
    v = ctx.locals.get(name, _MISSING)
    if v is not _MISSING:
        # Index symbols are usually scalars, but the vectorized stencil path
        # (``_materialize_map``) binds them to ndarray ranges so a whole region
        # evaluates in one pass; pass arrays through unchanged.
        return v if isinstance(v, np.ndarray) else float(v)
    if name == "t":
        return float(ctx.t)
    # A BARE read of the array a recurrence is sweeping (esm-spec §4.3.1.1
    # rejection 4). The structural validator refuses this, so reaching it means
    # the document bypassed validation; fail closed rather than let the name fall
    # through to a stale observed entry or to an unresolved-symbol error that
    # would read like a missing variable.
    if ctx.recur is not None and ctx.recur.name == name:
        raise NumpyInterpreterError(
            f"E_TREEWALK_RECUR_UNAVAILABLE: '{name}' is read BARE inside its own recurrence "
            f"definition — the whole array does not exist during the sweep. Read it through "
            f"`index` at a strictly earlier position instead (esm-spec §4.3.1.1)."
        )
    # A materialized array-valued observed.
    if name in ctx.derived_rings:
        return ctx.derived_rings[name]
    # An externally-injected data-loader field (RFC pure-io-data-loaders §4.3):
    # a coupling edge substituted the loader's producer symbol (e.g. ``ERA5.pl.u``),
    # or the owning model consumed a mounted loader-subsystem field by BARE name
    # (``Box.raw.k``); resolve it to the array bound for the current cadence
    # segment. Checked before state/param so the producer symbol wins. A genuine
    # SCALAR field (0-D or single-element) referenced BARE is scalarised — exactly
    # as the loaded-`ic` path (`_resolve_field_ic`: ``float(arr.flat[0])``) and the
    # Julia gather resolver do — so ``D(c) = raw.k - c`` sees the value, not a
    # 1-vector that later fails ``float(...)``; a multi-element field stays an array
    # for gather / whole-array consumption. EXCEPT names DECLARED axis-valued
    # (``axis_valued_input_names``): a size-1 array there is a one-member AXIS
    # (a derived set that materialised a single member), not a scalar field,
    # and must stay an ndarray so ``index(name, c)`` gathers keep working.
    if name in ctx.input_arrays:
        arr = ctx.input_arrays[name]
        if (
            isinstance(arr, np.ndarray)
            and arr.size == 1
            and name not in ctx.axis_valued_input_names
        ):
            return float(arr.reshape(-1)[0])
        return arr
    if name in ctx.state_layout:
        return _view_state_array(name, ctx)
    if name in ctx.param_values:
        return float(ctx.param_values[name])
    if name in ctx.observed_values:
        return float(ctx.observed_values[name])
    try:
        return float(name)
    except (TypeError, ValueError) as exc:
        raise NumpyInterpreterError(f"Unresolved symbol: {name!r}") from exc


def _sign(x: Any) -> Any:
    """``sign`` with a zero returning itself (esm-spec §4.2): ``np.sign`` gives
    ``+0.0`` for ``-0.0``. ``np.sign`` already maps NaN to NaN."""
    return np.copysign(np.sign(x), x)


# Unary elementary op -> numpy ufunc. VALUES local (op_registry is a numpy-free
# leaf); the KEY SET is DERIVED from the registry's unary-elementary ops just
# below, so it cannot drift. Building the live dict by iterating that key set
# makes a missing value a loud import-time KeyError.
_SCALAR_FUNCS_IMPL: dict[str, Callable] = {
    "exp": np.exp,
    "log": np.log,
    "log10": np.log10,
    "sqrt": np.sqrt,
    "abs": np.abs,
    "sin": np.sin,
    "cos": np.cos,
    "tan": np.tan,
    "asin": np.arcsin,
    "acos": np.arccos,
    "atan": np.arctan,
    "sinh": np.sinh,
    "cosh": np.cosh,
    "tanh": np.tanh,
    "asinh": np.arcsinh,
    "acosh": np.arccosh,
    "atanh": np.arctanh,
    # numpy has no special functions: the standard library on a scalar,
    # scipy (or the standard library elementwise) on an array.
    "gamma": special_functions.gamma,
    "loggamma": special_functions.loggamma,
    "erf": special_functions.erf,
    "erfc": special_functions.erfc,
    "floor": np.floor,
    "ceil": np.ceil,
    "sign": _sign,
}

_SCALAR_FUNCS: dict[str, Callable] = {
    op: _SCALAR_FUNCS_IMPL[op] for op in op_registry.unary_elementary()
}


#: Comparison ops → numpy ufunc. Hoisted to module scope (was rebuilt per
#: comparison inside eval_expr) so both the tree walker and the compiled
#: closure share one table. VALUES local; KEY SET derived from the registry's
#: (non-alias) comparison category so it cannot drift.
_CMP_UFUNCS_IMPL: dict[str, Callable] = {
    ">": np.greater,
    "<": np.less,
    ">=": np.greater_equal,
    "<=": np.less_equal,
    "==": np.equal,
    "!=": np.not_equal,
}

_CMP_UFUNCS: dict[str, Callable] = {
    op: _CMP_UFUNCS_IMPL[op]
    for op in op_registry.by_category("comparison") & op_registry.canonical_names()
}

#: The evaluable-core op vocabulary (esm-spec §4.2), DERIVED from the single-source
#: registry rather than a hand-list. Any op reaching the RHS evaluator that is NOT
#: in this set is an unlowered rewrite-target — ``integral``, a spatial `D`, OR
#: a custom user op such as
#: `godunov_hamiltonian`, all treated identically — and is surfaced with the
#: uniform ``unlowered_operator`` diagnostic. No per-op list, so no op is
#: privileged and none can be forgotten.
_EVALUABLE_CORE_OPS: frozenset[str] = op_registry.by_tier("core")

#: The evaluable-core ops :func:`eval_expr` has NO rule for (esm-spec §9.6.6
#: ``unevaluable_operator``): value-invention producers materialized at build,
#: the load-time-lowered forms, and the structural ``=``/``ic``/``join``.
#: (``Pre`` is NOT here: on a right-hand side it is its operand, see
#: :func:`eval_expr`.) Pinned against the dispatch by
#: tests/test_unevaluable_operator.py.
_NO_RULE_OPS: frozenset[str] = frozenset(
    {
        "=",
        "apply_operator",
        "distinct",
        "enum",
        "ic",
        "join",
    }
)


# Closed semiring registry (RFC semiring-faq-unified-ir §5.1). Each entry fixes
# the (⊕, ⊗) operator pair AND both identity elements: ``zero`` (0̄) is the value
# of an empty ⊕-reduction and ``one`` (1̄) the value of an empty ⊗-product. The
# ``reduce`` field of a node names only ⊕; ⊗ and the identities come from this
# table, never from the file. Adding a semiring is a spec change, not a per-file
# extension, so this registry is closed and exhaustive.
_SEMIRINGS: dict[str, dict[str, Any]] = {
    "sum_product": {"oplus": "+", "zero": 0.0, "otimes": "*", "one": 1.0},
    "max_product": {"oplus": "max", "zero": -np.inf, "otimes": "*", "one": 1.0},
    "min_sum": {"oplus": "min", "zero": np.inf, "otimes": "+", "one": 0.0},
    "max_sum": {"oplus": "max", "zero": -np.inf, "otimes": "+", "one": 0.0},
    "bool_and_or": {"oplus": "or", "zero": 0.0, "otimes": "and", "one": 1.0},
}


#: The empty-⊕-reduction identity 0̄ for each ⊕ operator the bare ``reduce``
#: shorthand can name. The shorthand fixes ⊗ = ``"*"``, so each row here IS a row
#: of :data:`_SEMIRINGS` — ``"+"`` is ``sum_product``, ``"max"`` is
#: ``max_product``, ``"min"`` is the ⊗-``*`` analogue of ``min_sum`` — and the
#: identity must come from the semiring, never be assumed to be ``0.0``. A
#: ``reduce: "max"`` seeded with ``0.0`` silently clamps every all-negative
#: reduction to zero, which is what this table exists to prevent. Mirrors the
#: Rust ``ReduceKind::identity`` (aggregate.rs) exactly.
_REDUCE_IDENTITY: dict[str, float] = {
    "+": 0.0,
    "*": 1.0,
    "max": -np.inf,
    "min": np.inf,
}


def _resolve_semiring(expr: ExprNode) -> tuple[str, float, str]:
    """Return ``(reduce_op ⊕, empty_zero 0̄, otimes ⊗)`` for an aggregate node.

    When ``semiring`` is present it supersedes ``reduce``: the ⊕/⊗ operators and
    both identities come from the closed registry (:data:`_SEMIRINGS`). When it
    is absent, the schema's shorthand applies — ⊕ is the ``reduce`` field
    (default ``"+"``) and ⊗ is ``"*"`` — and the empty-reduction identity 0̄ is the
    one belonging to that ⊕ (:data:`_REDUCE_IDENTITY`), *not* an unconditional
    ``0.0``. The shorthand names only the ⊕ operator; it does not re-point the
    node at the ``sum_product`` row, so ``reduce: "max"`` reduces an empty set to
    −∞ exactly as ``semiring: "max_product"`` does. An unrecognized ``reduce``
    falls back to ``0.0``, leaving the downstream "unsupported reducer" error to
    report it rather than masking it here.
    """
    semiring = getattr(expr, "semiring", None)
    if semiring is not None:
        sr = _SEMIRINGS.get(semiring)
        if sr is None:
            raise NumpyInterpreterError(
                f"unregistered semiring {semiring!r}; the closed registry is "
                f"{sorted(_SEMIRINGS)} (RFC semiring-faq-unified-ir §5.1)"
            )
        return sr["oplus"], sr["zero"], sr["otimes"]
    reducer = expr.reduce or "+"
    return reducer, _REDUCE_IDENTITY.get(reducer, 0.0), "*"


@dataclass
class _RaggedRange:
    """A resolved ragged / dependent inner index set (RFC §5.2, ``kind: ragged``).

    The member count for each parent tuple is read from the ``offsets`` keyed
    factor at iteration time; the range over the inner index is the per-parent
    dynamic bound ``[1 .. offsets[parent]]``. The actual member at position ``k``
    is gathered through the ``values`` factor by the node body itself (an
    ``index(values, parent…, k)`` reference), so the evaluator only needs the
    bound here — mirroring the Julia ``_expand_int_range_dyn`` dynamic bound.
    """

    name: str
    of: list[str]
    offsets: str
    values: str | None


def _resolve_range_spec(spec: Any, ctx: EvalContext) -> Any:
    """Resolve one faq range spec against the index-set registry.

    ``spec`` is either a dense integer tuple (``[lo, hi]`` / ``[lo, step, hi]``,
    as today) or an index-set reference ``{"from": <name>, "of": [...]}`` (RFC
    §5.2). Returns a dense list spec for interval / categorical / dense ranges
    (to be expanded by :func:`_expand_range`) or a :class:`_RaggedRange` for
    ragged sets. Raises on an undeclared ``from`` name (no implicit interval
    inference, so a typo cannot silently become an empty set) and on ``derived``
    sets, whose materialization is not part of M1 (RFC §5.5).
    """
    if not isinstance(spec, dict):
        return spec  # dense list — unchanged (today's path)
    name = spec.get("from")
    if name is None:
        raise NumpyInterpreterError(f"faq range reference {spec!r} is missing 'from'")
    entry = ctx.index_sets.get(name)
    if entry is None:
        raise NumpyInterpreterError(
            f"undeclared index set {name!r} referenced by a range 'from'; "
            f"declared index sets are {sorted(ctx.index_sets)} "
            f"(RFC semiring-faq-unified-ir §5.2: no implicit interval inference)"
        )
    kind = entry.get("kind")
    if kind == "interval":
        return [1, int(entry["size"])]
    if kind == "categorical":
        return [1, len(entry.get("members") or [])]
    if kind == "ragged":
        of = list(spec.get("of") or entry.get("of") or [])
        return _RaggedRange(
            name=name,
            of=of,
            offsets=entry["offsets"],
            values=entry.get("values"),
        )
    if kind == "derived":
        # A data-derived index set (RFC §5.5) resolves its extent from a
        # producer materialized off the per-step hot path: the build-time
        # value-invention engine (`distinct` via the relational engine, §6.1)
        # hands its distinct-set cardinality in `ctx.derived_extents`, keyed by
        # the producer `id`. The derived set's extent is the dense `[1, n]`.
        faq = entry.get("from_faq")
        if faq is None:
            raise NumpyInterpreterError(
                f"derived index set {name!r} is missing 'from_faq' (RFC §5.5)"
            )
        extent = ctx.derived_extents.get(faq)
        if extent is None:
            raise NumpyInterpreterError(
                f"derived_index_set_unmaterialized: derived index set {name!r} "
                f"(from_faq {faq!r}) is not materialized; "
                f"its producing node has not been evaluated. Value-invention extents: "
                f"{sorted(ctx.derived_extents)} (RFC §5.5)"
            )
        return [1, int(extent)]
    raise NumpyInterpreterError(f"index set {name!r} has unknown kind {kind!r}")


def _resolve_keyed_factor(name: str, ctx: EvalContext) -> float | np.ndarray:
    """Resolve a ragged set's keyed factor (``offsets`` / ``values``, §5.4).

    Keyed factors bind by BARE name in the model scope; ``ctx.factor_scope``
    supplies the in-scope (possibly flattening-namespaced) variable backing the
    bare name (exact name wins, else the unique shallowest dot-suffix match —
    see :func:`ragged_factor_scope`). An unmapped name resolves as-is, so an
    unbound factor still surfaces the standard unresolved-symbol error.
    """
    return _resolve_symbol(ctx.factor_scope.get(name, name), ctx)


def _gather_factor(
    name: str, factor: np.ndarray, subscripts: list[Any], ctx: EvalContext
) -> float | np.ndarray:
    """The keyed factor ``name`` at 1-based integer subscripts."""
    if all([(i.item(i.argmin()) if np.size(i) else 1) >= 1 for i in map(np.asarray, subscripts)]):
        # None is before its axis, and one past the end fails the read.
        try:
            return factor[tuple([i - 1 for i in subscripts])]
        except IndexError:
            pass
    base = _const_gather_name(ctx.factor_scope.get(name, name), ctx)
    return _gather_index(factor, subscripts, base, ctx.const_array_boundaries)


def _expand_ragged(rr: _RaggedRange, ctx: EvalContext, binding: dict[str, int]) -> list[int]:
    """Expand a ragged inner set to ``[1 .. offsets[parent]]`` for one parent tuple.

    ``binding`` supplies the (1-based) parent index values named in ``rr.of``.
    The per-parent length is read from the ``offsets`` keyed factor, resolved
    through the model-scope keyed-factor map (:func:`_resolve_keyed_factor`).
    """
    off = _resolve_keyed_factor(rr.offsets, ctx)
    if isinstance(off, np.ndarray) and off.ndim > 0:
        try:
            parents = [int(binding[p]) for p in rr.of]
        except KeyError as exc:
            raise NumpyInterpreterError(
                f"ragged index set {rr.name!r} parent index {exc.args[0]!r} is "
                f"not bound; declare it in 'of' and an enclosing range"
            ) from exc
        n = int(round(float(_gather_factor(rr.offsets, off, parents, ctx))))
    else:
        n = int(round(float(off)))
    return list(range(1, n + 1))


# --- Shared per-op scalar/array semantics (single source of truth) ---
# The tree walker (:func:`eval_expr`) and the compiled builder
# (:func:`_build_compiled_node`) BOTH dispatch the same arithmetic / min / max /
# ifelse / comparison / logical ops. To keep the two evaluators from silently
# drifting, the actual value combination for each op lives HERE, exactly once,
# and both paths call it after evaluating the operands (mirroring how
# :func:`_gather_index` centralises the ``index`` gather). These operate on
# ALREADY-EVALUATED operand values, so they are agnostic to how the operands
# were produced (recursive eval vs pre-compiled closure) and therefore cannot
# change the numerics, dtype, broadcasting or NaN/inf behaviour of either path.
# Any op change here updates both evaluators at once.


def _apply_add(vals: list[Any]) -> Any:
    acc = vals[0]
    for v in vals[1:]:
        acc = acc + v
    return acc


# An n-ary `+`, `*` or `-` folds its operands as it evaluates them: `vals` is a
# lazy iterator (a generator over the operands), so operand 1 is evaluated,
# then each later operand is evaluated, combined into the accumulator in
# written order, and dropped. The value is the left fold of `_apply_add` /
# `_apply_mul` / `_apply_sub` bit for bit, and only the accumulator and one
# operand are live at a time, whatever the arity (esm-spec §4.2).
_NO_OPERAND = object()


def _fold_add(vals: Iterator[Any]) -> Any:
    acc = next(vals)
    for v in vals:
        acc = acc + v
    return acc


def _fold_mul(vals: Iterator[Any]) -> Any:
    acc = next(vals)
    for v in vals:
        acc = acc * v
    return acc


def _fold_sub(vals: Iterator[Any]) -> Any:
    acc = next(vals, _NO_OPERAND)
    if acc is _NO_OPERAND:
        # As `_apply_sub([])` raises.
        raise IndexError("`-` has no operand")
    first = True
    for v in vals:
        acc = acc - v
        first = False
    return -acc if first else acc


def _apply_sub(vals: list[Any]) -> Any:
    if len(vals) == 1:
        return -vals[0]
    acc = vals[0]
    for v in vals[1:]:
        acc = acc - v
    return acc


def _apply_mul(vals: list[Any]) -> Any:
    acc = vals[0]
    for v in vals[1:]:
        acc = acc * v
    return acc


def _apply_div(a: Any, b: Any) -> Any:
    """``a / b`` with IEEE-754 semantics for a zero denominator.

    CONFORMANCE_SPEC §5.7 rule 6 is explicit: "division is IEEE, never an
    exception, so every binding agrees" — `x/0` is `±Inf`, `0/0` is `NaN`. Every
    other evaluator in this repo already honours that: numpy does it on any
    array operand, and this binding's OWN value-invention evaluator
    (``value_invention._vi_eval``) spells it out in the same words. Only the
    PYTHON-scalar operand pair reached Python's `/`, which raises
    ``ZeroDivisionError`` — so one document expression evaluated to `Inf` under
    the relational engine and aborted the build under the interpreter, and to
    `Inf` on an array and aborted on a scalar. The interpreter's ``ifelse`` is
    EAGER, so it aborted even from a branch the model never selects: the regrid
    normalisation idiom `ifelse(A_j > 0, x/A_j, 0)` runs in Julia and Rust and
    could not be evaluated here.

    The fallback fires ONLY where the plain `/` already raised, so nothing that
    evaluates today changes, and it produces exactly the value ``_vi_eval``
    produces (``np.float64`` is the same IEEE double the other bindings use, so
    finite results stay bit-identical).
    """
    try:
        return a / b
    except ZeroDivisionError:
        with np.errstate(divide="ignore", invalid="ignore"):
            return float(np.float64(a) / np.float64(b))


def _apply_pow(a: Any, b: Any) -> Any:
    """``a ^ b`` with the IEEE 754 / C99 Annex F value wherever Python's ``**``
    would not give one (esm-spec §4.2): ``0 ** -1`` raises
    ``ZeroDivisionError``, an overflowing power raises ``OverflowError``, and a
    negative base with a fractional exponent gives a ``complex``. Each of those
    takes NumPy's ``float64`` power, which is C's ``pow``. NumPy's array power
    with the scalar exponent ``0.5`` is ``sqrt``, which differs from ``pow`` at
    ``-0`` (``-0`` for ``+0``) and ``-inf`` (NaN for ``+inf``), so those two are
    put right. The common case pays one ``try`` and two type tests."""
    try:
        r = a**b
    except (ZeroDivisionError, OverflowError):
        return _c_pow(a, b)
    if type(r) is complex:
        return _c_pow(a, b)
    if type(r) is np.ndarray and np.ndim(b) == 0 and b == 0.5:
        return np.where(np.isneginf(a), np.inf, r + 0.0)
    return r


def _c_pow(a: Any, b: Any) -> float:
    with np.errstate(divide="ignore", invalid="ignore", over="ignore"):
        return float(np.power(np.float64(a), np.float64(b)))


def _require_real(value: Any, where: str) -> Any:
    """Project an evaluation result onto the reals where it is cast to a real
    (esm-spec §4.3.4: the evaluable core is real-valued).

    A complex result with a zero imaginary part can be projected back without
    losing information. An eager ``ifelse`` can produce such a result by
    promoting both branches to a common complex dtype when the taken branch
    is real. A nonzero imaginary part maps to NaN (esm-spec §4.2).
    ``where`` is kept for the callers' symmetry with the other casts.
    """
    del where
    if not np.iscomplexobj(value):
        return value
    real = np.where(np.imag(value) != 0, np.nan, np.real(value))
    return real if isinstance(value, np.ndarray) else float(real)


def _apply_atan2(a: Any, b: Any) -> Any:
    return np.arctan2(a, b)


def _apply_bool_reduce(vals: list[Any], uf: Callable) -> np.ndarray:
    """``and``/``or`` reduce (``uf`` is ``np.logical_and``/``np.logical_or``),
    coercing the boolean result to float exactly as both original branches did."""
    r = vals[0]
    for v in vals[1:]:
        r = uf(r, v)
    return r.astype(float)


def _apply_not(v: Any) -> np.ndarray:
    return np.logical_not(v).astype(float)


def _apply_minmax(vals: list[Any], uf: Callable) -> Any:
    """``min``/``max`` reduce (``uf`` is ``np.minimum``/``np.maximum``).

    Pairwise reduce (not ``ufunc.reduce``): ``np.minimum.reduce`` stacks the
    operand list into one array first, which fails on mixed array/scalar operands
    (e.g. ``min(field[l], scalar)``); pairwise reduction broadcasts each step,
    keeping array operands array-valued. A single operand is returned unchanged.
    For scalar zero ties, IEEE 754-2019 orders negative zero below positive zero
    (esm-spec §4.2), independently of the ufunc's tie behavior.
    """
    acc = vals[0]
    for val in vals[1:]:
        result = uf(acc, val)
        tie = (np.asarray(acc) == 0.0) & (np.asarray(val) == 0.0)
        if np.any(tie):
            left_negative = np.signbit(acc)
            right_negative = np.signbit(val)
            negative = (
                left_negative | right_negative
                if uf is np.minimum
                else left_negative & right_negative
            )
            zero = np.where(negative, -0.0, 0.0)
            if np.ndim(result) == 0:
                result = type(result)(zero)
            else:
                result = np.where(tie, zero, result)
        acc = result
    return acc


def _signed_zero_extremum(
    op: str,
    extreme: np.ndarray,
    terms: np.ndarray,
    admitted: np.ndarray | None = None,
    *,
    running: bool = False,
) -> np.ndarray:
    """Give each zero ``max`` / ``min`` of ``terms`` its IEEE 754-2019 sign.

    ``extreme`` reduces ``terms`` (or, with ``running``, accumulates them) along
    the last axis. IEEE 754-2019 ``minimum`` and ``maximum`` (esm-spec §4.2)
    order ``-0.0`` below ``+0.0``, so a zero ``min`` is ``-0.0`` when any
    admitted zero term is negative and a zero ``max`` is ``+0.0`` when any is
    positive.
    """
    zeros = terms == 0.0
    if admitted is not None:
        zeros &= admitted
    wanted = zeros & (np.signbit(terms) if op == "min" else ~np.signbit(terms))
    seen = np.logical_or.accumulate(wanted, axis=-1) if running else wanted.any(axis=-1)
    negative = seen if op == "min" else ~seen
    return np.where(extreme == 0.0, np.where(negative, -0.0, 0.0), extreme)


def _apply_ifelse(cond: Any, a: Any, b: Any) -> np.ndarray:
    return np.where(cond, a, b)


def _apply_cmp(a: Any, b: Any, uf: Callable) -> np.ndarray:
    """Comparison via ``uf`` (a :data:`_CMP_UFUNCS` entry), coerced to float."""
    return uf(a, b).astype(float)


def _apply_neg(v: Any) -> Any:
    """Unary negation — the deprecated ``neg`` op (esm-spec §4.2 "Deprecated
    ops"), the word spelling of a 1-operand ``-``.

    The loader rewrites ``neg`` to ``-``, so it reaches here only from an AST
    built in code. This is the same computation ``_apply_sub`` performs on a
    single operand and the two MUST agree.
    """
    return -v


# --- the scalar-op application layer -------------------------------------
#
# ``op -> (values -> value)`` for every op that may be applied CELL-WISE to
# already-evaluated operands. This is the single kernel table shared by the two
# places a scalar op can be applied:
#
#   1. :func:`eval_expr` / :func:`_build_compiled_node`, which reach it through
#      the individual ``_apply_*`` helpers named below, and
#   2. :func:`_eval_broadcast`, which reaches it through
#      :func:`_apply_scalar_op` because a ``broadcast`` node names its operator
#      in a `fn` FIELD rather than in `op`.
#
# Routing (2) through the same kernels is what makes
# ``{"op": "broadcast", "fn": F, "args": A}`` compute exactly what
# ``{"op": F, "args": A}`` computes, for every F and every operand count —
# including a ONE-operand node, which the former hand-written 8-entry
# binary-only ``_broadcast_fn`` table could not express at all (it returned
# ``args[0]`` unchanged, silently discarding `fn`; issue #101).
#
# VALUES are local (op_registry is a numpy-free leaf); the KEY SET is DERIVED
# from :func:`op_registry.scalar_fn_names`, so a scalar op added to the registry
# without a kernel here is a loud import-time KeyError rather than a silent
# run-time table miss.
def _binary_kernel(uf: Callable) -> Callable[[list[Any]], Any]:
    """``vals -> _apply_cmp(vals[0], vals[1], uf)`` for one comparison ufunc."""

    def apply(vals: list[Any]) -> Any:
        return _apply_cmp(vals[0], vals[1], uf)

    return apply


def _unary_kernel(f: Callable) -> Callable[[list[Any]], Any]:
    """``vals -> f(vals[0])`` for one unary elementary function."""

    def apply(vals: list[Any]) -> Any:
        return f(vals[0])

    return apply


_SCALAR_OP_IMPL: dict[str, Callable[[list[Any]], Any]] = {
    "+": _apply_add,
    "-": _apply_sub,
    "neg": lambda vals: _apply_neg(vals[0]),
    "*": _apply_mul,
    "/": lambda vals: _apply_div(vals[0], vals[1]),
    "^": lambda vals: _apply_pow(vals[0], vals[1]),
    "atan2": lambda vals: _apply_atan2(vals[0], vals[1]),
    "min": lambda vals: _apply_minmax(vals, np.minimum),
    "max": lambda vals: _apply_minmax(vals, np.maximum),
    "and": lambda vals: _apply_bool_reduce(vals, np.logical_and),
    "or": lambda vals: _apply_bool_reduce(vals, np.logical_or),
    "not": lambda vals: _apply_not(vals[0]),
    "ifelse": lambda vals: _apply_ifelse(vals[0], vals[1], vals[2]),
    **{op: _binary_kernel(uf) for op, uf in _CMP_UFUNCS.items()},
    **{op: _unary_kernel(f) for op, f in _SCALAR_FUNCS.items()},
}

#: Live ``op -> kernel`` map, keyed by EVERY legal ``broadcast`` ``fn`` spelling
#: (aliases included: ``**``/``pow`` resolve to ``^``'s kernel).
_SCALAR_OP_APPLY: dict[str, Callable[[list[Any]], Any]] = {
    op: _SCALAR_OP_IMPL[op_registry.resolve_alias(op)] for op in op_registry.scalar_fn_names()
}


def _apply_scalar_op(op: str, vals: list[Any], *, where: str) -> Any:
    """Apply the scalar operator ``op`` to already-evaluated operand ``vals``.

    Enforces the registry's arity contract FIRST, so a wrong operand count is a
    named error instead of a degenerate fold (a 1-operand ``min`` silently
    returning its operand) or an ``IndexError``. ``where`` names the calling
    site for the message.
    """
    kernel = _SCALAR_OP_APPLY.get(op)
    if kernel is None:
        raise NumpyInterpreterError(
            f"{where}: {op!r} does not name a scalar operator "
            f"(esm-spec §4.3.4); expected one of {sorted(_SCALAR_OP_APPLY)}"
        )
    bounds = op_registry.effective_arity_bounds(op)
    if bounds is not None:
        lo, hi = bounds
        n = len(vals)
        if n < lo:
            raise NumpyInterpreterError(
                f"{where}: operator {op!r} requires at least {lo} operand(s), got {n}"
            )
        if hi is not None and n > hi:
            raise NumpyInterpreterError(
                f"{where}: operator {op!r} accepts at most {hi} operand(s), got {n}"
            )
    return kernel(vals)


def _cell_operator(expr: Expr) -> str | None:
    if not isinstance(expr, ExprNode):
        return None
    op = expr.fn if expr.op == "broadcast" else expr.op
    if op is None or op not in _SCALAR_OP_APPLY:
        return None
    lo, hi = op_registry.effective_arity_bounds(op) or (1, None)
    return op if len(expr.args) >= lo and (hi is None or len(expr.args) <= hi) else None


def _has_cell_conditional(expr: Expr) -> bool:
    op = _cell_operator(expr)
    return op == "ifelse" or (
        op is not None
        and isinstance(expr, ExprNode)
        and any(_has_cell_conditional(arg) for arg in expr.args)
    )


def _operand_frame(shape: Shape, rank: int, *, left: bool) -> Shape:
    padding = (1,) * (rank - len(shape))
    return shape + padding if left else padding + shape


def _gather_operand_shape(
    expr: Expr, ctx: EvalContext, faq_shape: Callable[[ExprNode], Shape | None] | None = None
) -> Shape | None:
    """Infer an operand's extents without executing its expression. ``faq_shape``
    gives those of a ``faq`` with output axes, which are otherwise unknown."""
    if not isinstance(expr, ExprNode):
        if isinstance(expr, str):
            try:
                return np.shape(_resolve_symbol(expr, ctx))
            except NumpyInterpreterError:
                return None
        return ()
    op, args = expr.op, expr.args
    if op == "const":
        return np.shape(expr.value)
    if op in ("true", "false"):
        return ()
    if op == "index" and args:
        base_shape = _gather_operand_shape(args[0], ctx, faq_shape)
        if base_shape is not None and all(
            _gather_operand_shape(a, ctx, faq_shape) == () for a in args[1:]
        ):
            return base_shape[len(args) - 1 :]
        return None
    if op == "reshape":
        declared = expr.shape or []
        shape = tuple(n for n in declared if isinstance(n, int) and n >= 0)
        return shape if len(shape) == len(declared) else None
    if op == "transpose" and len(args) == 1:
        shape = _gather_operand_shape(args[0], ctx, faq_shape)
        if shape is None:
            return None
        if expr.perm is None:
            return shape[::-1]
        if sorted(expr.perm) == list(range(len(shape))):
            return tuple(shape[i] for i in expr.perm)
        return None
    if op == "concat" and args:
        parts = []
        for arg in args:
            shape = _gather_operand_shape(arg, ctx, faq_shape)
            if shape is None:
                return None
            parts.append(shape or (1,))  # Concat promotes scalar inputs to length one.
        first = parts[0]
        axis = expr.axis if expr.axis is not None else 0
        if not -len(first) <= axis < len(first):
            return None
        axis %= len(first)
        frame = first[:axis] + first[axis + 1 :]
        if any(len(s) != len(first) or s[:axis] + s[axis + 1 :] != frame for s in parts):
            return None
        return first[:axis] + (sum(s[axis] for s in parts),) + first[axis + 1 :]
    if op == "makearray":
        try:
            return _makearray_shape(expr)
        except NumpyInterpreterError:
            return None
    if op == "faq" and not any(isinstance(i, str) for i in expr.output_idx or ()):
        return ()
    if op == "faq" and faq_shape is not None:
        return faq_shape(expr)
    if op == "Pre" and len(args) == 1:
        return _gather_operand_shape(args[0], ctx, faq_shape)
    if _cell_operator(expr) is not None:
        shapes = [_gather_operand_shape(arg, ctx, faq_shape) for arg in args]
        if all(s is not None for s in shapes):
            return _cell_output_shape([s for s in shapes if s is not None], op == "broadcast")
    return None


def _cell_output_shape(shapes: list[Shape], left: bool) -> Shape:
    rank = max(map(len, shapes), default=0)
    return np.broadcast_shapes(*(_operand_frame(s, rank, left=left) for s in shapes))


@dataclass(frozen=True)
class _SelectedCell:
    shape: Shape
    read: Callable[[Shape], Any]


def _compile_selected_cell(expr: Expr) -> Callable[[EvalContext], _SelectedCell | None]:
    """Compile a pointwise tree for a full scalar gather, with lazy conditionals."""
    op = _cell_operator(expr)
    if op is None or not isinstance(expr, ExprNode):
        evaluate = _compile_expr(expr)

        def leaf(ctx):
            shape = _gather_operand_shape(expr, ctx)
            if shape is None:
                return None

            def read(coordinate):
                value = evaluate(ctx)
                return value[coordinate] if coordinate else value

            return _SelectedCell(shape, read)

        return leaf

    children = [_compile_selected_cell(arg) for arg in expr.args]
    left = expr.op == "broadcast"

    def bind(ctx):
        plans = []
        for child in children:
            plan = child(ctx)
            if plan is None:
                return None
            plans.append(plan)
        shape = _cell_output_shape([plan.shape for plan in plans], left)

        def operand(plan, coordinate):
            # Match the leaf's broadcast frame, dropping any axes added by padding.
            if not plan.shape:
                value = plan.read(())
                return _as_array(value)[()] if left else value
            cell = coordinate[: len(plan.shape)] if left else coordinate[-len(plan.shape) :]
            return plan.read(tuple(0 if n == 1 else i for i, n in zip(cell, plan.shape)))

        def read(coordinate):
            if op == "ifelse":
                selected = plans[1] if operand(plans[0], coordinate) else plans[2]
                result = operand(selected, coordinate)
            else:
                result = _apply_scalar_op(
                    op,
                    [operand(plan, coordinate) for plan in plans],
                    where="indexed elementwise op",
                )
            return np.asarray(result, dtype=float)[()] if left else result

        return _SelectedCell(shape, read)

    return bind


def _selected_coordinate(indices: list[Any], shape: Shape) -> Shape | None:
    """The zero-based cell a complete gather of a computed expression selects,
    or ``None`` outside its extent, where it reads the zero ghost (esm-spec §4.3.3)."""
    coordinate = tuple(_scalar_position(i, n) for i, n in zip(indices, shape))
    return None if -1 in coordinate else coordinate


def _const_value(expr: ExprNode) -> float | np.ndarray:
    value = expr.value
    if isinstance(value, (list, tuple)):
        return np.asarray(value, dtype=float)
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return float(value)
    raise NumpyInterpreterError(
        f"`const` op value must be a number or nested array, got {type(value).__name__}"
    )


def eval_expr(expr: Expr, ctx: EvalContext, *, _use_shared: bool = True) -> float | np.ndarray:
    """Recursively evaluate an ESM expression against ``ctx``.

    Returns a Python float for scalar results or a numpy ndarray for
    array-valued sub-expressions.
    """
    # Interior AST nodes dominate a deep stencil tree and recurse the most, so
    # test ExprNode FIRST (one isinstance on the hot path) and handle the three
    # leaf kinds — string symbol, bool, number — only when it is not a node. This
    # is semantically identical to the leaf-first order but pays a single
    # isinstance per interior node instead of four (`isinstance` was ~13% of the
    # profile's self time).
    if not isinstance(expr, ExprNode):
        if isinstance(expr, str):
            return _resolve_symbol(expr, ctx)
        if isinstance(expr, bool):
            return float(expr)
        if isinstance(expr, (int, float)):
            return float(expr)
        raise NumpyInterpreterError(f"Cannot evaluate expression of type {type(expr).__name__}")

    if _use_shared and (
        expr.share_operands or (expr.shared_operand and ctx.shared_values is not None)
    ):
        return _compile_expr(expr)(ctx)

    op = expr.op
    # `index` is the most frequent interior op in a discretized stencil body
    # (every array read is one); dispatch it before the long arithmetic /
    # dispatch chain so an `index` node does not pay ~18 failed string
    # comparisons per evaluation. The duplicate `index` case further down the
    # chain is removed.
    if op == "index":
        return _eval_index(expr, ctx)
    # --- inline constants and the load-time-lowered `enum` ---
    if op == "const":
        return _const_value(expr)
    if op == "enum":
        raise _enum_not_lowered()

    # --- scalar arithmetic / elementwise ---
    if op == "+":
        if not expr.args:
            return 0.0
        return _fold_add(eval_expr(a, ctx) for a in expr.args)
    if op == "-":
        return _fold_sub(eval_expr(a, ctx) for a in expr.args)
    if op == "neg":
        # The deprecated word spelling of unary `-` (esm-spec §4.2): the loader
        # rewrites it away, so it arrives only in an AST built in code.
        if len(expr.args) != 1:
            raise NumpyInterpreterError("neg expects 1 arg")
        return _apply_neg(eval_expr(expr.args[0], ctx))
    if op == "*":
        if not expr.args:
            return 1.0
        return _fold_mul(eval_expr(a, ctx) for a in expr.args)
    if op == "/":
        if len(expr.args) != 2:
            raise NumpyInterpreterError("/ expects 2 args")
        a = eval_expr(expr.args[0], ctx)
        b = eval_expr(expr.args[1], ctx)
        return _apply_div(a, b)
    if op in ("^", "**", "pow"):
        if len(expr.args) != 2:
            raise NumpyInterpreterError(f"{op} expects 2 args")
        a = eval_expr(expr.args[0], ctx)
        b = eval_expr(expr.args[1], ctx)
        return _apply_pow(a, b)
    if op == "atan2":
        if len(expr.args) != 2:
            raise NumpyInterpreterError("atan2 expects 2 args")
        a = eval_expr(expr.args[0], ctx)
        b = eval_expr(expr.args[1], ctx)
        return _apply_atan2(a, b)
    if op in ("and", "or"):
        if len(expr.args) < 2:
            raise NumpyInterpreterError(f"{op} expects at least 2 args")
        vals = [eval_expr(a, ctx) for a in expr.args]
        return _apply_bool_reduce(vals, np.logical_and if op == "and" else np.logical_or)
    if op == "not":
        if len(expr.args) != 1:
            raise NumpyInterpreterError("not expects 1 arg")
        v = eval_expr(expr.args[0], ctx)
        return _apply_not(v)
    if op in _SCALAR_FUNCS:
        if len(expr.args) != 1:
            raise NumpyInterpreterError(f"{op} expects 1 arg")
        v = eval_expr(expr.args[0], ctx)
        return _SCALAR_FUNCS[op](v)
    if op == "min":
        vals = [eval_expr(a, ctx) for a in expr.args]
        return _apply_minmax(vals, np.minimum)
    if op == "max":
        vals = [eval_expr(a, ctx) for a in expr.args]
        return _apply_minmax(vals, np.maximum)
    if op == "ifelse":
        if len(expr.args) != 3:
            raise NumpyInterpreterError("ifelse expects 3 args")
        cond = eval_expr(expr.args[0], ctx)
        return _eval_ifelse(cond, expr.args, lambda i, c: eval_expr(expr.args[i], c), ctx)
    if op in (">", "<", ">=", "<=", "==", "!="):
        if len(expr.args) != 2:
            raise NumpyInterpreterError(f"{op} expects 2 args")
        a = eval_expr(expr.args[0], ctx)
        b = eval_expr(expr.args[1], ctx)
        return _apply_cmp(a, b, _CMP_UFUNCS[op])
    if op == "Pre":
        # `Pre(x)` is the value of x immediately before an event fires (esm-spec
        # §5.1). Evaluated anywhere else there is no event, so the value just
        # before is the current one and `Pre(x)` is `x`, as the Julia and Rust
        # evaluators have it (tests/conformance/scalar_operator_semantics/
        # fixtures/pre_passthrough.esm).
        if len(expr.args) != 1:
            raise NumpyInterpreterError("Pre expects 1 arg")
        return eval_expr(expr.args[0], ctx)
    if op == "D":
        # esm-spec §4.2 / §9.6.8 (open-op-namespace RFC, Change B): `D` is an
        # evaluable-core op only in its STRUCTURAL equation-LHS role (consumed by
        # simulation to identify the differentiated state). A `D` reaching the RHS
        # evaluator — a spatial `D`, or any `D` in an RHS / observed / rate
        # position — is an unlowered rewrite-target: a discretization rule must
        # lower it to a stencil before evaluation. The gate fires here, before
        # evaluation, with the uniform `unlowered_operator` code (never the old
        # silently-evaluate-inner behaviour).
        raise UnreachableSpatialOperatorError("D")

    # --- array ops --- (`index` is dispatched at the top of eval_expr)
    # "faq" is the canonical Functional Aggregate Query op tag.
    if op == "faq":
        return _eval_faq(expr, ctx)
    if op == "makearray":
        return _eval_makearray(expr, ctx)
    if op == "broadcast":
        return _eval_broadcast(expr, ctx)
    if op == "reshape":
        return _eval_reshape(expr, ctx)
    if op == "transpose":
        return _eval_transpose(expr, ctx)
    if op == "concat":
        return _eval_concat(expr, ctx)
    if op == "true":
        return 1.0
    if op == "false":
        return 0.0

    # Generic unlowered-rewrite-target gate (esm-spec §4.2 / §9.6.8). Any op that
    # is NOT evaluable-core reaching the RHS evaluator is an unlowered
    # rewrite-target that a discretization rule should have eliminated: the
    # open-tier `integral` AND a custom user op
    # (`godunov_hamiltonian`) are handled by the SAME path — no op is privileged
    # over any other. Surface the uniform `unlowered_operator` diagnostic rather
    # than a bespoke fallback. (A `D` on the RHS is gated explicitly above, since
    # `D` is evaluable-core in its equation-LHS role.)
    if op not in _EVALUABLE_CORE_OPS:
        raise UnreachableSpatialOperatorError(op)

    raise UnevaluableOperatorError(op)


def refuse_unevaluable_operators(expr: Expr) -> None:
    """Raise on the first operator (pre-order) in ``expr`` that :func:`eval_expr`
    cannot evaluate, WITHOUT evaluating anything (esm-spec §9.6.6: the check
    precedes evaluation, so an op in an untaken ``ifelse`` branch is refused too).

    An op outside the §4.2 evaluable core, or any ``D``, raises
    :class:`UnreachableSpatialOperatorError` (``unlowered_operator``); a core op
    in :data:`_NO_RULE_OPS` raises :class:`UnevaluableOperatorError`.
    """
    if not isinstance(expr, ExprNode):
        return
    op = expr.op
    if op == "D" or op not in _EVALUABLE_CORE_OPS:
        raise UnreachableSpatialOperatorError(op)
    if op == "enum":
        raise _enum_not_lowered()
    if op in _NO_RULE_OPS:
        raise UnevaluableOperatorError(op)
    for child in iter_children(expr):
        refuse_unevaluable_operators(child)


#: Ops the expression compiler lowers to closures. Everything else (aggregate,
#: makearray, broadcast/reshape/transpose/concat, const, the unlowered-operator
#: gates …) is left to :func:`eval_expr`
#: verbatim — the compiler only removes the per-node dispatch of the scalar
#: arithmetic / index / elementwise-math layer that a discretized stencil body
#: is overwhelmingly made of.
_COMPILED_OPS: frozenset = frozenset(
    {
        "const",
        "index",
        "+",
        "-",
        "neg",
        "*",
        "/",
        "^",
        "**",
        "pow",
        "atan2",
        "and",
        "or",
        "not",
        "min",
        "max",
        "ifelse",
        "true",
        "false",
    }
    | set(_SCALAR_FUNCS)
    | set(_CMP_UFUNCS)
)


def _compile_delegate(node: Expr) -> Callable[[EvalContext], Any]:
    """Closure that re-evaluates ``node`` through the tree walker unchanged — the
    compiler's escape hatch for every op it does not lower (so behaviour, errors
    and numerics are byte-identical to :func:`eval_expr`)."""
    if isinstance(node, ExprNode) and (node.share_operands or node.shared_operand):
        # This node is already wrapped by its compiled closure. Its children
        # still evaluate with the current scope.
        return lambda ctx: eval_expr(node, ctx, _use_shared=False)
    return lambda ctx: eval_expr(node, ctx)


def _compile_expr(expr: Expr) -> Callable[[EvalContext], Any]:
    """Compile an expression AST into a ``ctx -> value`` closure that reproduces
    :func:`eval_expr` exactly but pre-dispatches each node's op and pre-compiles
    its children ONCE, so a hot per-step body — the level-set front stencils, a
    ~600-node tree re-walked every implicit-solver step — skips the eval_expr
    ``op ==`` chain, the leaf ``isinstance`` ladder and the per-node ``getattr``
    on every evaluation. The compiled closure performs the identical NumPy
    operations in the identical order (structural ops delegate to
    :func:`eval_expr`), so results are bit-for-bit identical to the tree walker;
    only the Python dispatch overhead is removed.

    The closure is cached on the ExprNode (``_compiled_fn``) so each node compiles
    once per process and every solver step reuses it. Leaves (bare symbol / number)
    are not cached (they are not nodes) but compile to a trivial closure.
    """
    if not isinstance(expr, ExprNode):
        if isinstance(expr, str):
            name = expr
            return lambda ctx: _resolve_symbol(name, ctx)
        if isinstance(expr, bool):
            fv = float(expr)
            return lambda ctx: fv
        if isinstance(expr, (int, float)):
            fv = float(expr)
            return lambda ctx: fv
        return _compile_delegate(expr)  # unknown leaf → same error as eval_expr

    cached = getattr(expr, "_compiled_fn", None)
    if cached is not None:
        return cached
    fn = _build_compiled_node(expr)
    if expr.share_operands:
        fn = _with_shared_operands(fn)
    if expr.shared_operand:
        fn = _shared_operand(expr, fn)
    expr._compiled_fn = fn
    return fn


def _with_shared_operands(fn: Callable[[EvalContext], Any]) -> Callable[[EvalContext], Any]:
    def evaluate(ctx: EvalContext) -> Any:
        previous = ctx.shared_values
        ctx.shared_values = {}
        try:
            return fn(ctx)
        finally:
            ctx.shared_values = previous

    return evaluate


def _shared_operand(
    expr: ExprNode, fn: Callable[[EvalContext], Any]
) -> Callable[[EvalContext], Any]:
    key = id(expr)

    def evaluate(ctx: EvalContext) -> Any:
        values = ctx.shared_values
        if values is None:
            return fn(ctx)
        if key not in values:
            # Only what reads the array a sweep defines needs the sweep's order.
            sweep = ctx.recur
            if sweep is not None and not recurrence.mentions(expr, sweep.name):
                ctx.recur = None
            try:
                values[key] = fn(ctx)
            finally:
                ctx.recur = sweep
        return values[key]

    return evaluate


def _build_compiled_node(expr: ExprNode) -> Callable[[EvalContext], Any]:
    """Compile one ExprNode (see :func:`_compile_expr`). Mirrors the corresponding
    eval_expr branch exactly; delegates any op outside ``_COMPILED_OPS`` and any
    wrong-arity node (so the tree walker raises the identical error).

    The per-op value combination is NOT re-implemented here: each closure defers
    to the same ``_apply_*`` helper (``index`` to :func:`_gather_index`) that
    :func:`eval_expr` calls, so the two evaluators cannot drift on op semantics."""
    op = expr.op
    if op not in _COMPILED_OPS:
        return _compile_delegate(expr)
    args = expr.args or []

    if op == "const":
        return lambda ctx: _const_value(expr)

    if op == "index":
        if not args:
            return _compile_delegate(expr)  # eval_expr raises the arity error
        arr_c = _compile_expr(args[0])
        idx_c = [_compile_expr(a) for a in args[1:]]
        # The array operand's NAME, kept alongside its compiled closure so a
        # causal self-read takes the same fail-closed path here as in the tree
        # walker (esm-spec §4.3.1.1). A compiled closure is cached on the node
        # and so cannot know which context will run it; the test is therefore
        # per call, and is one ``is None`` for every document with no recurrence.
        arr_name = args[0] if isinstance(args[0], str) else None
        base = args[0]
        if not idx_c:
            return lambda ctx: _gather_index(arr_c(ctx), [])
        select = _compile_selected_cell(base) if _has_cell_conditional(base) else None
        indexed_faq = isinstance(base, ExprNode) and base.op == "faq"

        if arr_name is not None:
            loop_names = _loop_names_of_subscripts(args[1:])
            gathers: dict[tuple[int, ...], _LoopGather] = {}

            def f_index_of_name(ctx):
                scope = ctx.locals
                if arr_name in scope and np.ndim(scope[arr_name]) > 0:
                    return _index_of_cell_value(expr, ctx)
                if ctx.recur is not None and arr_name == ctx.recur.name:
                    return ctx.recur.read([c(ctx) for c in idx_c])
                if loop_names and isinstance(scope.get(loop_names[0]), np.ndarray):
                    key = tuple([id(scope.get(name)) for name in loop_names])
                    gather = gathers.get(key)
                    if gather is None:
                        axes = [scope.get(name) for name in loop_names]
                        if all(isinstance(a, np.ndarray) and not a.flags.writeable for a in axes):
                            if len(gathers) >= _LOOP_GATHER_CAP:
                                gathers.clear()
                            gather = gathers[key] = _LoopGather([c(ctx) for c in idx_c], axes)
                    if gather is not None:
                        return gather.read(arr_c(ctx), arr_name, ctx)
                idxs = [c(ctx) for c in idx_c]
                name = _const_gather_name(arr_name, ctx)
                return _gather_index(arr_c(ctx), idxs, name, ctx.const_array_boundaries)

            return f_index_of_name
        base_names = _free_names(base)

        def f_index(ctx):
            if _reads_box(base_names, ctx):
                return _index_of_cell_value(expr, ctx)
            idxs = [c(ctx) for c in idx_c]
            if indexed_faq:
                gathered = _gather_faq_over_box(base, idxs, ctx)
                if gathered is not None:
                    return gathered
                return _gather_faq_value(base, arr_c(ctx), idxs)
            if select is not None and all(np.ndim(i) == 0 for i in idxs):
                cell = select(ctx)
                if cell is not None and len(cell.shape) == len(idxs):
                    coordinate = _selected_coordinate(idxs, cell.shape)
                    return 0.0 if coordinate is None else float(cell.read(coordinate))
            return _gather_index(
                arr_c(ctx), idxs, _const_gather_name(base, ctx), ctx.const_array_boundaries
            )

        return f_index

    if op in _SCALAR_FUNCS:
        if len(args) != 1:
            return _compile_delegate(expr)
        fn = _SCALAR_FUNCS[op]
        c0 = _compile_expr(args[0])
        return lambda ctx: fn(c0(ctx))

    if op in _CMP_UFUNCS:
        if len(args) != 2:
            return _compile_delegate(expr)
        uf = _CMP_UFUNCS[op]
        ac = _compile_expr(args[0])
        bc = _compile_expr(args[1])
        return lambda ctx: _apply_cmp(ac(ctx), bc(ctx), uf)

    if op == "+":
        if not args:
            return lambda ctx: 0.0
        cs = [_compile_expr(a) for a in args]
        return lambda ctx: _fold_add(c(ctx) for c in cs)

    if op == "-":
        cs = [_compile_expr(a) for a in args]
        return lambda ctx: _fold_sub(c(ctx) for c in cs)

    if op == "neg":
        if len(args) != 1:
            return _compile_delegate(expr)  # eval_expr raises the arity error
        c0 = _compile_expr(args[0])
        return lambda ctx: _apply_neg(c0(ctx))

    if op == "*":
        if not args:
            return lambda ctx: 1.0
        cs = [_compile_expr(a) for a in args]
        return lambda ctx: _fold_mul(c(ctx) for c in cs)

    if op == "/":
        if len(args) != 2:
            return _compile_delegate(expr)
        ac = _compile_expr(args[0])
        bc = _compile_expr(args[1])
        return lambda ctx: _apply_div(ac(ctx), bc(ctx))

    if op in ("^", "**", "pow"):
        if len(args) != 2:
            return _compile_delegate(expr)
        ac = _compile_expr(args[0])
        bc = _compile_expr(args[1])
        return lambda ctx: _apply_pow(ac(ctx), bc(ctx))

    if op == "atan2":
        if len(args) != 2:
            return _compile_delegate(expr)
        ac = _compile_expr(args[0])
        bc = _compile_expr(args[1])
        return lambda ctx: _apply_atan2(ac(ctx), bc(ctx))

    if op in ("and", "or"):
        if len(args) < 2:
            return _compile_delegate(expr)
        uf = np.logical_and if op == "and" else np.logical_or
        cs = [_compile_expr(a) for a in args]
        return lambda ctx: _apply_bool_reduce([c(ctx) for c in cs], uf)

    if op == "not":
        if len(args) != 1:
            return _compile_delegate(expr)
        c0 = _compile_expr(args[0])
        return lambda ctx: _apply_not(c0(ctx))

    if op in ("min", "max"):
        uf = np.minimum if op == "min" else np.maximum
        cs = [_compile_expr(a) for a in args]
        return lambda ctx: _apply_minmax([c(ctx) for c in cs], uf)

    if op == "ifelse":
        if len(args) != 3:
            return _compile_delegate(expr)
        parts = [_compile_expr(arg) for arg in args]

        return lambda ctx: _eval_ifelse(parts[0](ctx), args, lambda i, c: parts[i](c), ctx)

    if op == "true":
        return lambda ctx: 1.0
    if op == "false":
        return lambda ctx: 0.0

    return _compile_delegate(expr)  # unreachable (op in _COMPILED_OPS covers all)


#: The name ``E_TREEWALK_CONSTARRAY_OOB`` reports for a ``const`` literal written
#: inline as an ``index`` base, which has no variable name of its own.
_INLINE_CONST_NAME = "inline const"


def _const_gather_name(base: Any, ctx: EvalContext) -> str | None:
    """The const array an ``index`` over ``base`` reads, or ``None`` when it is not a
    const-array gather (esm-spec §4.3.3): a ``const`` literal written inline, or a
    name ``ctx.const_array_names`` lists."""
    if isinstance(base, ExprNode):
        return _INLINE_CONST_NAME if base.op == "const" else None
    if isinstance(base, str) and base in ctx.const_array_names:
        return base
    return None


#: Run-time subscripts are limited to this size, which no array reaches.
_SUBSCRIPT_LIMIT = 2.0**31


#: One half as an array, which NumPy need not convert at each use.
_HALF = np.array(0.5)


def _nearest(x: Any) -> np.ndarray:
    """The integer nearest each of ``x``, a half away from zero. A subscript that
    is NaN names no position, for which 0 stands (CONFORMANCE_SPEC §5.5.5)."""
    x = np.clip(np.where(np.isnan(x), 0.0, x), -_SUBSCRIPT_LIMIT, _SUBSCRIPT_LIMIT)
    whole = np.trunc(x)
    return (whole + np.trunc(2.0 * (x - whole))).astype(np.intp)


# A half rounds away from zero, so the subscripts of an axis of n cells are those
# in [0.5, n + 0.5), and the cell one of them names is found by dropping the
# fraction of x - 0.5. A subscript that is not finite is in no such range.


def _scalar_position(subscript: Any, n: int) -> int:
    """The 0-based position of a 1-based subscript, or -1 outside the axis."""
    x = float(subscript)
    return int(x - 0.5) if 0.5 <= x < n + 0.5 else -1


def _array_positions(subscript: Any, n: int) -> tuple[np.ndarray, np.ndarray | None]:
    """The 0-based positions of 1-based subscripts along an axis of ``n`` cells,
    and where they are outside it, or ``None`` when all of them are inside."""
    x = np.asarray(subscript, dtype=float)
    if x.size == 0 or (x.min() >= 0.5 and x.max() < n + 0.5):
        return (x - 0.5).astype(np.intp), None
    inside = (x >= 0.5) & (x < n + 0.5)
    return (np.where(inside, x, 1.0) - 0.5).astype(np.intp), ~inside


def _const_positions(
    subscript: Any,
    n: int,
    axis: int,
    name: str,
    boundaries: Mapping[str, Sequence[str]] | None,
) -> np.ndarray:
    """0-based positions along ``axis`` of a const array that some of the
    subscripts leave, by the array's declared policy (CONFORMANCE §5.5.5)."""
    policy = () if boundaries is None or name == _INLINE_CONST_NAME else boundaries.get(name, ())
    mode = policy[axis] if axis < len(policy) else "error"
    z = _nearest(subscript)
    if n and mode == "periodic":
        return (z - 1) % n
    if n and mode == "clamp":
        return np.clip(z, 1, n) - 1
    bad = int(z.min() if z.min() < 1 else z.max())
    raise ConstArrayOutOfRangeError(
        f"E_TREEWALK_CONSTARRAY_OOB: const array '{name}' index {bad} "
        f"out of range 1..{n} in dim {axis + 1}"
    )


def _index_count_error(count: int, arr_val: np.ndarray) -> NumpyInterpreterError:
    """The fault of ``count`` subscripts that do not fit ``arr_val``."""
    if arr_val.ndim == 0:
        return IndexOnScalarError()
    return NumpyInterpreterError(f"index got {count} indices for array of shape {arr_val.shape}")


def _gather_index(
    arr_val: float | np.ndarray,
    idxs: list[float | np.ndarray],
    const_name: str | None = None,
    boundaries: Mapping[str, Sequence[str]] | None = None,
) -> float | np.ndarray:
    """The gather at the core of an ``index`` node: ``arr_val`` already evaluated
    to a value and ``idxs`` to its (1-based) subscripts. Factored out of
    :func:`_eval_index` so the compiled ``index`` closure (:func:`_compile_expr`)
    performs the byte-identical gather and the two paths can never drift.

    A subscript outside its axis reads 0 (esm-spec §4.3.3, CONFORMANCE_SPEC
    §5.5.5), except in a const array, which ``const_name`` names
    (:func:`_const_gather_name`) and whose declared policy applies."""
    if not isinstance(arr_val, np.ndarray):
        # Scalar passed through: if no indices, return it; otherwise that's an error.
        if not idxs:
            return float(arr_val)
        raise IndexOnScalarError
    shape = arr_val.shape
    # Vectorized gather: at least one subscript is an ndarray (a whole-box tier
    # binds index symbols to ranges).
    if any([isinstance(i, np.ndarray) for i in idxs]):
        if len(idxs) != len(shape):
            raise _index_count_error(len(idxs), arr_val)
        positions = []
        for i in idxs:
            x = np.asarray(i, dtype=float)
            if not (x.size and x.item(x.argmin()) >= 0.5):
                break
            positions.append(np.subtract(x, _HALF).astype(np.intp))
        else:
            # None is before its axis. One past the end fails the read, which
            # spares every other read a test.
            try:
                return arr_val[tuple(positions)]
            except IndexError:
                pass
        positions = []
        outside = None
        for axis, (i, n) in enumerate(zip(idxs, shape)):
            position, beyond = _array_positions(i, n)
            if beyond is not None:
                if const_name is not None:
                    position = _const_positions(i, n, axis, const_name, boundaries)
                else:
                    outside = beyond if outside is None else outside | beyond
            positions.append(position)
        if outside is None:
            return arr_val[tuple(positions)]
        return _gather_or_zero(arr_val, tuple(positions), outside)
    if len(idxs) > len(shape):
        raise _index_count_error(len(idxs), arr_val)
    position = tuple([_scalar_position(i, n) for i, n in zip(idxs, shape)])
    # Partial index (fewer subscripts than dims) → the trailing-dims sub-array,
    # e.g. ``index(rg_src_poly[a,v,c], a)`` → the a-th (v,c) vertex ring. A full
    # index yields the scalar element. Mirrors the Julia setup-geometry
    # evaluator's partial-index slice (tree_walk.jl _geo_eval).
    partial = len(idxs) < len(shape)
    if -1 in position:
        if const_name is None:
            return np.zeros(shape[len(idxs) :]) if partial else 0.0
        position = tuple(
            int(_const_positions(i, n, axis, const_name, boundaries)) if at < 0 else at
            for axis, (at, i, n) in enumerate(zip(position, idxs, shape))
        )
    found = arr_val[position]
    return np.asarray(found, dtype=float) if partial else float(found)


def _gather_or_zero(
    arr: np.ndarray, positions: tuple[np.ndarray, ...], outside: np.ndarray
) -> np.ndarray:
    """``arr`` at ``positions``, and 0 where ``outside`` holds."""
    if arr.size == 0:
        return np.zeros(np.broadcast_shapes(outside.shape, *(z.shape for z in positions)))
    return np.where(outside, 0.0, arr[positions])


#: How many boxes the closure of one ``index`` keeps the positions of.
_LOOP_GATHER_CAP = 64


class _LoopGather:
    """The gather of one ``index`` whose subscripts depend on loop symbols only,
    over one box. The positions are found once, and whether they are inside the
    array once for each shape it takes, so that a read inside costs no test of
    its subscripts."""

    __slots__ = ("subscripts", "axes", "found")

    def __init__(self, subscripts: Sequence[Any], axes: Sequence[Any] = ()) -> None:
        self.subscripts = list(subscripts)
        #: The arrays the closure recognizes this box by, held so that no other
        #: array takes their identity.
        self.axes = axes
        self.found: dict[Shape, tuple[tuple[np.ndarray, ...], np.ndarray | None]] = {}

    def read(self, arr: Any, base: Any, ctx: EvalContext) -> np.ndarray:
        """The array ``arr`` of the operand ``base`` at every cell of the box."""
        if not isinstance(arr, np.ndarray):
            raise IndexOnScalarError
        found = self.found.get(arr.shape)
        if found is None:
            if len(self.subscripts) != arr.ndim:
                raise _index_count_error(len(self.subscripts), arr)
            located = [_array_positions(i, n) for i, n in zip(self.subscripts, arr.shape)]
            beyond = [outside for _, outside in located if outside is not None]
            outside = functools.reduce(np.logical_or, beyond) if beyond else None
            if len(self.found) >= _LOOP_GATHER_CAP:
                self.found.clear()
            found = self.found[arr.shape] = (tuple(z for z, _ in located), outside)
        positions, outside = found
        if outside is None:
            return arr[positions]
        name = _const_gather_name(base, ctx)
        if name is not None:
            return _gather_index(arr, self.subscripts, name, ctx.const_array_boundaries)
        return _gather_or_zero(arr, positions, outside)


def _loop_names_of_subscripts(subscripts: Sequence[Expr]) -> tuple[str, ...]:
    """The names ``subscripts`` read when they are arithmetic on nothing but names
    and numbers, so that a loop symbol for every name fixes their values; else
    none."""
    names: dict[str, None] = {}

    def arithmetic(e: Expr) -> bool:
        if isinstance(e, str):
            names[e] = None
            return True
        if not isinstance(e, ExprNode):
            return isinstance(e, (int, float))
        return (
            e.op in _COMPILED_OPS
            and e.op not in ("index", "const")
            and all(map(arithmetic, e.args))
        )

    return tuple(names) if all(map(arithmetic, subscripts)) else ()


def _gather_faq_value(
    faq: ExprNode, value: Any, subscripts: list[float | np.ndarray]
) -> float | np.ndarray:
    # The FAQ tiers evaluate the reduced-rank value. Full-rank indexing also
    # addresses the authored singleton slots.
    slots = faq.output_idx or []
    if len(slots) == len(subscripts):
        singletons = tuple(i for i, slot in enumerate(slots) if slot == 1)
        if singletons:
            value = np.expand_dims(value, axis=singletons)
    return _gather_index(value, subscripts)


def _faq_body_preserves_cell_axes(faq: ExprNode, ctx: EvalContext, symbols: set[str]) -> bool:
    bound = symbols | set(faq.ranges or {})
    return all(
        _is_box_scalar(expr, ctx, bound)
        for expr in (faq.expr, faq.filter, faq.key)
        if expr is not None
    )


def _free_frame_names(expr: Expr) -> frozenset[str]:
    """The names in ``expr`` no ``faq`` around them binds: the ``syms`` for
    which :func:`~.flatten._frame_symbol_occurs_free` holds. Kept on the node,
    like its compiled closure."""
    if isinstance(expr, str):
        return frozenset((expr,))
    if not isinstance(expr, ExprNode):
        return frozenset()
    names = getattr(expr, "_free_frame_names", None)
    if names is None:
        names = frozenset(iter_free_names(expr, binders=faq_loop_symbols, seen=set()))
        setattr(expr, "_free_frame_names", names)
    return names


def _is_box_scalar(
    expr: Expr, ctx: EvalContext, symbols: set[str], *, allow_faq: bool = True
) -> bool:
    """Check that a per-cell scalar expression preserves the enclosing box axes.

    A pointwise operator on cell scalars is safe. An index into an ordinary
    array must keep that array independent of the box: a synthetic loop axis
    would otherwise take the place of an authored axis in the index.
    """
    needs = _box_scalar_needs(expr, allow_faq)
    if needs is None:
        return False
    for kind, operand, rank in needs.values():
        if kind == "scalar":
            if operand not in symbols and _gather_operand_shape(operand, ctx) != ():
                return False
        elif kind == "faq":
            if not _faq_body_preserves_cell_axes(operand, ctx, symbols):
                return False
        else:
            if not symbols.isdisjoint(_free_frame_names(operand)):
                return False
            shape = _gather_operand_shape(operand, ctx)
            if shape is None or len(shape) != rank:
                return False
    return True


#: What an evaluation context must satisfy for one expression to be a cell
#: scalar, each requirement once: a name that is a loop symbol or a scalar, a
#: ``faq`` whose body preserves the cell axes, and an array of one rank that
#: reads no loop symbol. The key names the operand by its spelling or identity.
_BoxScalarNeeds = dict[tuple[str, Any, int], tuple[str, Any, int]]


def _box_scalar_needs(expr: Expr, allow_faq: bool) -> _BoxScalarNeeds | None:
    """The requirements of :func:`_is_box_scalar`, or ``None`` when no context
    makes ``expr`` a cell scalar. Kept on the node, like its compiled closure."""
    if not isinstance(expr, ExprNode):
        return {("scalar", expr, 0): ("scalar", expr, 0)} if isinstance(expr, str) else {}
    attr = "_box_scalar_needs_faq" if allow_faq else "_box_scalar_needs"
    try:
        return getattr(expr, attr)
    except AttributeError:
        needs: _BoxScalarNeeds = {}
        result = needs if _collect_box_scalar_needs(expr, allow_faq, needs, set()) else None
        setattr(expr, attr, result)
        return result


def _collect_box_scalar_needs(
    expr: Expr, allow_faq: bool, needs: _BoxScalarNeeds, seen: set[int]
) -> bool:
    if isinstance(expr, str):
        needs["scalar", expr, 0] = ("scalar", expr, 0)
    if not isinstance(expr, ExprNode) or id(expr) in seen:
        return True
    seen.add(id(expr))
    if expr.op == "faq":
        if not allow_faq or expr.output_idx:
            return False
        needs["faq", id(expr), 0] = ("faq", expr, 0)
        return True
    if expr.op == "index" and len(expr.args) > 1:
        base, *scalars = expr.args
        if isinstance(base, ExprNode) and base.op == "faq":
            if not allow_faq or len(base.output_idx or []) != len(scalars):
                return False
            needs["faq", id(base), 0] = ("faq", base, 0)
        else:
            key = base if isinstance(base, str) else id(base)
            needs["array", key, len(scalars)] = ("array", base, len(scalars))
    elif _cell_operator(expr) is not None or (expr.op == "Pre" and len(expr.args) == 1):
        scalars = expr.args
    elif expr.op == "const":
        return np.shape(expr.value) == ()
    else:
        return expr.op in ("true", "false")
    for scalar in scalars:
        if not _collect_box_scalar_needs(scalar, allow_faq, needs, seen):
            return False
    return True


def _is_scalar_operand(expr: Expr, ctx: EvalContext) -> bool:
    """Whether :func:`_gather_operand_shape` gives ``()``. A cell scalar outside
    any box is a scalar, which its few requirements settle without a walk."""
    return (
        _is_box_scalar(expr, ctx, set(), allow_faq=False) or _gather_operand_shape(expr, ctx) == ()
    )


def _eval_ifelse(
    cond: Any, args: list[Expr], evaluate: Callable[[int, EvalContext], Any], ctx: EvalContext
) -> Any:
    if np.ndim(cond) == 0:
        selected = 1 if cond else 2
        if ctx.recur is not None:
            return evaluate(selected, ctx)
        # An unselected scalar cannot contribute axes to the result.
        if _is_scalar_operand(args[3 - selected], ctx):
            return np.asarray(evaluate(selected, ctx))

    symbols = {name for name in ctx.index_box if np.ndim(ctx.locals.get(name))}
    # A packed selection has one axis of cells. Only pointwise scalar expressions
    # can use it. A nested FAQ may need the original Cartesian axes.
    if not symbols or not all(_is_box_scalar(arg, ctx, symbols, allow_faq=False) for arg in args):
        return _apply_ifelse(cond, evaluate(1, ctx), evaluate(2, ctx))

    # A nested map reshapes only the enclosing coordinates it captures.
    # Unused coordinates can retain incompatible axes or expand the mask.
    names = [
        name
        for name in ctx.index_box
        if name in symbols and any(name in _free_frame_names(arg) for arg in args)
    ]
    condition, *coordinates = np.broadcast_arrays(cond, *(ctx.locals[name] for name in names))
    mask = condition.astype(bool)
    if not mask.size:
        return np.empty(mask.shape)
    if mask.all():
        return np.broadcast_to(evaluate(1, ctx), mask.shape).copy()
    if not mask.any():
        return np.broadcast_to(evaluate(2, ctx), mask.shape).copy()

    def selected_values(index: int, cells: np.ndarray) -> np.ndarray:
        bindings = {**ctx.locals, **{name: axis[cells] for name, axis in zip(names, coordinates)}}
        return np.asarray(evaluate(index, replace(ctx, locals=bindings, shared_values=None)))

    yes = selected_values(1, mask)
    no = selected_values(2, ~mask)
    result = np.empty(mask.shape, dtype=np.result_type(yes, no))
    result[mask] = yes
    result[~mask] = no
    return result


def _is_rectangular_faq_map(faq: ExprNode) -> bool:
    outputs = faq.output_idx or []
    ranges = faq.ranges or {}
    return (
        bool(outputs)
        and len(outputs) == len(ranges)
        and set(outputs) == set(ranges)
        and faq.semiring in (None, "sum_product")
        and not faq.join
        and faq.filter is None
        and not faq.distinct
        and faq.key is None
        and faq.id is None
    )


def _gather_rectangular_faq_map(
    faq: ExprNode,
    subscripts: list[float | np.ndarray],
    ctx: EvalContext,
    outer: dict[str, np.ndarray],
) -> float | np.ndarray:
    """Bind each output symbol to the coordinate requested by its outer cell."""
    shape = np.broadcast_shapes(
        *(value.shape for value in outer.values()), *(np.shape(s) for s in subscripts)
    )
    outside = np.zeros(shape, dtype=bool)
    bindings = ctx.locals.copy()
    box = ctx.index_box.copy()
    for symbol, subscript in zip(faq.output_idx or [], subscripts):
        spec = _resolve_range_spec((faq.ranges or {})[symbol], ctx)
        if isinstance(spec, _RaggedRange):
            raise NumpyInterpreterError("a nested FAQ map has no dense extent for a ragged output")
        axis = index_values(spec)
        if not axis:
            return np.zeros(shape)
        position, beyond = _array_positions(subscript, len(axis))
        if beyond is not None:
            outside |= beyond
        bindings[symbol] = axis.start + float(axis.step) * position
        box[symbol] = axis
    cell = replace(ctx, locals=bindings, index_box=box, shared_values=None)
    result = _require_real(_compile_expr(faq.expr)(cell), "faq map body")
    return np.where(outside, 0.0, np.asarray(result, dtype=float))


def _gather_faq_over_box(
    faq: ExprNode, subscripts: list[float | np.ndarray], ctx: EvalContext
) -> float | np.ndarray | None:
    """Gather the FAQ at each cell of the captured outer ranges."""
    if faq.expr is None or not faq.output_idx or len(faq.output_idx) != len(subscripts):
        return None

    outer = {
        name: value
        for name, value in ctx.locals.items()
        if isinstance(value, np.ndarray) and value.ndim and name in _free_frame_names(faq)
    }
    if not outer:
        return None
    if not _faq_body_preserves_cell_axes(faq, ctx, set(outer)):
        raise NumpyInterpreterError("the nested FAQ body cannot preserve its per-cell array axes")
    if _is_rectangular_faq_map(faq):
        return _gather_rectangular_faq_map(faq, subscripts, ctx, outer)
    if outer.keys() - ctx.index_box.keys():
        raise NumpyInterpreterError("the nested FAQ captures an axis outside the rectangular box")

    # Keep the captured loops in the evaluation, but split each axis's subscript
    # (a position in the materialized array) from its authored loop coordinate.
    captures = []
    positions = []
    for name, values in ctx.index_box.items():
        if name not in outer:
            continue
        local = outer[name]
        start, stop = (values[0], values[-1]) if values else (1, 0)
        step = values[1] - start if len(values) > 1 else 1
        captures.append((name, start, step, stop))
        positions.append((local - start) / step + 1)
    # One cached specialization per source node. The current box is part of the
    # key because a cadence rebuild can resolve different index-set extents.
    signature = tuple(captures)
    cached = getattr(faq, "_closed_index_box", None)
    if cached is None or cached[0] != signature:
        closed = replace(
            faq,
            output_idx=[*(name for name, *_ in captures), *faq.output_idx],
            ranges={
                **{name: [start, step, stop] for name, start, step, stop in captures},
                **(faq.ranges or {}),
            },
        )
        faq._closed_index_box = (signature, closed)
    else:
        closed = cached[1]
    return _gather_faq_value(closed, _eval_faq(closed, ctx), [*positions, *subscripts])


def _free_names(expr: Expr) -> frozenset[str]:
    """The names in ``expr`` that nothing in it binds: a ``faq`` binds its loop
    symbols, and a ``makearray`` its ``output_idx``. Kept on the node."""
    if not isinstance(expr, ExprNode):
        return frozenset((expr,)) if isinstance(expr, str) else frozenset()
    names = getattr(expr, "_free_names", None)
    if names is None:
        names = frozenset(iter_free_names(expr, seen=set()))
        setattr(expr, "_free_names", names)
    return names


def _reads_box(names: frozenset[str], ctx: EvalContext) -> bool:
    """Whether one of ``names`` is a loop symbol that a whole-box tier has bound
    to an array of its values, one per cell."""
    return not names.isdisjoint(ctx.locals) and any(
        name in names and np.ndim(value) > 0 for name, value in ctx.locals.items()
    )


@dataclass
class _CellRead:
    """How ``index(base, …)`` reads a ``base`` that changes with the box, and the
    facts that way of reading rests on."""

    evaluate: Callable[[EvalContext], Any]
    shapes: dict[str, Shape | None] = field(default_factory=dict)
    faqs: dict[int, tuple[ExprNode, Shape | None]] = field(default_factory=dict)
    bounds: dict[str, tuple[float, float] | None] = field(default_factory=dict)

    def holds(self, ctx: EvalContext) -> bool:
        return (
            all(_name_shape_at_cell(name, ctx) == shape for name, shape in self.shapes.items())
            and all(_faq_shape(faq, ctx) == shape for faq, shape in self.faqs.values())
            and all(_box_bounds(name, ctx) == found for name, found in self.bounds.items())
        )


def _name_shape_at_cell(name: str, ctx: EvalContext) -> Shape | None:
    return () if name in ctx.locals else _gather_operand_shape(name, ctx)


def _faq_shape(faq: ExprNode, ctx: EvalContext) -> Shape | None:
    """The extents of the output symbols of ``faq``, where its ranges give them."""
    extents = []
    for symbol in faq.output_idx or []:
        if not isinstance(symbol, str):
            continue
        try:
            spec = _resolve_range_spec((faq.ranges or {})[symbol], ctx)
        except (NumpyInterpreterError, KeyError):
            return None
        if isinstance(spec, _RaggedRange):
            return None
        extents.append(len(index_values(spec)))
    return tuple(extents)


def _box_bounds(name: str, ctx: EvalContext) -> tuple[float, float] | None:
    values = ctx.locals.get(name)
    if values is None or not np.size(values):
        return None
    return float(np.min(values)), float(np.max(values))


def _index_of_cell_value(expr: ExprNode, ctx: EvalContext) -> float | np.ndarray:
    """``index(base, s…)`` where ``base`` reads a loop symbol of the box, so that
    its value over the box holds each cell's number at that cell's own position
    and is not the array the subscripts address (:mod:`.cell_reads`)."""
    base = expr.args[0]
    if isinstance(base, ExprNode) and base.op == "faq" and base.output_idx:
        idxs = [eval_expr(a, ctx) for a in expr.args[1:]]
        gathered = _gather_faq_over_box(base, idxs, ctx)
        if gathered is None:
            raise NumpyInterpreterError(
                f"index got {len(idxs)} indices for a faq over {base.output_idx}"
            )
        return gathered
    read: _CellRead | None = getattr(expr, "_cell_read", None)
    if read is None or not read.holds(ctx):
        read = _compile_cell_read(expr, ctx)
        setattr(expr, "_cell_read", read)
    return read.evaluate(ctx)


def _compile_cell_read(expr: ExprNode, ctx: EvalContext) -> _CellRead:
    read = _CellRead(evaluate=lambda _ctx: None)
    cell = replace(ctx, locals={name: 0 for name in ctx.locals})

    def faq_shape(faq: ExprNode) -> Shape | None:
        if id(faq) not in read.faqs:
            read.faqs[id(faq)] = (faq, _faq_shape(faq, ctx))
        return read.faqs[id(faq)][1]

    def shape_of(e: Expr) -> Shape | None:
        for name in _free_names(e):
            read.shapes[name] = _name_shape_at_cell(name, ctx)
        return _gather_operand_shape(e, cell, faq_shape)

    def bounds(name: str) -> tuple[float, float] | None:
        found = _box_bounds(name, ctx)
        read.bounds[name] = found
        return found

    base, *subscripts = expr.args
    if shape_of(base) == ():
        raise IndexOnScalarError
    reader = CellReader(shape_of, lambda e: _reads_box(_free_names(e), ctx), bounds, _cell_operator)
    try:
        element = reader.element(base, subscripts)
    except UnreadableCellError as error:
        raise NumpyInterpreterError(str(error)) from error
    read.evaluate = _compile_expr(element)
    return read


def _eval_index(expr: ExprNode, ctx: EvalContext) -> float | np.ndarray:
    if not expr.args:
        raise NumpyInterpreterError("index requires at least 1 arg (the array)")
    base = expr.args[0]
    # A CAUSAL SELF-READ (esm-spec §4.3.1.1), checked before every other channel
    # and before the array operand is evaluated at all: during the sweep the
    # array being defined exists nowhere else, so evaluating `args[0]` would only
    # find the bare-read fault. Unlike every other gather this one FAILS CLOSED
    # out of range instead of resolving to the §5.5.5 zero ghost. ``ctx.recur``
    # is ``None`` on every path but a recurrence sweep, so this costs every other
    # document one ``is None`` test.
    if ctx.recur is not None and base == ctx.recur.name:
        return ctx.recur.read([eval_expr(a, ctx) for a in expr.args[1:]])
    if isinstance(base, ExprNode):
        if len(expr.args) > 1:
            if _reads_box(_free_names(base), ctx):
                return _index_of_cell_value(expr, ctx)
            if not _compiler.every_tier_off() and _has_cell_conditional(base):
                return _compile_expr(expr)(ctx)
        if base.op == "faq":
            idxs = [eval_expr(a, ctx) for a in expr.args[1:]]
            gathered = _gather_faq_over_box(base, idxs, ctx)
            if gathered is not None:
                return gathered
            return _gather_faq_value(base, eval_expr(base, ctx), idxs)
    elif base in ctx.locals and len(expr.args) > 1 and np.ndim(ctx.locals[base]) > 0:
        return _index_of_cell_value(expr, ctx)
    arr_val = eval_expr(base, ctx)
    idxs = [eval_expr(a, ctx) for a in expr.args[1:]]
    return _gather_index(arr_val, idxs, _const_gather_name(base, ctx), ctx.const_array_boundaries)


def _ordered_product_gathers(
    body: Expr, all_syms: frozenset[str]
) -> list[tuple[str, list[str]]] | None:
    """Read a product of bare-symbol gathers in left-fold order.

    A product in the first operand continues the enclosing left fold. A
    product in any later operand has its own grouping and must be evaluated
    as a subtree.
    """
    if isinstance(body, ExprNode) and body.op == "*" and body.args:
        factors = _ordered_product_gathers(body.args[0], all_syms)
        if factors is None:
            return None
        rest = body.args[1:]
    else:
        factors = []
        rest = [body]
    for arg in rest:
        if not isinstance(arg, ExprNode) or arg.op != "index" or len(arg.args) < 2:
            return None
        var, *syms = arg.args
        if not isinstance(var, str) or not all(isinstance(s, str) and s in all_syms for s in syms):
            return None
        factors.append((var, syms))
    return factors


def _align_faq_factor(factor: np.ndarray, syms: list[str], box_syms: list[str]) -> np.ndarray:
    """Place each gather axis in its position within the full FAQ box."""
    positions = [box_syms.index(s) for s in syms]
    order = sorted(range(len(positions)), key=positions.__getitem__)
    shape = [1] * len(box_syms)
    for axis, pos in enumerate(positions):
        shape[pos] = factor.shape[axis]
    return factor.transpose(order).reshape(shape)


def _eval_faq_vectorized(
    body: Expr,
    ctx: EvalContext,
    out_syms: list[str],
    reduce_syms: list[str],
    sym_0based: dict[str, list[int]],
    out_shape: tuple[int, ...],
    reducer: str,
    empty_zero: float,
) -> np.ndarray | None:
    """Evaluate a literal body or a contraction of up to two plain gathers."""
    if reducer not in _REDUCE_IDENTITY:
        return _decline(
            "einsum", f"⊕ {reducer!r} is outside the '+', '*', 'max', 'min' this tier folds"
        )
    red_shape = tuple(len(sym_0based[s]) for s in reduce_syms)
    n_terms = math.prod(red_shape)
    literal = body.value if isinstance(body, ExprNode) and body.op == "const" else body
    if isinstance(literal, (int, float)) and not isinstance(literal, bool):
        if n_terms == 0:
            return np.full(out_shape, empty_zero, dtype=float)
        term = float(literal)
        acc = term
        if reducer in ("+", "*"):
            for _ in range(1, n_terms):
                acc = _reduce_step(reducer, acc, term)
        return np.full(out_shape, acc, dtype=float)
    if n_terms == 0:
        return _decline("einsum", "the contraction has an empty range")

    box_syms = out_syms + reduce_syms
    factors = _ordered_product_gathers(body, frozenset(box_syms))
    if factors is None or len(factors) > 2:
        return _decline(
            "einsum", "the body is not a product of up to two bare-symbol index gathers"
        )
    # `np.einsum` sums in blocks of SIMD lanes, not as the left fold of the
    # terms in index order (esm-spec §4.2, §4.3.1), so the product box is built
    # and folded in index order.
    total = math.prod(out_shape) * n_terms
    if reduce_syms and total > _CONTRACTION_BOX_CAP:
        return _decline("einsum", "the product exceeds the broadcast box cap")
    try:
        sliced = []
        for var, syms in factors:
            arr = _gather_faq_factor(var, syms, ctx, sym_0based)
            if arr is None:
                return _decline("einsum", f"{var!r} is not a plain array gather")
            sliced.append(arr)

        aligned = [
            _align_faq_factor(arr, syms, box_syms) for arr, (_, syms) in zip(sliced, factors)
        ]
        box_shape = out_shape + red_shape
        if (
            len(aligned) == 1
            or not reduce_syms
            or reducer not in ("+", "*")
            or total <= _CONTRACTION_TILE_CAP
        ):
            box = np.broadcast_to(_apply_mul(aligned), box_shape)
            return _fold_faq_box(reducer, box, out_shape)

        left, right = (np.broadcast_to(arr, box_shape) for arr in aligned)
        result = np.empty(out_shape, dtype=float)
        scratch = np.empty(_CONTRACTION_TILE_CAP, dtype=float)
        out_ndim = len(out_shape)
        for block in _faq_box_blocks(box_shape, _CONTRACTION_TILE_CAP):
            left_block = left[block]
            box = scratch[: left_block.size].reshape(left_block.shape)
            np.multiply(left_block, right[block], out=box)
            out_slice = block[:out_ndim]
            # A tile starting at zero on every reduce axis seeds its output cells.
            acc = np.asarray(result[out_slice]) if any(s.start for s in block[out_ndim:]) else None
            result[out_slice] = _fold_faq_box(
                reducer, box, box.shape[:out_ndim], acc, overwrite=True
            )
        return result
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline("einsum", f"the contraction raised {type(exc).__name__}: {exc}")


#: The longest axis whose values are kept between evaluations.
_SHARED_AXIS_CAP = 4096


@functools.lru_cache(maxsize=1024)
def _shared_axis(values: Sequence[int], axis: int, ndim: int) -> np.ndarray:
    shared = _axis_values(values, axis, ndim)
    shared.setflags(write=False)
    return shared


def _axis_values(values: Sequence[int], axis: int, ndim: int) -> np.ndarray:
    """``values`` shaped to broadcast on ``axis`` of an ``ndim``-D output box (so an
    N-D region body evaluates in one pass)."""
    return np.asarray(values, dtype=float).reshape([-1 if d == axis else 1 for d in range(ndim)])


def _box_axis(values: Sequence[int], axis: int, ndim: int) -> np.ndarray:
    """:func:`_axis_values`, as one read-only array for each short axis, by which a
    :class:`_LoopGather` recognizes its box."""
    if len(values) > _SHARED_AXIS_CAP:
        return _axis_values(values, axis, ndim)
    return _shared_axis(values if isinstance(values, range) else tuple(values), axis, ndim)


class _bound_index_box:
    """Bind each index symbol to its 1-based ``range`` reshaped to broadcast on
    its own axis of the ``len(syms)``-D box (so a body evaluates over the whole
    box in one pass), restoring ``ctx.locals`` on exit. The shared save / bind /
    restore of the whole-box vectorized paths (:func:`_materialize_map`,
    :func:`_eval_faq_reduce_vectorized`). A plain slotted context manager —
    not ``@contextmanager`` — because it brackets every vectorized faq
    evaluation on the RHS-hot path and the generator protocol's frame cost is
    measurable there."""

    __slots__ = ("ctx", "syms", "ranges", "prev", "prev_box")

    def __init__(self, ctx: EvalContext, syms: list[str], ranges: Sequence[Sequence[int]]) -> None:
        self.ctx = ctx
        self.syms = syms
        self.ranges = ranges

    def __enter__(self) -> None:
        ctx = self.ctx
        prev = dict(ctx.locals)
        self.prev = prev
        self.prev_box = ctx.index_box
        ctx.index_box = {**ctx.index_box, **dict(zip(self.syms, self.ranges))}
        try:
            ndim = len(self.syms)
            for axis, s in enumerate(self.syms):
                ctx.locals[s] = _box_axis(self.ranges[axis], axis, ndim)
        except BaseException:
            # The generator form restored ctx.locals even when binding itself
            # raised; keep that guarantee.
            ctx.locals = prev
            ctx.index_box = self.prev_box
            raise

    def __exit__(self, *exc: object) -> None:
        self.ctx.locals = self.prev
        self.ctx.index_box = self.prev_box


def _expand_reduce_range(spec: list[int]) -> list[int]:
    """Expand a contracted range in increasing index order (esm-spec §4.3.1)."""
    values = _expand_range(spec)
    if values and values[0] > values[-1]:
        values.reverse()
    return values


def _expand_reduce_ranges(resolved: dict[str, Any], reduce_syms: list[str]) -> list[list[int]]:
    """Expand each dense contracted range in ``reduce_syms`` axis order."""
    return [_expand_reduce_range(resolved[s]) for s in reduce_syms]


def _decline(tier: str, reason: str) -> None:
    """Record why ``tier`` could not take this aggregate, and decline.

    Always returns ``None`` — the ladder's decline signal — so a tier declines
    by writing ``return _decline("einsum", "...")``, and the reason reaches
    :class:`earthsci_ast.compiler.CompilerReport` and, under ``native``, the
    refusal that names the deepest one. A bare ``return None`` declines just as
    well and says nothing, which is what would make the chain unreadable. A
    no-op outside a :func:`earthsci_ast.compiler.use_policy` scope.
    """
    policy = _compiler.active_policy()
    if policy is not None:
        policy.decline(tier, reason)


def _enter_per_cell(tier: str) -> None:
    """A Python tree walk per output cell is about to start.

    Under ``compiler='native'`` — whole-box vectorized NumPy for EVERY document
    — it never does: this raises ``compiler_refused_rule`` naming the rule and
    the deepest decline reason. Under every other compiler it records the
    landing. Called at the entry of each per-cell evaluator rather than at the
    ladder's exit, so the refusal precedes the first cell, and so a per-cell
    evaluator reached by some path the dispatcher does not own is still covered.
    """
    policy = _compiler.active_policy()
    if policy is not None:
        policy.land_per_cell(tier)


def _fit_region_value(v: Any, region_shape: tuple[int, ...]) -> Any:
    """A ``makearray`` region value at the region's rank (esm-spec §4.3.2: an
    array value must match the region's shape "excluding singleton
    dimensions").

    A value of LOWER rank covers the region's non-singleton axes in order —
    the boundary face ``[[1,1],[1,n]]`` (or ``[[1,n],[1,1]]``) holding an
    aggregate over its one free axis — so the singleton axes are inserted.
    That is the Julia reference's rule; NumPy's right-aligned broadcast
    covers only the leading-singleton half of it. Anything else is left for
    the assignment to accept or reject as before.
    """
    if not isinstance(v, np.ndarray) or v.ndim == 0 or v.ndim >= len(region_shape):
        return v
    try:
        axes = region_value_axes(v.ndim, [n == 1 for n in region_shape])
    except ValueError:
        return v
    if v.shape == tuple(region_shape[d] for d in axes):
        return v.reshape(region_shape)
    return v


def _materialize_makearray_vectorized(
    ma: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_shape: tuple[int, ...],
    allow_codegen: bool = False,
) -> np.ndarray:
    """Materialize a ``makearray`` in one pass per region (no per-cell loop).

    Each region's body is evaluated with the output index symbols bound to that
    region's 1-based ``arange`` (reshaped to broadcast over the region box), and
    the resulting sub-array is written into the output slice. Regions are applied
    in order with last-wins overwrite — identical semantics to the scalar
    :func:`_eval_makearray`, but vectorized via shifted-slice ``index`` gathers.
    """
    regions = ma.regions or []
    values = ma.values or []
    if not regions or len(regions) != len(values):
        raise NumpyInterpreterError("makearray: empty or mismatched regions/values")
    ndim = len(out_syms)
    # Tier-1 codegen per region: each region's box binding is node-static (its
    # bounds are the node's own, its symbols the caller's out_syms), so the
    # region value lowers once to a flat generated function with the binding
    # baked in. Keyed by (out_syms, out_shape) in case one makearray node is
    # shared under parents that name the box differently. A ``None`` entry
    # means that region declined; it stays on the compiled closure.
    region_fns: list | None = None
    if allow_codegen and not _compiler.every_tier_off():
        key = (tuple(out_syms), tuple(out_shape))
        cache = getattr(ma, "_cg_regions", None)
        if cache is None:
            cache = {}
            ma._cg_regions = cache
        region_fns = cache.get(key)
        if region_fns is None:
            from . import numpy_codegen

            region_fns = []
            for region, val_expr in zip(regions, values):
                if len(region) != ndim:
                    region_fns.append(None)  # the loop below raises the mismatch
                    continue
                env: dict[str, np.ndarray] = {}
                for axis, (lo, hi) in enumerate(region):
                    vals = np.arange(int(lo), int(hi) + 1, dtype=float)
                    shp = [1] * ndim
                    shp[axis] = vals.size
                    env[out_syms[axis]] = vals.reshape(shp)
                region_fns.append(numpy_codegen.compile_box_body(val_expr, env))
            cache[key] = region_fns
    out = np.zeros(out_shape, dtype=float)
    for k, (region, val_expr) in enumerate(zip(regions, values)):
        if len(region) != ndim:
            raise NumpyInterpreterError("makearray region ndim mismatch")
        if is_empty_region(region):
            continue  # §4.3.2: an empty region's value is never consulted
        bounds = [(int(lo), int(hi)) for lo, hi in region]
        slicer = tuple(slice(lo - 1, hi) for lo, hi in bounds)
        ranges = [range(lo, hi + 1) for lo, hi in bounds]
        # The region value is the per-step stencil. Use its compiled body.
        fn = region_fns[k] if region_fns is not None else None
        with _bound_index_box(ctx, out_syms, ranges):
            v = fn(ctx) if fn is not None else _compile_expr(val_expr)(ctx)
        out[slicer] = _fit_region_value(v, tuple(map(len, ranges)))
    return out


def _materialize_map(
    body: Expr,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    node: ExprNode | None = None,
    dynamic: bool = False,
) -> np.ndarray | None:
    """Vectorized fast path for a pure (non-reducing) faq map — the shape
    finite-difference / level-set stencils take.

    Two patterns are handled, both by binding the output index symbols to
    ``arange`` vectors so the body evaluates over the whole index box in one
    pass (``index`` gathers become shifted slices, see :func:`_eval_index`):

    * ``index(makearray(...), x, y, ...)`` — an identity gather over a
      region-wise ``makearray`` (the discretized state RHS). Materialized
      region-by-region.
    * any other body — bound directly over the full box.

    Returns ``None`` (caller falls back to the scalar loop) if the body does not
    match or the vectorized evaluation does not produce the output shape.
    """
    if not out_syms or not out_shape:
        return _decline("map", "the node has no output symbols, or an empty output box")
    try:
        if (
            isinstance(body, ExprNode)
            and body.op == "index"
            and body.args
            and isinstance(body.args[0], ExprNode)
            and body.args[0].op == "makearray"
            and list(body.args[1:]) == list(out_syms)
        ):
            return _materialize_makearray_vectorized(
                body.args[0], ctx, out_syms, out_shape, allow_codegen=node is not None
            )

        fn = _codegen_box_fn(node, "_cg_map", body, out_syms, out_ranges_exp, dynamic=dynamic)
        with _bound_index_box(ctx, out_syms, out_ranges_exp):
            val = fn(ctx)
        # `np.asarray(..., dtype=float)` / `.astype(float)` below would DISCARD
        # an imaginary part behind a ComplexWarning; refuse instead.
        res = np.asarray(_require_real(val, "faq map body"), dtype=float)
        if res.shape == tuple(out_shape):
            return res
        return np.broadcast_to(res, tuple(out_shape)).astype(float)
    except (NumpyInterpreterError, IndexError, ValueError, TypeError) as exc:
        return _decline(
            "map",
            f"the body does not evaluate or broadcast over the box: {type(exc).__name__}: {exc}",
        )


# Maximum materialized out × reduce slab. A 2^22-cell float64 slab is ~32 MB.
_CONTRACTION_BOX_CAP = 1 << 22
# Reusable product scratch for plain two-gather sums and products (256 KiB).
_CONTRACTION_TILE_CAP = 1 << 15


def _fold_faq_box(
    reducer: str,
    box: np.ndarray,
    out_shape: tuple[int, ...],
    acc: np.ndarray | None = None,
    *,
    overwrite: bool = False,
) -> np.ndarray:
    """Fold a nonempty contraction block in C order, continuing any prior block.

    ``overwrite`` allows the fold to use a writable C-contiguous box as scratch.
    """
    n_out = math.prod(out_shape)
    n_terms = math.prod(box.shape[len(out_shape) :])
    if n_terms == 1:
        return _reduce_step_box(reducer, acc, box.reshape(out_shape)).copy()
    if reducer in ("+", "*"):
        ufunc = _REDUCE_UFUNCS[reducer]
        seq = (box if overwrite else box.copy(order="C")).reshape(n_out, n_terms)
        if acc is not None:
            ufunc(acc.ravel(), seq[:, 0], out=seq[:, 0])
        ufunc.accumulate(seq, axis=1, out=seq)
        return seq[:, -1].reshape(out_shape).copy()
    if reducer in ("max", "min") and n_terms <= 4:
        # A few slab-wise steps avoid a full-box mask and per-row gather indices.
        indices = np.ndindex(box.shape[len(out_shape) :])
        if acc is None:
            acc = box[(..., *next(indices))]
        for idx in indices:
            acc = _reduce_step_box(reducer, acc, box[(..., *idx)])
        return acc
    rows = box.reshape(n_out, n_terms)
    if reducer == "or":
        result = (rows != 0.0).any(axis=1).astype(float)
    else:
        # NumPy's reduction propagates NaN. Resolve zero ties in IEEE order.
        extreme = _REDUCE_UFUNCS[reducer].reduce(rows, axis=1)
        result = _signed_zero_extremum(reducer, extreme, rows)
    return _reduce_step_box(reducer, acc, result.reshape(out_shape))


def _faq_box_blocks(shape: tuple[int, ...], cap: int) -> Iterator[tuple[slice, ...]]:
    """Rectangular slices in C order, each covering at most ``cap`` cells."""
    widths = [1] * len(shape)
    for axis in reversed(range(len(shape))):
        widths[axis] = min(shape[axis], cap)
        cap //= widths[axis]
    for block in np.ndindex(*((n + w - 1) // w for n, w in zip(shape, widths))):
        yield tuple(slice(b * w, (b + 1) * w) for b, w in zip(block, widths))


def _is_plain_gather_product(body: Expr, syms: frozenset[str]) -> bool:
    if isinstance(body, ExprNode) and body.op == "*" and body.args:
        return all(_is_plain_gather_product(factor, syms) for factor in body.args)
    return _ordered_product_gathers(body, syms) is not None


def _eval_faq_contraction_blocks(
    body: Expr,
    ctx: EvalContext,
    syms: list[str],
    out_ranges: list[list[int]],
    red_ranges: list[list[int]],
    out_shape: tuple[int, ...],
    red_shape: tuple[int, ...],
    reducer: str,
) -> np.ndarray:
    fn = _closure_box_fn(body, "the contraction is evaluated in bounded broadcast blocks")
    result = np.empty(out_shape, dtype=float)
    for out_slice in _faq_box_blocks(out_shape, _CONTRACTION_BOX_CAP):
        out_block = [values[s] for values, s in zip(out_ranges, out_slice)]
        block_shape = tuple(map(len, out_block))
        red_cap = _CONTRACTION_BOX_CAP // math.prod(block_shape)
        acc = None
        for red_slice in _faq_box_blocks(red_shape, red_cap):
            red_block = [values[s] for values, s in zip(red_ranges, red_slice)]
            with _bound_index_box(ctx, syms, out_block + red_block):
                term = fn(ctx)
            shape = block_shape + tuple(map(len, red_block))
            box = np.broadcast_to(np.asarray(_require_real(term, "aggregate body"), float), shape)
            acc = _fold_faq_box(reducer, box, block_shape, acc)
        result[out_slice] = acc
    return result


# A dynamically-keyed codegen cache (a {"from": ...}-ranged node) stops
# compiling new variants past this many distinct boxes — a box that genuinely
# varies per call would otherwise recompile forever.
_CODEGEN_DYN_CAP = 8
# Content keys hash every range value; past this many total values the per-call
# key cost stops being negligible next to the numpy work, so decline.
_CODEGEN_DYN_KEY_CAP = 4096


def _codegen_build(
    body: Expr, syms: list[str], range_lists: list[list[int]]
) -> Callable[[EvalContext], Any] | None:
    """Build the Tier-1 generated evaluator for ``body`` over the box binding
    ``syms[axis] -> range_lists[axis]``. The baked environment is built by the
    same reshape rule as :class:`_bound_index_box`, so the folded constants
    are the exact arrays the caller binds into ``ctx.locals``."""
    from . import numpy_codegen

    ndim = len(syms)
    env: dict[str, np.ndarray] = {}
    for axis, s in enumerate(syms):
        env[s] = _axis_values(range_lists[axis], axis, ndim)
    return numpy_codegen.compile_box_body(body, env)


def _codegen_box_fn(
    node: ExprNode | None,
    attr: str,
    body: Expr,
    syms: list[str],
    range_lists: list[list[int]],
    dynamic: bool = False,
) -> Callable[[EvalContext], Any]:
    """Resolve the evaluator for a box-bound body: the source-codegen'd
    function (numpy_codegen, Tier 1) specialized to this node's box when
    available, else the compiled closure.

    A STATIC node (dispatch prep cached — all ranges dense literals) caches one
    function on ``node`` under ``attr`` (``None`` = declined once, stays
    declined). A DYNAMIC node (a ``{"from": ...}`` range, resolved against the
    registry per call) caches per RESOLVED box under ``attr + "_dyn"``, keyed
    by the box content itself — so a registry that hands back a different box
    is simply a cache miss and compiles its own specialization, never a stale
    binding. ``node`` is ``None`` where the caller cannot vouch for a cache
    home at all; those stay on the closure tier."""
    if node is None:
        return _closure_box_fn(body, "the caller vouches for no cache home for this node")
    if _compiler.every_tier_off():
        return _closure_box_fn(body, "source codegen is off")
    if not dynamic:
        fn = getattr(node, attr, _MISSING)
        if fn is _MISSING:
            fn = _codegen_build(body, syms, range_lists)
            setattr(node, attr, fn)
        return _codegen_or_closure(fn, body)
    if sum(len(r) for r in range_lists) > _CODEGEN_DYN_KEY_CAP:
        return _closure_box_fn(
            body, f"the resolved box has more than {_CODEGEN_DYN_KEY_CAP} total range values"
        )
    dyn_attr = attr + "_dyn"
    cache = getattr(node, dyn_attr, None)
    if cache is None:
        cache = {}
        setattr(node, dyn_attr, cache)
    key = tuple((s, tuple(r)) for s, r in zip(syms, range_lists))
    fn = cache.get(key, _MISSING)
    if fn is _MISSING:
        if len(cache) >= _CODEGEN_DYN_CAP:
            return _closure_box_fn(
                body, f"this dynamic node has already compiled {_CODEGEN_DYN_CAP} box variants"
            )
        fn = _codegen_build(body, syms, range_lists)
        cache[key] = fn
    return _codegen_or_closure(fn, body)


def _closure_box_fn(body: Expr, reason: str) -> Callable[[EvalContext], Any]:
    """The compiled-closure box evaluator, recording why codegen was not used.

    A codegen decline is a COST decline, never a refusal: the closure evaluates
    the same body over the same whole box and answers identically. It is recorded
    so the report says whether a rule's box body was specialized source or the
    generic closure.
    """
    _decline("codegen", reason)
    policy = _compiler.active_policy()
    if policy is not None:
        policy.note_codegen(False)
    return _compile_expr(body)


def _codegen_or_closure(fn: Any, body: Expr) -> Callable[[EvalContext], Any]:
    """``fn`` if the emitter produced one, else the closure. ``None`` here is
    the emitter's own decline, already cached on the node."""
    if fn is None:
        return _closure_box_fn(body, "the emitter declined this body")
    policy = _compiler.active_policy()
    if policy is not None:
        policy.note_codegen(True)
    return fn


def _eval_faq_contraction_broadcast(
    body: Expr,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    reducer: str,
    empty_zero: float,
    node: ExprNode | None = None,
    dynamic: bool = False,
) -> np.ndarray | None:
    """Whole-box fast path for a PLAIN contraction (no join / filter / ragged
    range) whose body the einsum decomposer rejects — affine or computed
    subscripts, indicator ``*`` gates, ``index`` gathers into nested arrays.
    That is the §9.6.8 reduced-rank / contracted gather shape (the ESD duo
    grid's halo-strip remaps), which otherwise costs one Python tree walk per
    (output cell × contraction point): the Python mirror of EarthSciAST.jl's
    affine-stencilizer contraction unroll (fd81e922f).

    The output indices AND the contracted indices are each bound to their own
    broadcast axis of the combined ``out × reduce`` box, the body is evaluated
    ONCE over that box, and the reduce axes are then ⊕-folded SEQUENTIALLY in
    ``_cartesian`` order (last symbol fastest). Per output cell the fold
    performs exactly the term order and operation chain of :func:`_reduce_over_gated`
    (:func:`_reduce_step_box` reproduces :func:`_reduce_step` element-wise), so
    the result is bit-for-bit the scalar path's answer; only the per-cell
    Python walk is gone.

    Plain gather products can also stream over bounded blocks. Other bodies
    must fit within :data:`_CONTRACTION_BOX_CAP` and evaluate with array-bound
    symbols or this tier declines.
    """
    if not reduce_syms:
        return _decline("broadcast", "the node does not contract; the pure-map tier handles it")
    red_ranges_exp = _expand_reduce_ranges(resolved, reduce_syms)
    if any(len(r) == 0 for r in red_ranges_exp):
        # Empty contracted range: every cell reduces over nothing — the
        # semiring identity 0̄ fill, exactly the scalar path's answer.
        return np.full(out_shape, empty_zero, dtype=float)
    red_shape = tuple(len(r) for r in red_ranges_exp)
    total = math.prod(out_shape) * math.prod(red_shape)
    if total > _CONTRACTION_BOX_CAP:
        syms = out_syms + reduce_syms
        if _is_plain_gather_product(body, frozenset(syms)):
            try:
                return _eval_faq_contraction_blocks(
                    body, ctx, syms, out_ranges_exp, red_ranges_exp, out_shape, red_shape, reducer
                )
            except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
                return _decline("broadcast", f"the body could not evaluate in blocks: {exc}")
        return _decline(
            "broadcast",
            f"the combined out × reduce box is {total} cells, over the "
            f"{_CONTRACTION_BOX_CAP}-cell materialization cap",
        )
    # Tier-1 codegen over the combined out × reduce box: the axis order below
    # (out symbols first, then the contracted symbols) is the order the baked
    # environment is built in, so the folded constants are the bound arrays.
    fn = _codegen_box_fn(
        node,
        "_cg_contract",
        body,
        out_syms + reduce_syms,
        out_ranges_exp + red_ranges_exp,
        dynamic=dynamic,
    )
    try:
        with _bound_index_box(ctx, out_syms + reduce_syms, out_ranges_exp + red_ranges_exp):
            box = fn(ctx)
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline(
            "broadcast",
            f"the body rejected array-bound index symbols: {type(exc).__name__}: {exc}",
        )
    try:
        box = np.asarray(_require_real(box, "aggregate body"), dtype=float)
        box = np.broadcast_to(box, tuple(out_shape) + red_shape)
    except (NumpyInterpreterError, ValueError, TypeError) as exc:
        return _decline("broadcast", f"the body's result will not broadcast to out × reduce: {exc}")
    return _fold_faq_box(reducer, box, out_shape)


def _join_admits_mask(
    gates: list[_JoinGate],
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
) -> np.ndarray | None:
    """Dense boolean ``out_shape`` mask of the index tuples the join gates admit.

    The vectorized form of :func:`_join_admits` over the whole output box: a cell
    is admitted iff every gate's two key columns are equal. Returns ``None`` if a
    gate references a range symbol that is not an output index (only a pure map's
    output-index joins can be expressed as a dense mask), or if ANY gate is an
    OVERLAP gate.

    An overlap gate DECLINES on purpose. §5.5.6 requires its candidate set to
    DRIVE enumeration, and every caller of this function materialises the whole
    ``out × reduce`` box before masking it — precisely the ``O(N_c·N_r)`` work
    (66.3M terms on isrm.esm) the driver exists to remove, and it would allocate
    that box as well. Declining routes the node to the driven scalar path
    (:func:`_eval_faq_scalar`), which is both faster and, because it
    preserves the ⊕-accumulation order of the filtered full product, bit-exact.
    """
    mask = np.ones(out_shape, dtype=bool)
    if not gates:
        return mask
    axis_of = {s: k for k, s in enumerate(out_syms)}
    ndim = len(out_syms)
    for g in gates:
        if g.candidates is not None:
            return None
        sym_l, sym_r, codes_l, codes_r = g.sym_l, g.sym_r, g.codes_l, g.codes_r
        if sym_l not in axis_of or sym_r not in axis_of:
            return None
        al, ar = axis_of[sym_l], axis_of[sym_r]
        col_l = np.array([codes_l[v] for v in out_ranges_exp[al]])
        col_r = np.array([codes_r[v] for v in out_ranges_exp[ar]])
        shp_l = [1] * ndim
        shp_l[al] = col_l.size
        shp_r = [1] * ndim
        shp_r[ar] = col_r.size
        mask = mask & (col_l.reshape(shp_l) == col_r.reshape(shp_r))
    return mask


def _join_has_overlap(expr: ExprNode) -> bool:
    """True iff any of ``expr``'s join clauses is a §5.5.6 spatial ``overlap``
    gate. Read straight off the RAW clause — no resolution, no broad phase — so
    the dispatcher can route an overlap-gated node to the driven scalar path
    without every dense fast path first building (and discarding) the candidate
    set."""
    for clause in getattr(expr, "join", None) or []:
        if isinstance(clause, dict) and clause.get("overlap") is not None:
            return True
    return False


def _eval_faq(expr: ExprNode, ctx: EvalContext) -> np.ndarray:
    """Evaluate a faq node, and let no unverified refusal out of it.

    Under a strict ``native`` the ladder refuses the moment a per-cell walk is
    reached. But a tier also declines when the body simply RAISES — an
    unresolved symbol, an out-of-range gather, an ``index`` applied to a scalar —
    and then the refusal blames the compiler for a fault that is not its. The
    per-cell walk would not have answered either; it would have raised the same
    error, which is the diagnostic the caller needs.

    So a refusal is a claim that has to be earned: re-run the node once,
    non-strictly, and let it stand only if the walk SUCCEEDS. If the walk raises,
    that error is the truth and it propagates instead. The re-run costs one
    whole-node evaluation, on the refusal path only, for a build that is about to
    fail either way.

    ``verified`` marks the node that was re-run, so an enclosing aggregate does
    not evaluate itself again over a refusal an inner one has already settled.
    """
    policy = _compiler.active_policy()
    if policy is None or not policy.strict:
        return _seed_sum_from_identity(expr, _eval_faq_dispatch(expr, ctx))
    try:
        return _seed_sum_from_identity(expr, _eval_faq_dispatch(expr, ctx))
    except _compiler.CompilerRefusedRuleError as refusal:
        if refusal.verified:
            raise
        refusal.verified = True
        with _compiler.use_policy(policy.verifying()):
            # Raises the real error, or returns — in which case the walk works
            # and the refusal below is a true statement about the compiler.
            _eval_faq_dispatch(expr, ctx)
        raise


def _seed_sum_from_identity(expr: ExprNode, out: Any) -> Any:
    """A ``+`` reduction's fold is seeded from 0̄ = +0.0 (esm-spec §4.3.1), so a
    non-empty sum whose terms are all ``-0.0`` is ``+0.0``. Every tier folds
    from the first admitted term instead; the two differ only in that case,
    since ``+0.0 + t`` is ``t`` for every ``t`` but ``-0.0`` and a sum that
    starts from ``+0.0`` never reaches ``-0.0``. So one ``+ 0.0`` per output cell,
    which changes nothing but a ``-0.0``, turns any tier's result into the
    0̄-seeded fold. A node that contracts nothing is a map, not a fold."""
    if _resolve_semiring(expr)[0] != "+":
        return out
    if getattr(expr, "distinct", None) or getattr(expr, "key", None) is not None:
        return out
    outs = {s for s in (expr.output_idx or []) if isinstance(s, str)}
    if not any(s not in outs for s in (expr.ranges or {})):
        return out
    if isinstance(out, np.ndarray):
        return out + 0.0 if out.dtype.kind == "f" else out
    if isinstance(out, float):
        return out + 0.0
    return out


def _eval_faq_dispatch(expr: ExprNode, ctx: EvalContext) -> np.ndarray:
    """Evaluate a faq body over its output index box.

    Returns an ndarray whose shape is the cartesian product of the ranges for
    each symbolic index in ``output_idx``. The reduction over contracted indices
    is parameterized by the node's ``semiring`` (RFC semiring-faq-unified-ir
    §5.1): the ⊕ operator and the empty-reduction identity 0̄ come from the closed
    registry. Range references of the form ``{"from": <name>}`` are resolved
    against the index-set registry (§5.2). A vectorized numpy fast path (einsum /
    outer-reduce) is used when the semiring's ⊗ is multiplication; the scalar
    loop covers every other case (``+``/``∧`` products, ragged bounds, affine
    subscripts, bare names).
    """
    if expr.expr is None:
        raise NumpyInterpreterError("faq requires an 'expr' body")
    raw_ranges = expr.ranges or {}

    # Per-node dispatch prep cache: for a node whose range specs are all dense
    # literal lists, everything computed below (symbol partition, semiring
    # resolution, expanded ranges, output shape) is a pure function of the NODE
    # — no ctx enters — yet it was re-derived on every one of the ~300k faq
    # evaluations a stiff solve makes. Cache it on the ExprNode (like
    # ``_compiled_fn``); the cached lists are never mutated downstream. Any
    # ``{"from": ...}`` reference resolves against ctx.index_sets, so such
    # nodes stay uncached and take the original path unchanged.
    prep = getattr(expr, "_faq_prep", None)
    if prep is not None:
        (
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            reducer,
            empty_zero,
            otimes,
            red_ranges_exp,
            sym_0based,
        ) = prep
        ragged_reduce = False
    else:
        output_idx = list(expr.output_idx or [])

        out_syms = [s for s in output_idx if isinstance(s, str)]
        for s in out_syms:
            if s not in raw_ranges:
                raise NumpyInterpreterError(f"faq output index {s!r} has no declared range")

        reducer, empty_zero, otimes = _resolve_semiring(expr)

        # Resolve {"from": ...} index-set references (RFC §5.2). Dense list ranges
        # pass through unchanged, so existing faq fixtures are byte-for-byte
        # identical; ragged sets become per-parent dynamic bounds.
        resolved = {s: _resolve_range_spec(raw_ranges[s], ctx) for s in raw_ranges}

        out_ranges_exp = []
        for s in out_syms:
            rs = resolved[s]
            if isinstance(rs, _RaggedRange):
                raise NumpyInterpreterError(
                    f"output index {s!r} cannot reference a ragged index set: ragged "
                    f"sets are per-parent and have no dense output extent (RFC §5.2)"
                )
            out_ranges_exp.append(_expand_range(rs))
        out_shape = tuple(len(r) for r in out_ranges_exp)

        reduce_syms = [s for s in raw_ranges if s not in out_syms]
        ragged_reduce = any(isinstance(resolved[s], _RaggedRange) for s in reduce_syms)

        red_ranges_exp = None
        sym_0based = None
        if all(isinstance(v, (list, tuple)) for v in raw_ranges.values()):
            # Static dense node: precompute the reduce expansions + 0-based
            # lists too (identical to the inline construction below) and cache.
            red_ranges_exp = _expand_reduce_ranges(resolved, reduce_syms)
            sym_0based = {}
            for s, r in zip(out_syms, out_ranges_exp):
                sym_0based[s] = [x - 1 for x in r]
            for s, r in zip(reduce_syms, red_ranges_exp):
                sym_0based[s] = [x - 1 for x in r]
            expr._faq_prep = (
                out_syms,
                out_ranges_exp,
                out_shape,
                reduce_syms,
                resolved,
                reducer,
                empty_zero,
                otimes,
                red_ranges_exp,
                sym_0based,
            )

    # M2: a value-equality join (RFC §5.3) and/or a boolean filter predicate
    # gate which index combinations contribute a ⊗-term. They share one scalar
    # gated path; the vectorized einsum fast path cannot express the gate, so it
    # is bypassed whenever either is present. Nodes with neither flow through the
    # unchanged M1 fast / scalar paths below and stay byte-for-byte identical.
    join_clauses = getattr(expr, "join", None)
    filter_expr = getattr(expr, "filter", None)
    # CONFORMANCE_SPEC §5.6.1: a numeric evaluator runs a SCALAR bool_and_or
    # reduction and rejects an array-valued one. A value-invention node
    # (`distinct`, a `key`) or an addressable producer (`id`) yields an index set
    # rather than an array, and is not this.
    if (
        reducer == "or"
        and out_syms
        and reduce_syms
        and not getattr(expr, "distinct", None)
        and getattr(expr, "key", None) is None
        and getattr(expr, "id", None) is None
    ):
        raise NumpyInterpreterError(
            "array-valued `bool_and_or` reduction: the numeric evaluators reject a "
            "`bool_and_or` faq that has output indices and contracts one "
            "(CONFORMANCE_SPEC §5.6.1); a scalar one, with no output index, runs"
        )
    # An OVERLAP gate (§5.5.6) DRIVES enumeration rather than filtering it, so
    # every path that would materialise the dense ``out × reduce`` box and mask
    # it is bypassed outright — that box is exactly the ``O(N_c·N_r)`` work the
    # driver exists to remove (66.3M terms on isrm.esm), and building it would
    # also allocate it. Detected from the RAW clause here, BEFORE resolution, so
    # the O(nq·nc) broad phase is built once (in the driven scalar path) rather
    # than once per declining fast path.
    overlap_gated = _join_has_overlap(expr)
    if ragged_reduce and overlap_gated:
        raise NumpyInterpreterError(
            "aggregate 'join' with a ragged contracted range is not "
            "supported for spatial overlap gates (CONFORMANCE_SPEC §5.5.6)"
        )

    # A recurrence sweep declines EVERY reordering / batching path below
    # (CONFORMANCE_SPEC §5.19.2). The cells of a recurrence are not independent,
    # so there is no equivalence to appeal to: a whole-array overlay, a fused or
    # tiled kernel, a parallel-prefix accumulation or a batched leaf computes
    # something else, and a reassociation of the body is a different number in
    # binary floating point. The scalar per-cell evaluator is the only path whose
    # term order is §4.3.1's, so it is the only one a recurrence may take —
    # including for a nested aggregate INSIDE a recurrence body, which reads the
    # partially built array just as the outer body does. A ragged contraction
    # keeps its own (already per-output-cell, non-reordering) path below.
    # One aggregate node enters the ladder: the decline chain starts empty, and
    # whichever tier answers below carries it into the compiler report.
    policy = _compiler.active_policy()
    if policy is not None:
        policy.begin_node()

    if ctx.recur is not None and not ragged_reduce:
        if policy is not None:
            policy.decline(
                "dispatcher",
                "a recurrence sweep: its cells are not independent, so CONFORMANCE_SPEC "
                "§5.19.2 forbids every reordering, batching and prefix-accumulating path "
                "— the per-cell walk is the only one whose term order is §4.3.1's",
            )
        return _eval_faq_scalar(
            expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            raw_ranges,
            reducer,
            empty_zero,
            filter_expr,
        )

    # `compiler="interpreter"`: every fast tier off. The reference evaluator's
    # whole value is being a SECOND implementation of the answer the fast tiers
    # produce (esm-libraries-spec §2.5.10), so it is selected here rather than
    # being reached by letting each tier decline in turn — a tier that happened
    # to accept would make the oracle the thing it is checking. The ragged and
    # join/filter DISPATCH below is semantics, not speed, so it still applies.
    if policy is not None and policy.every_tier_off:
        policy.decline("interpreter", "compiler='interpreter': every fast tier is off")
        if ragged_reduce:
            return _eval_faq_ragged(
                expr,
                ctx,
                out_syms,
                out_ranges_exp,
                out_shape,
                reduce_syms,
                resolved,
                reducer,
                empty_zero,
                filter_expr,
            )
        return _eval_faq_scalar(
            expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            raw_ranges,
            reducer,
            empty_zero,
            filter_expr if (join_clauses or filter_expr is not None) else None,
        )

    # A node nested in an enclosing whole-box evaluation whose body or filter
    # reads an enclosing index symbol: that symbol is bound to an ARRAY over the
    # enclosing box, and every tier below lays its own axes out from axis 0, so
    # it would compare and gather the enclosing index against this node's own
    # axes elementwise — the wrong window, silently. Only the tier that puts the
    # enclosing box in front of this node's own axes may take it.
    outer = _enclosing_array_refs(expr, ctx, raw_ranges)
    if outer:
        if not ragged_reduce:
            nested = _eval_faq_reduce_nested(
                expr,
                ctx,
                outer,
                out_syms,
                reduce_syms,
                resolved,
                raw_ranges,
                reducer,
                empty_zero,
                filter_expr,
            )
            if nested is not None:
                if policy is not None:
                    policy.land("nested-reduce")
                return nested
        else:
            _decline("nested-reduce", "a ragged range under an enclosing whole-box binding")
        if ragged_reduce:
            return _eval_faq_ragged(
                expr,
                ctx,
                out_syms,
                out_ranges_exp,
                out_shape,
                reduce_syms,
                resolved,
                reducer,
                empty_zero,
                filter_expr,
            )
        return _eval_faq_scalar(
            expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            raw_ranges,
            reducer,
            empty_zero,
            filter_expr,
        )

    if (join_clauses or filter_expr is not None) and not ragged_reduce:
        # Forward cumulative (prefix) reduction (esm-spec §4.3.1): recognized
        # BEFORE the dense gated paths, because they would materialize the whole
        # N×N triangle just to mask half of it away. Declines (→ None) for
        # anything that is not exactly a forward scan.
        scan = _eval_faq_prefix_scan(
            expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            reducer,
            empty_zero,
        )
        if scan is not None:
            if policy is not None:
                policy.land("prefix-scan")
            return scan
        # An overlap gate drives enumeration (§5.5.6): the entries are built
        # from its candidate pairs, never from the dense box the tiers below
        # would mask, so it is the only whole-array tier an overlap-gated node
        # reaches.
        if overlap_gated:
            driven = _eval_faq_overlap_driven(
                expr,
                ctx,
                out_syms,
                out_ranges_exp,
                out_shape,
                reduce_syms,
                resolved,
                raw_ranges,
                reducer,
                empty_zero,
                filter_expr,
            )
            if driven is not None:
                if policy is not None:
                    policy.land("overlap-driven")
                return driven
        # Reuse the invariant prefix of a join-gated product across cadence
        # builds. Other bodies fall through to the general gated reduction.
        op = (
            None
            if overlap_gated
            else _eval_faq_operator_cached(
                expr,
                ctx,
                out_syms,
                out_ranges_exp,
                out_shape,
                reduce_syms,
                resolved,
                raw_ranges,
                reducer,
                empty_zero,
                filter_expr,
            )
        )
        if op is not None:
            if policy is not None:
                policy.land("operator-cache")
            return op
        # The whole (out × reduce) box + its filter and/or equi-join mask evaluate
        # in one vectorized pass, collapsing the dense per-(i,j) Python loop of the
        # conservative-regrid APPLY reductions (A_j row-sums, weighted field
        # regrids) to a handful of numpy ops. The equi-join is coded to a dense
        # combined-box mask (:func:`_join_admits_mask`) instead of the per-cell
        # ``_join_admits`` gate; the vectorized reduce declines (→ None) on
        # anything it cannot broadcast (or a key that is not a box axis), so the
        # scalar loop still covers those cases.
        vec = (
            None
            if overlap_gated
            else _eval_faq_reduce_vectorized(
                expr,
                ctx,
                out_syms,
                out_ranges_exp,
                out_shape,
                reduce_syms,
                resolved,
                reducer,
                empty_zero,
                filter_expr,
                raw_ranges,
            )
        )
        if vec is not None:
            if policy is not None:
                policy.land("gated-reduce")
            return vec
        # The gated PURE MAP (no contracted range). Last in the sub-ladder
        # because every tier above it needs a contraction, so this is the one
        # that answers what they all decline — the shape that walked per cell by
        # construction before it existed. Overlap-gated nodes are excluded for
        # the same reason as above: their candidate set drives enumeration.
        gmap = (
            None
            if overlap_gated
            else _eval_faq_gated_map(
                expr,
                ctx,
                out_syms,
                out_ranges_exp,
                out_shape,
                reduce_syms,
                raw_ranges,
                empty_zero,
                reducer,
                filter_expr,
            )
        )
        if gmap is not None:
            if policy is not None:
                policy.land("gated-map")
            return gmap
        return _eval_faq_scalar(
            expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            raw_ranges,
            reducer,
            empty_zero,
            filter_expr,
        )

    if ragged_reduce:
        # No dense box exists (each output cell has its own term count), so the
        # one whole-array tier lays the cells' terms end to end instead.
        csr = _eval_faq_ragged_csr(
            expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            reducer,
            empty_zero,
            filter_expr,
        )
        if csr is not None:
            if policy is not None:
                policy.land("ragged-csr")
            return csr
        return _eval_faq_ragged(
            expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            reducer,
            empty_zero,
            filter_expr,
        )

    if red_ranges_exp is None:
        # Non-static node (a {"from": ...} range): derive per call, as before.
        red_ranges_exp = _expand_reduce_ranges(resolved, reduce_syms)
        sym_0based = {}
        for s, r in zip(out_syms, out_ranges_exp):
            sym_0based[s] = [x - 1 for x in r]
        for s, r in zip(reduce_syms, red_ranges_exp):
            sym_0based[s] = [x - 1 for x in r]

    # The vectorized path multiplies factors, so it is valid only when the
    # semiring's ⊗ is × (sum_product, max_product, and the legacy no-semiring
    # case). For ⊗ = + (min_sum / max_sum) or ⊗ = ∧ (bool_and_or) the body is a
    # sum / conjunction and the scalar loop carries the correct semantics.
    if otimes == "*":
        fast = _eval_faq_vectorized(
            expr.expr, ctx, out_syms, reduce_syms, sym_0based, out_shape, reducer, empty_zero
        )
        if fast is not None:
            if policy is not None:
                policy.land("einsum")
            return fast
    elif policy is not None:
        policy.decline("einsum", f"⊗ is {otimes!r}, not the × this tier factors the body into")

    # Tier-1 codegen: a node whose dispatch prep is cached (all ranges dense
    # literals) has a STATIC box and bakes its binding into one generated
    # function; a {"from": ...}-ranged node resolves its box per call, so its
    # generated functions are cached per resolved-box CONTENT instead (a
    # registry change is a cache miss, never a stale binding).
    cg_dynamic = getattr(expr, "_faq_prep", None) is None

    # Whole-box broadcast contraction: the plain contractions the einsum
    # decomposer rejects (affine / computed subscripts, indicator gates — the
    # §9.6.8 duo halo-strip gathers). Valid for EVERY semiring because the body
    # is evaluated as written (no factoring); only the ⊕ fold is lifted from
    # per-cell to whole-box, in the identical term order, so the answer is
    # bit-for-bit the scalar loop's. Declines (→ None) to the scalar loop.
    if reduce_syms:
        unrolled = _eval_faq_contraction_broadcast(
            expr.expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            resolved,
            reducer,
            empty_zero,
            node=expr,
            dynamic=cg_dynamic,
        )
        if unrolled is not None:
            if policy is not None:
                policy.land("broadcast")
            return unrolled

    # Pure-map (no contraction) vectorized fast path: stencils — affine
    # subscripts, sums, sqrt/max/min, makearray regions — that the einsum
    # decomposer above rejects. Binds the output indices to ranges and evaluates
    # the body over the whole box via shifted-slice gathers, one pass instead of
    # one Python interpreter pass per cell. Falls through on any mismatch.
    if not reduce_syms:
        mapped = _materialize_map(
            expr.expr, ctx, out_syms, out_ranges_exp, out_shape, node=expr, dynamic=cg_dynamic
        )
        if mapped is not None:
            if policy is not None:
                policy.land("map")
            return mapped

    # Scalar fallback: the general scalar evaluator with no join/filter gate — one
    # ⊗-term per contraction point, reduced with ⊕. Shares the output-cell walk
    # and the gated reduction with the join/filter path (a plain reduction is the
    # gate-free case), so both flow through one code path.
    return _eval_faq_scalar(
        expr,
        ctx,
        out_syms,
        out_ranges_exp,
        out_shape,
        reduce_syms,
        resolved,
        raw_ranges,
        reducer,
        empty_zero,
        filter_expr=None,
    )


def _iter_output_cells(
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
) -> Iterator[tuple[tuple[int, ...], dict[str, int]]]:
    """Yield ``(multi_idx, local_binding)`` for every cell of the output box.

    ``local_binding`` maps each output index symbol to its 1-based range value at
    that cell. Shared by every scalar faq path (plain / ragged / join+filter)
    so the output-cell walk and the index-symbol binding live in one place."""
    it = np.ndindex(*out_shape) if out_shape else [()]
    for multi_idx in it:
        local_binding: dict[str, int] = {}
        for s, pos, r in zip(out_syms, multi_idx, out_ranges_exp):
            local_binding[s] = r[pos]
        yield multi_idx, local_binding


def _resolve_ragged_join(
    expr: ExprNode, resolved: dict[str, Any], ctx: EvalContext
) -> list[_JoinGate]:
    if not expr.join:
        return []
    positions = {}
    for sym, spec in resolved.items():
        if isinstance(spec, _RaggedRange):
            # The key column is shared by slot position. Each parent's
            # contraction still visits only the prefix given by its own length.
            offsets = np.asarray(_resolve_keyed_factor(spec.offsets, ctx))
            extent = int(round(float(offsets.max(initial=0))))
            positions[sym] = list(range(1, extent + 1))
        else:
            positions[sym] = _expand_range(spec)
    return _resolve_join(expr, expr.ranges or {}, positions, ctx)


def _ragged_pair_driver(
    reduce_syms: list[str], resolved: dict[str, Any], gates: list[_JoinGate]
) -> tuple[_RaggedRange, Callable[[int], list[tuple[int, int]]]] | None:
    """Drive a two-axis contraction from its active slots and matching IDs."""
    if len(reduce_syms) != 2:
        return None
    ragged_axes = [s for s in reduce_syms if isinstance(resolved[s], _RaggedRange)]
    if len(ragged_axes) != 1:
        return None
    (slot,) = ragged_axes
    ragged = resolved[slot]
    if any(p in reduce_syms for p in ragged.of):
        return None
    slot_axis = reduce_syms.index(slot)
    dense = reduce_syms[1 - slot_axis]
    for gate in gates:
        if gate.codes_l is None or gate.codes_r is None:
            continue
        if (gate.sym_l, gate.sym_r) == (slot, dense):
            slot_codes, dense_codes = gate.codes_l, gate.codes_r
            break
        if (gate.sym_l, gate.sym_r) == (dense, slot):
            slot_codes, dense_codes = gate.codes_r, gate.codes_l
            break
    else:
        return None

    buckets: dict[int, list[int]] = {}
    for pos, code in dense_codes.items():
        buckets.setdefault(code, []).append(pos)
    rank = {pos: i for i, pos in enumerate(dense_codes)}

    def pairs(length: int) -> list[tuple[int, int]]:
        if slot_axis == 0:
            return [(k, j) for k in range(1, length + 1) for j in buckets.get(slot_codes[k], ())]
        matches = [(j, k) for k in range(1, length + 1) for j in buckets.get(slot_codes[k], ())]
        # Stable sort keeps the ascending slot order for equal dense ranks.
        matches.sort(key=lambda pair: rank[pair[0]])
        return matches

    return ragged, pairs


def _eval_faq_ragged(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    reducer: str,
    empty_zero: float,
    filter_expr: Expr | None = None,
) -> np.ndarray:
    """Scalar evaluation path for aggregates whose contracted bounds are ragged.

    A ragged reduce range depends on the enclosing (output) indices via its
    ``offsets`` factor, so the contracted ranges are recomputed for each output
    point — the named, first-class form of the per-parent dynamic bound (RFC
    §5.2). Non-ragged reduce ranges in the same node expand statically. A
    ragged range whose parent is itself contracted is expanded per value of
    that parent, the parent outer (:func:`_ragged_cell_tuples`). A ``filter``
    skips the points it excludes.
    """
    _enter_per_cell("ragged")
    gates = _resolve_ragged_join(expr, resolved, ctx)
    driver = _ragged_pair_driver(reduce_syms, resolved, gates)
    out = np.zeros(out_shape, dtype=float)
    for multi_idx, local_binding in _iter_output_cells(out_syms, out_ranges_exp, out_shape):
        parent_binding = dict(ctx.locals)
        parent_binding.update(local_binding)
        if driver is None:
            tuples = _ragged_cell_tuples(reduce_syms, resolved, ctx, parent_binding)
        else:
            ragged, pairs = driver
            tuples = pairs(len(_expand_ragged(ragged, ctx, parent_binding)))
        out[multi_idx] = _reduce_over_gated(
            expr.expr,
            ctx,
            local_binding,
            reduce_syms,
            tuples,
            reducer,
            empty_zero,
            gates=gates,
            filter_expr=filter_expr,
        )
    return out


def _ragged_nest_order(reduce_syms: list[str], resolved: dict[str, Any]) -> list[int]:
    """The contracted symbols' visit order, as positions into ``reduce_syms``:
    the declared order (first outermost, :func:`_cartesian`'s), except that a
    ragged symbol moves after every CONTRACTED parent it names, stably — its
    bound is only known once that parent is bound (esm-spec §4.3.1 "Ragged
    ranges")."""
    n = len(reduce_syms)
    pos = {s: i for i, s in enumerate(reduce_syms)}

    def parents(i: int) -> list[int]:
        rs = resolved[reduce_syms[i]]
        if not isinstance(rs, _RaggedRange):
            return []
        return [pos[p] for p in rs.of if p in pos and pos[p] != i]

    order: list[int] = []
    placed = [False] * n
    while len(order) < n:
        nxt = next(
            (i for i in range(n) if not placed[i] and all(placed[j] for j in parents(i))),
            None,
        )
        if nxt is None:  # a cycle (never valid): the first unplaced symbol
            nxt = placed.index(False)
        placed[nxt] = True
        order.append(nxt)
    return order


def _ragged_cell_tuples(
    reduce_syms: list[str],
    resolved: dict[str, Any],
    ctx: EvalContext,
    parent_binding: dict[str, int],
) -> list[tuple[int, ...]]:
    """One output cell's contraction points over ragged ranges, in visit order,
    each point a tuple in ``reduce_syms`` order. Without a contracted parent this
    is :func:`_cartesian` of the cell's ranges; with one it is the nest of
    :func:`_ragged_nest_order`, each level's range expanded under the values
    the outer levels bound."""
    order = _ragged_nest_order(reduce_syms, resolved)
    reduce_set = set(reduce_syms)
    nested = any(
        isinstance(resolved[s], _RaggedRange) and any(p in reduce_set for p in resolved[s].of)
        for s in reduce_syms
    )
    if not nested:
        red_ranges: list[list[int]] = []
        for s in reduce_syms:
            rs = resolved[s]
            if isinstance(rs, _RaggedRange):
                red_ranges.append(_expand_ragged(rs, ctx, parent_binding))
            else:
                red_ranges.append(_expand_range(rs))
        return _cartesian(red_ranges)
    points: list[tuple[int, ...]] = []
    cur = [0] * len(reduce_syms)
    binding = dict(parent_binding)

    def walk(depth: int) -> None:
        if depth == len(order):
            points.append(tuple(cur))
            return
        i = order[depth]
        s = reduce_syms[i]
        rs = resolved[s]
        vals = (
            _expand_ragged(rs, ctx, binding) if isinstance(rs, _RaggedRange) else _expand_range(rs)
        )
        for v in vals:
            cur[i] = v
            binding[s] = v
            walk(depth + 1)

    walk(0)
    return points


# ---------------------------------------------------------------------------
# Flat-entry tiers: the contractions that have no dense box. A ragged range
# (§5.2) gives each output cell its own term count, and an overlap gate
# (§5.5.6) admits only its candidate tuples, so neither can be one
# ``out × reduce`` broadcast. Both are instead enumerated as a FLAT vector of
# (output cell, contraction tuple) entries — grouped by output cell in C order,
# each group in the per-cell walk's own term order — the body is evaluated once
# over that vector, and the groups are ⊕-folded by :func:`_segmented_fold`.
# ---------------------------------------------------------------------------


def _segmented_fold(
    reducer: str, vals: np.ndarray, counts: np.ndarray, empty_zero: float
) -> np.ndarray:
    """⊕-fold consecutive groups of ``vals``: group ``r`` is the next
    ``counts[r]`` entries, folded left to right — the per-cell walk's
    :func:`_reduce_step` chain exactly, element-wise through
    :func:`_reduce_step_box`, so each group's result is bit-for-bit the per-cell
    walk's. An empty group is the semiring identity ``empty_zero``.

    The fold advances one TERM POSITION at a time over every group still that
    long (groups are visited longest first, so the live ones are a prefix), which
    is O(entries) element work in ``max(counts)`` vector steps. A few long groups
    (a scalar reduction, a dense row) instead fold group by group with a
    ufunc ``accumulate``, a sequential left fold, for the ⊕ whose step is that
    ufunc (``+`` and ``*``).
    """
    n_rows = counts.size
    out = np.full(n_rows, empty_zero, dtype=float)
    if vals.size == 0:
        return out
    starts = np.zeros(n_rows, dtype=np.int64)
    np.cumsum(counts[:-1], out=starts[1:])
    order = np.argsort(-counts, kind="stable")
    desc = counts[order]
    n_live = int(np.count_nonzero(desc))
    max_count = int(desc[0])
    ufunc = {"+": np.add, "*": np.multiply}.get(reducer)
    if ufunc is not None and n_live < max_count:
        for r in order[:n_live]:
            s = int(starts[r])
            out[r] = ufunc.accumulate(vals[s : s + int(counts[r])])[-1]
        return out
    neg = -desc
    live = order[:n_live]
    acc = _reduce_step_box(reducer, None, vals[starts[live]])
    acc = np.array(acc, dtype=float)
    for p in range(1, max_count):
        n_p = int(np.searchsorted(neg, -p, side="left"))
        rows = order[:n_p]
        acc[:n_p] = _reduce_step_box(reducer, acc[:n_p], vals[starts[rows] + p])
    out[live] = acc
    return out


def _masked_row_fold(
    reducer: str, term2d: np.ndarray, admit2d: np.ndarray, empty_zero: float
) -> np.ndarray:
    """⊕-fold each row's ADMITTED terms left to right, seeded from the first
    admitted term — :func:`_segmented_fold` over ``term2d[admit2d]``, bit for bit
    — in a fixed number of whole-array steps rather than one per term position.
    A row that admits nothing is the semiring identity ``empty_zero``.

    * ``+`` / ``*``: a non-admitted slot becomes ``-0.0`` / ``1.0``, the exact
      identities (``x + -0.0`` and ``x * 1.0`` are ``x`` for every ``x``, a
      ``-0.0`` or a NaN included), so a sequential ``ufunc.accumulate`` along the
      row is the admitted terms' fold, its first step the first admitted term.
      ``+0.0`` would not do: ``-0.0 + 0.0`` is ``+0.0``.
    * ``max`` / ``min``: the :func:`_reduce_step` chain replaces its accumulator
      only by a term that strictly beats it, so it ends on the FIRST admitted
      term equal to the extremum — unless an admitted term is a NaN, which
      makes the row NaN (esm-spec §4.2).
    * ``or``: 1 if any admitted term is non-zero.
    """
    n_rows = term2d.shape[0]
    out = np.full(n_rows, empty_zero, dtype=float)
    if term2d.size == 0:
        return out
    live = admit2d.any(axis=1)
    if reducer == "or":
        hit = (admit2d & (term2d != 0.0)).any(axis=1)
        out[live] = np.where(hit[live], 1.0, 0.0)
        return out
    if reducer in ("+", "*"):
        ufunc = np.add if reducer == "+" else np.multiply
        seq = np.where(admit2d, term2d, -0.0 if reducer == "+" else 1.0)
        acc = ufunc.accumulate(seq, axis=1, out=seq)[:, -1]
        out[live] = acc[live]
        return out
    is_max = reducer == "max"
    rows = np.arange(n_rows)
    has_nan = (admit2d & np.isnan(term2d)).any(axis=1)
    extreme = (np.fmax if is_max else np.fmin).reduce(
        np.where(admit2d, term2d, -np.inf if is_max else np.inf), axis=1
    )
    at = np.argmax(admit2d & (term2d == extreme[:, None]), axis=1)
    res = np.where(has_nan, np.nan, term2d[rows, at])
    res = _signed_zero_extremum(reducer, res, term2d, admit2d)
    out[live] = res[live]
    return out


#: About how many box elements of whole-array work one Python-level numpy step
#: costs: :func:`_fold_admitted_rows` steps through the admitted terms when that
#: is cheaper than a pass over the whole box.
_FOLD_STEP_COST = 2048


def _fold_admitted_rows(
    reducer: str, term2d: np.ndarray, admit2d: np.ndarray, empty_zero: float
) -> np.ndarray:
    """⊕-fold each row's admitted terms left to right, the per-cell walk's
    fold. Both routes give the same bits; this picks the cheaper. A sparse box
    with short rows packs its admitted terms and steps through them
    (:func:`_segmented_fold`, one numpy step per term position, or per row for
    a few long ``+`` / ``*`` rows); otherwise :func:`_masked_row_fold` folds the
    whole box in a fixed number of passes."""
    counts = admit2d.sum(axis=1).astype(np.int64)
    max_count = int(counts.max()) if counts.size else 0
    n_live = int(np.count_nonzero(counts))
    steps = min(max_count, n_live) if reducer in ("+", "*") else max_count
    if steps * _FOLD_STEP_COST < term2d.size:
        vals = np.ascontiguousarray(term2d[admit2d], dtype=float)
        return _segmented_fold(reducer, vals, counts, empty_zero)
    return _masked_row_fold(reducer, term2d, admit2d, empty_zero)


def _row_chunks(counts: np.ndarray, cap: int) -> Iterator[tuple[int, int]]:
    """Consecutive ``[lo, hi)`` row blocks of at most ``cap`` entries each (a
    single row over the cap is its own block), so a flat-entry tier's working
    set stays bounded at any N."""
    n_rows = counts.size
    if n_rows == 0:
        return
    ends = np.cumsum(counts, dtype=np.int64)
    lo = 0
    base = 0
    while lo < n_rows:
        hi = int(np.searchsorted(ends, base + cap, side="right"))
        hi = max(hi, lo + 1)
        yield lo, hi
        base = int(ends[hi - 1])
        lo = hi


def _array_locals(ctx: EvalContext) -> bool:
    """Whether an enclosing whole-box tier has bound an index symbol to an array
    — a flat-entry vector would not broadcast against it."""
    return any(isinstance(v, np.ndarray) and v.ndim > 0 for v in ctx.locals.values())


def _eval_body_on_entries(
    body: Expr, ctx: EvalContext, bindings: dict[str, np.ndarray], n: int, tier: str
) -> np.ndarray | None:
    """``body`` evaluated once over ``n`` flat entries, with each symbol bound
    to its per-entry value vector; ``None`` (declined, recording ``tier``) when
    the body does not evaluate and broadcast over them."""
    prev = dict(ctx.locals)
    try:
        for s, v in bindings.items():
            ctx.locals[s] = np.asarray(v, dtype=float)
        got = _compile_expr(body)(ctx)
        vals = np.asarray(_require_real(got, "aggregate body"), dtype=float)
        return np.ascontiguousarray(np.broadcast_to(vals, (n,)))
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline(
            tier,
            f"the body does not evaluate over the flat entries: {type(exc).__name__}: {exc}",
        )
    finally:
        ctx.locals = prev


def _eval_faq_ragged_csr(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    reducer: str,
    empty_zero: float,
    filter_expr: Expr | None = None,
) -> np.ndarray | None:
    """Whole-array tier for a contraction over a RAGGED range (esm-spec §4.3.1
    ``{from, of}``, RFC §5.2): the CSR form of :func:`_eval_faq_ragged`.

    Each output cell's term count is read from the ``offsets`` keyed factor for
    every cell at once; the entries are then the cells' terms laid end to end
    (CSR), each cell's in :func:`_cartesian` order (last contracted symbol
    fastest) with a ragged symbol running ``1..offsets[parent]``. The body is
    evaluated over the entries — the ``values`` factor is read once per entry,
    through the body's own gather — and :func:`_segmented_fold` folds each cell's
    terms in that order. Work is O(total entries), never a padded
    ``rows × max row length`` box, and the answer is bit-for-bit the per-cell
    walk's.

    A ragged range whose parent is itself contracted is expanded level by level
    in :func:`_ragged_nest_order` (:func:`_ragged_nest_entries`), the per-cell
    walk's nest. A ``filter`` is evaluated over the entries and the excluded ones
    are dropped before the body, as the per-cell walk skips them.

    Declines inside a recurrence sweep (§5.19.2), when an enclosing tier has
    bound an index symbol to an array, or when a ragged range's parent is
    neither an index of the node nor a scalar enclosing binding.
    """
    tier = "ragged-csr"
    if ctx.recur is not None:
        return _decline(tier, "a recurrence sweep reads the array it builds")
    if _array_locals(ctx):
        return _decline(tier, "an enclosing tier bound an index symbol to an array")
    gates = _resolve_ragged_join(expr, resolved, ctx)
    n_rows = int(np.prod(out_shape, dtype=np.int64))
    if out_shape:
        cell = np.indices(out_shape).reshape(len(out_shape), n_rows)
    else:
        cell = np.zeros((0, 1), dtype=np.intp)
    out_vals = {
        s: np.asarray(r, dtype=np.int64)[cell[a]]
        for a, (s, r) in enumerate(zip(out_syms, out_ranges_exp))
    }
    out = np.empty(n_rows, dtype=float)

    driver = _ragged_pair_driver(reduce_syms, resolved, gates)
    if driver is not None:
        ragged, pairs = driver
        lengths = _ragged_lengths(ragged, ctx, out_vals, n_rows, tier)
        if lengths is None:
            return None
        for lo, hi, row, tuples in _ragged_pair_chunks(lengths, pairs):
            cols = np.asarray(tuples, dtype=np.int64).reshape(-1, 2)
            bindings = {s: v[lo + row] for s, v in out_vals.items()}
            bindings.update(zip(reduce_syms, cols.T))
            folded = _fold_ragged_entries(
                expr,
                ctx,
                row,
                bindings,
                hi - lo,
                filter_expr,
                reducer,
                empty_zero,
                tier,
                gates=gates,
            )
            if folded is None:
                return None
            out[lo:hi] = folded
        return out.reshape(out_shape)

    reduce_set = set(reduce_syms)
    if any(
        isinstance(resolved[s], _RaggedRange) and any(p in reduce_set for p in resolved[s].of)
        for s in reduce_syms
    ):
        built = _ragged_nest_entries(ctx, n_rows, out_vals, reduce_syms, resolved, tier)
        if built is None:
            return None
        row_all, bind_all = built
        counts = np.bincount(row_all, minlength=n_rows).astype(np.int64)
        starts = np.zeros(n_rows + 1, dtype=np.int64)
        np.cumsum(counts, out=starts[1:])
        for lo, hi in _row_chunks(counts, _CONTRACTION_BOX_CAP):
            a, b = int(starts[lo]), int(starts[hi])
            folded = _fold_ragged_entries(
                expr,
                ctx,
                row_all[a:b] - lo,
                {s: v[a:b] for s, v in bind_all.items()},
                hi - lo,
                filter_expr,
                reducer,
                empty_zero,
                tier,
                gates=gates,
            )
            if folded is None:
                return None
            out[lo:hi] = folded
        return out.reshape(out_shape)

    # Per contracted symbol: its per-row length (ragged) or its value list (dense).
    sizes: list[np.ndarray | int] = []
    dense_vals: dict[str, np.ndarray] = {}
    for s in reduce_syms:
        rs = resolved[s]
        if not isinstance(rs, _RaggedRange):
            vals = np.asarray(_expand_range(rs), dtype=np.int64)
            dense_vals[s] = vals
            sizes.append(int(vals.size))
            continue
        n = _ragged_lengths(rs, ctx, out_vals, n_rows, tier)
        if n is None:
            return None
        sizes.append(n)

    counts = np.ones(n_rows, dtype=np.int64)
    for sz in sizes:
        counts = counts * sz
    for lo, hi in _row_chunks(counts, _CONTRACTION_BOX_CAP):
        c = counts[lo:hi]
        n_ent = int(c.sum())
        row = np.repeat(np.arange(lo, hi, dtype=np.int64), c)
        first = np.zeros(hi - lo, dtype=np.int64)
        np.cumsum(c[:-1], out=first[1:])
        t = np.arange(n_ent, dtype=np.int64) - first[row - lo]
        bindings: dict[str, np.ndarray] = {s: v[row] for s, v in out_vals.items()}
        for s, sz in zip(reversed(reduce_syms), reversed(sizes)):
            size = sz if isinstance(sz, int) else sz[row]
            digit = t % size
            t = t // size
            bindings[s] = dense_vals[s][digit] if s in dense_vals else digit + 1
        folded = _fold_ragged_entries(
            expr,
            ctx,
            row - lo,
            bindings,
            hi - lo,
            filter_expr,
            reducer,
            empty_zero,
            tier,
            gates=gates,
        )
        if folded is None:
            return None
        out[lo:hi] = folded
    return out.reshape(out_shape)


def _ragged_pair_chunks(
    lengths: np.ndarray, pairs: Callable[[int], list[tuple[int, int]]]
) -> Iterator[tuple[int, int, np.ndarray, list[tuple[int, int]]]]:
    """Batch whole rows of matched tuples for the CSR fold."""
    start = 0
    rows: list[int] = []
    tuples: list[tuple[int, int]] = []
    for row, length in enumerate(lengths):
        matches = pairs(length)
        if rows and len(rows) + len(matches) > _CONTRACTION_BOX_CAP:
            yield start, row, np.asarray(rows, dtype=np.int64), tuples
            start, rows, tuples = row, [], []
        rows.extend([row - start] * len(matches))
        tuples.extend(matches)
    if start < len(lengths):
        yield start, len(lengths), np.asarray(rows, dtype=np.int64), tuples


def _ragged_lengths(
    rs: _RaggedRange,
    ctx: EvalContext,
    bound: dict[str, np.ndarray],
    n: int,
    tier: str,
) -> np.ndarray | None:
    """Each entry's ``offsets[parent…]`` for the ragged range ``rs``, its parents
    read from ``bound`` (one value per entry) or a scalar enclosing binding;
    clipped below at 0. ``None`` (declined) when a parent is neither, or the
    offsets factor does not resolve."""
    try:
        off = np.asarray(_resolve_keyed_factor(rs.offsets, ctx), dtype=float)
        if off.ndim == 0:
            return np.full(n, max(int(round(float(off))), 0), dtype=np.int64)
        parents = []
        for p in rs.of:
            if p in bound:
                parents.append(bound[p])
            elif p in ctx.locals and np.ndim(ctx.locals[p]) == 0:
                parents.append(np.full(n, int(ctx.locals[p]), dtype=np.int64))
            else:
                return _decline(
                    tier,
                    f"ragged set {rs.name!r} has parent {p!r}, which is neither an "
                    f"index of the node nor a scalar enclosing binding",
                )
        lengths = np.rint(_gather_factor(rs.offsets, off, parents, ctx)).astype(np.int64)
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline(tier, f"the offsets factor does not resolve: {type(exc).__name__}: {exc}")
    return np.maximum(np.broadcast_to(lengths, (n,)), 0)


def _ragged_nest_entries(
    ctx: EvalContext,
    n_rows: int,
    out_vals: dict[str, np.ndarray],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    tier: str,
) -> tuple[np.ndarray, dict[str, np.ndarray]] | None:
    """The flat entries of a ragged contraction with a CONTRACTED parent:
    ``(row, bindings)``, grouped by output row in C order and, within a row, in
    the per-cell walk's nest (:func:`_ragged_nest_order`). Built one level at a
    time: every entry so far is repeated by the next symbol's length under the
    values already bound, so a ragged symbol's parent is bound before it is
    read. ``None`` (declined) over the materialization cap."""
    row = np.arange(n_rows, dtype=np.int64)
    bind: dict[str, np.ndarray] = dict(out_vals)
    for i in _ragged_nest_order(reduce_syms, resolved):
        s = reduce_syms[i]
        rs = resolved[s]
        dense = None
        if isinstance(rs, _RaggedRange):
            n = _ragged_lengths(rs, ctx, bind, row.size, tier)
            if n is None:
                return None
        else:
            dense = np.asarray(_expand_range(rs), dtype=np.int64)
            n = np.full(row.size, dense.size, dtype=np.int64)
        total = int(n.sum())
        if total > _CONTRACTION_BOX_CAP:
            return _decline(
                tier,
                f"{total} entries, over the {_CONTRACTION_BOX_CAP}-entry materialization cap",
            )
        rep = np.repeat(np.arange(row.size, dtype=np.int64), n)
        first = np.zeros(row.size, dtype=np.int64)
        np.cumsum(n[:-1], out=first[1:])
        digit = np.arange(total, dtype=np.int64) - first[rep]
        row = row[rep]
        bind = {k: v[rep] for k, v in bind.items()}
        bind[s] = dense[digit] if dense is not None else digit + 1
    return row, bind


def _fold_ragged_entries(
    expr: ExprNode,
    ctx: EvalContext,
    row: np.ndarray,
    bindings: dict[str, np.ndarray],
    n_rows: int,
    filter_expr: Expr | None,
    reducer: str,
    empty_zero: float,
    tier: str,
    *,
    gates: Sequence[_JoinGate] = (),
) -> np.ndarray | None:
    """⊕-fold the flat entries of ``n_rows`` output rows (``row`` 0-based within
    them, grouped and in visit order): apply the equality gates and filter,
    evaluate the body over the admitted entries, and fold each row in order — the
    per-cell walk's skip-then-fold, bit for bit. ``None`` when declined."""
    if gates and row.size:
        kept = np.ones(row.size, dtype=bool)
        for gate in gates:
            left, li = np.unique(bindings[gate.sym_l], return_inverse=True)
            right, ri = np.unique(bindings[gate.sym_r], return_inverse=True)
            lc = np.array([gate.codes_l[v] for v in left])
            rc = np.array([gate.codes_r[v] for v in right])
            kept &= lc[li] == rc[ri]
        row = row[kept]
        bindings = {s: v[kept] for s, v in bindings.items()}
    if filter_expr is not None and row.size:
        prev = dict(ctx.locals)
        try:
            for s, v in bindings.items():
                ctx.locals[s] = np.asarray(v, dtype=float)
            kept = np.asarray(_require_real(_compile_expr(filter_expr)(ctx), "aggregate filter"))
            kept = _entry_aligned_mask(kept, row.size)
        except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
            return _decline(
                tier,
                f"the filter does not evaluate over the flat entries: {type(exc).__name__}: {exc}",
            )
        finally:
            ctx.locals = prev
        row = row[kept]
        bindings = {s: v[kept] for s, v in bindings.items()}
    vals = _eval_body_on_entries(expr.expr, ctx, bindings, int(row.size), tier)
    if vals is None:
        return None
    counts = np.bincount(row, minlength=n_rows).astype(np.int64)
    return _segmented_fold(reducer, vals, counts, empty_zero)


def _value_positions(range_vals: list[int], probe: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """``(found, axis_index)`` for each 1-based value in ``probe`` against the
    expanded range ``range_vals``: whether it is a member, and its position."""
    rv = np.asarray(range_vals, dtype=np.int64)
    sorter = np.argsort(rv, kind="stable")
    srt = rv[sorter]
    pos = np.searchsorted(srt, probe)
    pos_c = np.minimum(pos, max(srt.size - 1, 0))
    found = (pos < srt.size) & (srt[pos_c] == probe) if srt.size else np.zeros(probe.size, bool)
    return found, sorter[pos_c]


def _eval_faq_overlap_driven(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    raw_ranges: dict[str, Any],
    reducer: str,
    empty_zero: float,
    filter_expr: Expr | None,
) -> np.ndarray | None:
    """Whole-array tier for an aggregate gated by a spatial OVERLAP join
    (CONFORMANCE_SPEC §5.5.6; the gate drives enumeration, §5.5.8).

    The candidate pairs are the only tuples the gate can admit, so the entries
    are built FROM them: each candidate fixes the two gated symbols, every other
    range symbol runs its full range, and the entries are sorted into the
    per-cell walk's order (output cell in C order, then :func:`_cartesian`
    order). Any further join gate and the ``filter`` are applied to the entries,
    in the per-cell walk's order (gates, then filter, then body); the body is
    evaluated over the survivors and each output cell's terms are folded by
    :func:`_segmented_fold`. The admitted terms and their order are exactly the
    per-cell walk's, so the answer is bit-for-bit its answer, at
    O(candidates × the ungated ranges) work; a cell no candidate reaches is the
    semiring identity (§5.5.6 identity fill).
    """
    tier = "overlap-driven"
    if ctx.recur is not None:
        return _decline(tier, "a recurrence sweep reads the array it builds")
    if _array_locals(ctx):
        return _decline(tier, "an enclosing tier bound an index symbol to an array")
    try:
        red_ranges_exp = _expand_reduce_ranges(resolved, reduce_syms)
        all_syms = out_syms + reduce_syms
        all_ranges = out_ranges_exp + red_ranges_exp
        sym_positions = {s: list(r) for s, r in zip(all_syms, all_ranges)}
        gates = _resolve_join(expr, raw_ranges, sym_positions, ctx)
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline(tier, f"join resolution raised {type(exc).__name__}: {exc}")
    ov = broad_phase.overlap_driver(gates)
    if ov is None:
        return _decline(tier, "no join clause resolved to an overlap gate")
    axis_of = {s: a for a, s in enumerate(all_syms)}
    if ov.sym_l not in axis_of or ov.sym_r not in axis_of:
        return _decline(tier, "an overlap symbol has no range axis")
    if any(len(set(r)) != len(r) for r in all_ranges):
        return _decline(tier, "a range repeats a value, so a candidate has no unique position")
    n_out = int(np.prod(out_shape, dtype=np.int64))
    if 0 in [len(r) for r in all_ranges]:
        return np.full(out_shape, empty_zero, dtype=float)

    # Candidate pairs -> axis indices of the two gated symbols.
    left_axis, right_axis = axis_of[ov.sym_l], axis_of[ov.sym_r]
    pairs = ov.candidates.pair_array()
    if left_axis == right_axis:
        pairs = pairs[pairs[:, 0] == pairs[:, 1]]
    fl, il = _value_positions(all_ranges[left_axis], pairs[:, 0])
    fr, ir = _value_positions(all_ranges[right_axis], pairs[:, 1])
    keep = fl & fr
    il, ir = il[keep], ir[keep]
    # Product with every other axis, then sort into the per-cell walk's order.
    ndim = len(all_syms)
    cols: list[np.ndarray] = [np.empty(0, dtype=np.int64)] * ndim
    other = [a for a in range(ndim) if a not in (left_axis, right_axis)]
    reps = int(np.prod([len(all_ranges[a]) for a in other], dtype=np.int64))
    if il.size * reps > _CONTRACTION_BOX_CAP:
        return _decline(
            tier,
            f"{il.size * reps} candidate entries, over the {_CONTRACTION_BOX_CAP}-entry "
            f"materialization cap",
        )
    cols[left_axis] = np.repeat(il, reps)
    if left_axis != right_axis:
        cols[right_axis] = np.repeat(ir, reps)
    if other:
        grid = np.indices([len(all_ranges[a]) for a in other]).reshape(len(other), reps)
        for k, a in enumerate(other):
            cols[a] = np.tile(grid[k], il.size)
    # The contracted range is expanded ascending; a reverse scan folds its
    # window from the high end (esm-spec §4.3.1), so that one axis sorts
    # descending.
    descending = _folds_descending(filter_expr, reduce_syms, out_syms)
    order = np.lexsort(
        tuple(
            -cols[a] if descending and a == len(out_syms) else cols[a]
            for a in reversed(range(ndim))
        )
    )
    cols = [c[order] for c in cols]
    broad_phase.ENUM_VISITS[0] += int(order.size)
    values = [np.asarray(all_ranges[a], dtype=np.int64)[cols[a]] for a in range(ndim)]

    # Every other gate, as a mask over the entries.
    admit = np.ones(order.size, dtype=bool)
    for g in gates:
        if g is ov:
            continue
        vl, vr = values[axis_of[g.sym_l]], values[axis_of[g.sym_r]]
        if g.candidates is not None:
            cand = g.candidates.pair_array()
            span = int(max(vr.max(initial=0), cand[:, 1].max(initial=0))) + 1
            admit &= np.isin(vl * span + vr, cand[:, 0] * span + cand[:, 1])
        else:
            rl = all_ranges[axis_of[g.sym_l]]
            rr_ = all_ranges[axis_of[g.sym_r]]
            code_l = np.array([g.codes_l[v] for v in rl], dtype=np.int64)
            code_r = np.array([g.codes_r[v] for v in rr_], dtype=np.int64)
            admit &= code_l[cols[axis_of[g.sym_l]]] == code_r[cols[axis_of[g.sym_r]]]
    values = [v[admit] for v in values]
    cols = [c[admit] for c in cols]
    bindings = dict(zip(all_syms, values))

    if filter_expr is not None:
        prev = dict(ctx.locals)
        try:
            for s, v in bindings.items():
                ctx.locals[s] = np.asarray(v, dtype=float)
            kept = np.asarray(_require_real(_compile_expr(filter_expr)(ctx), "aggregate filter"))
            kept = _entry_aligned_mask(kept, values[0].size)
        except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
            return _decline(
                tier,
                f"the filter does not evaluate over the flat entries: {type(exc).__name__}: {exc}",
            )
        finally:
            ctx.locals = prev
        bindings = {s: v[kept] for s, v in bindings.items()}
        cols = [c[kept] for c in cols]

    n_ent = cols[0].size
    vals = _eval_body_on_entries(expr.expr, ctx, bindings, n_ent, tier)
    if vals is None:
        return None
    if out_syms:
        row = np.ravel_multi_index(tuple(cols[: len(out_syms)]), out_shape)
    else:
        row = np.zeros(n_ent, dtype=np.int64)
    counts = np.bincount(row, minlength=n_out).astype(np.int64)
    return _segmented_fold(reducer, vals, counts, empty_zero).reshape(out_shape)


def _cartesian(lists: list[list[int]]) -> list[tuple[int, ...]]:
    if not lists:
        return [()]
    result: list[tuple[int, ...]] = [()]
    for lst in lists:
        result = [prev + (x,) for prev in result for x in lst]
    return result


def _zero_beats(low: Any, high: Any) -> Any:
    """``low`` is ``-0.0`` and ``high`` is ``+0.0``: equal, but ordered."""
    return (low == 0.0) & (high == 0.0) & np.signbit(low) & ~np.signbit(high)


def _reduce_step(op: str, acc: float | None, val: float) -> float:
    if op == "or":
        # bool_and_or ⊕ (logical OR over 0.0/1.0-valued terms, RFC §5.1).
        if acc is None:
            return 1.0 if val != 0.0 else 0.0
        return 1.0 if (acc != 0.0 or val != 0.0) else 0.0
    if acc is None:
        return val
    if op == "+":
        return acc + val
    if op == "*":
        return acc * val
    # max / min: a NaN term, wherever it is, makes the reduction NaN (esm-spec
    # §4.2); otherwise the accumulator is replaced by a term that beats it in
    # the IEEE 754-2019 order, where -0.0 is below +0.0.
    if op == "max":
        return val if (val > acc or val != val or _zero_beats(acc, val)) else acc
    if op == "min":
        return val if (val < acc or val != val or _zero_beats(val, acc)) else acc
    raise NumpyInterpreterError(f"Unsupported reduce: {op}")


def _reduce_step_box(op: str, acc: np.ndarray | None, val: np.ndarray) -> np.ndarray:
    """Array analog of :func:`_reduce_step`: one ⊕-fold step over whole
    output-box term slabs (the broadcast contraction path). Element-wise it
    performs the IDENTICAL operation chain as the scalar fold — ``max``/``min``
    keep its ``b if b beats a else a`` selection, a NaN term propagating, via
    ``np.where`` rather than ``np.maximum`` (which keeps the later of two equal
    zeros) — so each output cell's reduction is bit-for-bit the scalar path's."""
    if op == "or":
        if acc is None:
            return np.where(val != 0.0, 1.0, 0.0)
        return np.where((acc != 0.0) | (val != 0.0), 1.0, 0.0)
    if acc is None:
        return val
    if op == "+":
        return acc + val
    if op == "*":
        return acc * val
    if op == "max":
        return np.where((val > acc) | np.isnan(val) | _zero_beats(acc, val), val, acc)
    if op == "min":
        return np.where((val < acc) | np.isnan(val) | _zero_beats(val, acc), val, acc)
    raise NumpyInterpreterError(f"Unsupported reduce: {op}")


# ---------------------------------------------------------------------------
# M2 — value-equality joins (RFC semiring-faq-unified-ir §5.3) + filter
# predicates (§7.2). Resolved at build time into a gate over the contraction:
# an inner equi-join contributes a ⊗-product term only for index combinations
# whose key columns are equal on every listed pair, and a filter keeps only
# combinations for which its predicate holds. Unmatched / filtered-out
# combinations contribute nothing — i.e. the additive identity 0̄ once the
# whole reduction is empty (§5.1). Key matching follows the RFC Appendix A.6
# convention: bucket key values into one canonical sorted order (integers by
# value, strings by Unicode code point — §5.7 rule 1) and probe with
# ``np.searchsorted``. The dense output keeps declared index order, so a
# degenerate / positional join is byte-identical to the join-free node.
# ---------------------------------------------------------------------------


def _canonical_range_order(output_idx: Any, raw_ranges: dict[str, Any]) -> list[str]:
    """A node's CANONICAL RANGE ORDER (CONFORMANCE_SPEC §5.5.8).

    The ``output_idx`` symbols that are ranges, in the order ``output_idx``
    lists them, then the contracted symbols ascending by name.

    Not a new order — it is the enumeration order the expansion already walks,
    and the order §5.5.8's partner-restricted drive shape means by "the LATER of
    the two gated axes". Reusing it is what makes the default side assignment
    below a pure function of the document rather than of a dict iteration.
    """
    outs: list[str] = []
    for o in output_idx or []:
        if not isinstance(o, str):  # a literal singleton `1`
            continue
        if o in raw_ranges and o not in outs:
            outs.append(o)
    rest = sorted(s for s in raw_ranges if s not in outs)
    return outs + rest


def _join_sym_for_key(
    key: str,
    raw_ranges: dict[str, Any],
    sym_to_set: dict[str, str],
    pick: str = "left",
    order: list[str] | None = None,
    via: str = "binder",
) -> str:
    """Resolve a join-key name to the range symbol it denotes.

    A key is either a declared range symbol directly, or the name of an index
    set bound by a range symbol (``{"from": <name>}``) — the latter lets a
    clause name the dimension instead of the loop symbol. Naming nothing at all
    is a build-time error (RFC §5.3).

    ``pick`` settles the case an axis lookup cannot: an index set drawn by
    SEVERAL of this node's ranges, i.e. a relation joined to ITSELF
    (CONFORMANCE_SPEC §5.5.8 "Two ranges over one index set").

    * a range symbol name — the clause's own ``syms`` named this side's symbol,
      which must draw the key's axis;
    * ``"left"`` / ``"right"`` — the DEFAULT: the first / second candidate in
      canonical range order, defined only for TWO candidates. Three or more is
      an error naming them, because taking two of three would be a guess, and a
      guess here reads as a plausible number rather than as a failure.

    ``via`` says WHICH resolution step is asking, and only one of the two has a
    gap the default can fill:

    * ``"binder"`` — the key names an INDEX SET (§5.5.8 precedence step 1). An
      author who meant a particular side can already name the RANGE SYMBOL
      instead, which is what the historic diagnostic advises, so an ambiguous
      set stays an error and only an explicit ``syms`` resolves it.
    * ``"column_axis"`` — the symbol came from a DATA COLUMN's declared 1-D
      axis (step 2). Here there is nothing else the author can write: the pair
      holds column names and the axis is a property of the column, not of the
      clause. This is the self-join case, and the one the default exists for.
    """
    named = pick not in ("left", "right")
    if key in raw_ranges:
        # A key naming a range symbol OUTRIGHT is already unambiguous; ``syms``
        # may not contradict it.
        if named and pick != key:
            raise NumpyInterpreterError(
                f"join key {key!r} names a range symbol of this aggregate, but this "
                f"clause's 'syms' puts that side on {pick!r}; a key naming a range "
                f"symbol must name its own side's (CONFORMANCE_SPEC §5.5.8)"
            )
        return key
    ordered = order if order is not None else _canonical_range_order(None, raw_ranges)
    rank = {s: i for i, s in enumerate(ordered)}
    candidates = sorted(
        (s for s, setn in sym_to_set.items() if setn == key),
        key=lambda s: (rank.get(s, len(ordered)), s),
    )
    if named:
        if pick in candidates:
            return pick
        raise NumpyInterpreterError(
            f"this clause's 'syms' puts a side on range symbol {pick!r}, but the key "
            f"resolving through index set {key!r} is read at one of {candidates} — "
            f"{pick!r} does not draw that index set (CONFORMANCE_SPEC §5.5.8)"
        )
    if len(candidates) == 1:
        return candidates[0]
    if not candidates:
        raise NumpyInterpreterError(
            f"join key {key!r} is neither a declared range symbol nor an index "
            f"set bound by a range of this aggregate (RFC semiring-faq-unified-ir §5.3)"
        )
    if via == "binder":
        # A key that NAMES the index set can already say which side it means by
        # naming the range symbol instead, so the historic rejection stands.
        raise NumpyInterpreterError(
            f"join key {key!r} names an index set bound by multiple range symbols "
            f"{candidates}; reference the range symbol directly, or name this "
            f"clause's two sides with 'syms' (RFC §5.3 / CONFORMANCE_SPEC §5.5.8)"
        )
    if len(candidates) == 2:
        return candidates[1 if pick == "right" else 0]
    raise NumpyInterpreterError(
        f"index set {key!r} is drawn by {len(candidates)} range symbols of this "
        f"aggregate ({candidates}), so which one a key column over it is read at is "
        f"not determined; name the two sides explicitly with this clause's "
        f"'syms' (CONFORMANCE_SPEC §5.5.8 \"Two ranges over one index set\")"
    )


def _validated_key_member(m: Any, set_name: str) -> Any:
    """Validate one categorical member used as a join key (RFC §5.3 / §5.7).

    Keys must be exact-equality types: integer IDs or categorical members
    (strings). Floats are forbidden (equality is not portable across bindings),
    and a null member is a build-time error.
    """
    if m is None:
        raise NumpyInterpreterError(
            f"null member in join key index set {set_name!r}: emitting null into "
            f"a key column is a build-time error (RFC semiring-faq-unified-ir §5.3)"
        )
    if isinstance(m, bool):
        raise NumpyInterpreterError(
            f"boolean member {m!r} in join key index set {set_name!r} is not an "
            f"exact-equality key type (RFC §5.3)"
        )
    if isinstance(m, float):
        raise NumpyInterpreterError(
            f"floating-point member {m!r} in join key index set {set_name!r}: "
            f"float join keys are forbidden — equality is not portable across "
            f"bindings (RFC semiring-faq-unified-ir §5.3 / §5.7 rule 1)"
        )
    if not isinstance(m, (int, str)):
        raise NumpyInterpreterError(
            f"unsupported join key member type {type(m).__name__} in index set "
            f"{set_name!r}; keys must be integer IDs or categorical members "
            f"(RFC §5.3)"
        )
    return m


def _key_member_values(
    sym: str, raw_ranges: dict[str, Any], positions: list[int], ctx: EvalContext
) -> list[Any]:
    """Key-column values for ``sym`` at each 1-based ``positions`` entry.

    A categorical range yields its declared members (validated as exact-equality
    keys); an interval range or a dense integer tuple yields the integer index
    itself as the key (RFC §5.3).
    """
    spec = raw_ranges.get(sym)
    if isinstance(spec, dict) and "from" in spec:
        set_name = spec["from"]
        entry = ctx.index_sets.get(set_name) or {}
        kind = entry.get("kind")
        if kind == "categorical":
            members = entry.get("members") or []
            return [_validated_key_member(members[p - 1], set_name) for p in positions]
        if kind == "interval":
            return [int(p) for p in positions]
        if kind in ("ragged", "derived"):
            # Direct expression evaluation can also reach this resolver
            # without going through the document build's structural check.
            raise JoinKeyKindError(
                f"join_key_kind: join key at range {sym!r} over {kind} index set "
                f"{set_name!r} must use a declared data column (CONFORMANCE_SPEC §5.5.8)"
            )
        raise NumpyInterpreterError(
            f"join key index set {set_name!r} has kind {kind!r}; only 'interval' "
            f"(integer IDs) and 'categorical' keys can be equi-joined (RFC §5.3)"
        )
    # Dense integer tuple range — the integer index value is the key.
    return [int(p) for p in positions]


def _encode_join_keys(vals_a: list[Any], vals_b: list[Any]) -> tuple[list[int], list[int]]:
    """Bucket two key columns into one canonical order; return equal-iff-equal codes.

    Builds the sorted union of distinct key values (integers by value, strings by
    Unicode code point — RFC §5.7 rule 1) and probes each column into it with
    ``np.searchsorted`` (the bucket-and-probe equi-join of RFC Appendix A.6).
    Equal values receive equal codes; a value present on only one side simply
    never matches (inner join → 0̄). Mixing integer and string keys in one pair
    is a key-type error (they can never compare equal — §5.3).
    """
    a_str = any(isinstance(v, str) for v in vals_a)
    b_str = any(isinstance(v, str) for v in vals_b)
    if a_str != b_str:
        raise NumpyInterpreterError(
            "join pair couples incompatible key types (integer IDs vs categorical "
            "string members); both sides must be the same exact-equality type "
            "(RFC semiring-faq-unified-ir §5.3)"
        )
    # A computed key column (§5.5.8) may hold floats: they compare by binary64
    # `==`, so `+0` and `-0` share a code and a NaN gets a code of its own,
    # negative and distinct per side and position, that equals nothing.
    distinct = sorted({v for v in (*vals_a, *vals_b) if v == v})
    rank = {v: i for i, v in enumerate(distinct)}

    def codes(vals: list[Any], side: int) -> list[int]:
        return [rank[v] if v == v else -2 * k - side for k, v in enumerate(vals, 1)]

    return codes(vals_a, 0), codes(vals_b, 1)


@dataclass
class _JoinGate:
    """One RESOLVED join gate — §5.3 key equality or §5.5.6 spatial OVERLAP.

    Both flavours admit on a pair of range SYMBOLS; they differ only in what they
    consult. An equi-join gate compares bucket CODES (``codes_l``/``codes_r``,
    1-based position → code) at the two bound positions. An OVERLAP gate tests
    membership of the ``(pos_l, pos_r)`` pair in a broad-phase candidate index
    built ONCE per node from the const-array envelope factors — never per tuple,
    which is the whole point of the pushdown — and, unlike an equi-join, that
    index can also DRIVE the enumeration (:func:`broad_phase.overlap_drive_plan`).
    """

    sym_l: str
    sym_r: str
    codes_l: dict[int, int] | None = None
    codes_r: dict[int, int] | None = None
    candidates: broad_phase.OverlapIndex | None = None


def _same_binding(a: Any, b: Any) -> bool:
    """True when two registry entries are the SAME binding under two spellings.

    Object identity for arrays — a coupling ``variable_map`` surfaces ONE loader
    array under both its loader key and its model name by REFERENCE (see
    :func:`pushdown_rewrite._inject_pushdown_aliases`, which never copies), so
    ``is`` is exact and O(1). Deliberately NOT elementwise equality: two arrays
    that happen to hold the same numbers today are two independent bindings, and
    comparing their contents would make name resolution depend on data.

    For the non-array registries (a declared shape is a ``list`` of index-set
    names) plain equality is the right test: two spellings of one variable
    declare one shape.
    """
    if a is b:
        return True
    if isinstance(a, np.ndarray) or isinstance(b, np.ndarray):
        return False
    try:
        return bool(a == b)
    except Exception:  # noqa: BLE001 — an exotic value is simply not the same
        return False


def _scoped_array_name(name: str, registry: Any) -> str | None:
    """``name`` as it is keyed in a runtime registry, or ``None``.

    A ``join`` clause names its key columns / envelope factors with the name the
    AUTHOR wrote, while flattening prefixes every variable with its owning model
    (``px`` → ``ISRM.px``). Exact name wins; otherwise a dot-suffix match binds —
    the same reconciliation :func:`_resolve_join_key_column` applies to an ``on``
    key column (the intra-model-reference namespacing gap, RFC §5.3).

    SEVERAL suffix matches are not automatically an ambiguity, and treating them
    as one was a live defect. Two rules break the tie, in this order — the SAME
    two the value-invention front-door applies when it surfaces const arrays
    under their bare tails (``simulation_array._frontdoor_extents_and_members``),
    stated once here so the two sites cannot drift apart again:

      1. **Shallowest scope wins.** ``ISRM.src_W`` outranks
         ``ISRM.Sub.src_W`` — a name written inside a model means that model's
         variable, not a nested one that happens to share a tail.
      2. **One array under two names is one binding.** A coupling
         ``variable_map`` publishes a loader array under both the loader key and
         the consuming model's name (``ISRM_Grid.src_W`` and ``ISRM.src_W`` are
         one object, by reference). Before a document could declare its own
         ``select`` only the model name reached this registry, so every tail
         resolved by uniqueness and this case never arose; once it did, the
         plain-uniqueness rule reported a factor bound TWICE to the same array as
         "not bound at all" — the projection-pushdown rewrite's MIRROR arm keeps
         the document's own full-grid rect factors (``src_W``…), so this is the
         path every per-record binning aggregate takes.

    A genuine ambiguity — two DIFFERENT arrays at the same depth — still returns
    ``None`` and the caller still raises its named error.
    """
    if name in registry:
        return name
    cands = [k for k in registry if k.endswith("." + name)]
    if len(cands) <= 1:
        return cands[0] if cands else None
    mindepth = min(k.count(".") for k in cands)
    best = sorted(k for k in cands if k.count(".") == mindepth)
    if len(best) > 1 and all(_same_binding(registry[k], registry[best[0]]) for k in best):
        best = best[:1]
    return best[0] if len(best) == 1 else None


def _overlap_env_array(name: str, ctx: EvalContext) -> np.ndarray:
    """The const-array data backing one ``join.overlap`` envelope factor.

    §5.5.6 requires an overlap gate's ``src_env`` / ``tgt_env`` factors to be
    build-time const-array data by the time the broad phase runs, so this
    resolves them exactly the way the operator fast path resolves a per-cell
    gather (:func:`_gather_operator_factor`): a materialised build-time observed
    / geometry buffer, a loader-bound input array, or a state array. A missing
    factor is a hard, NAMED error — a gate that silently fell back to the full
    product would change the cost class without changing the answer, and so
    would hide the bug.
    """
    for registry, reader in (
        (ctx.derived_rings, lambda k: np.asarray(ctx.derived_rings[k], dtype=float)),
        (ctx.input_arrays, lambda k: np.asarray(ctx.input_arrays[k], dtype=float)),
        (ctx.state_layout, lambda k: np.asarray(_view_state_array(k, ctx), dtype=float)),
    ):
        key = _scoped_array_name(name, registry)
        if key is not None:
            return reader(key)
    raise NumpyInterpreterError(
        f"join 'overlap' envelope factor {name!r} is not bound as build-time "
        f"const-array data; §5.5.6 requires every envelope factor to be "
        f"materialised before the broad phase runs"
    )


def _overlap_env_sym(
    env_names: Sequence[str],
    sym_to_set: dict[str, str],
    ctx: EvalContext,
    order: list[str],
    *,
    right: bool = False,
) -> str:
    """The range symbol an overlap gate's envelope side binds (§5.5.6).

    Every factor must declare the same first index-set axis. For a ring
    factor this is the position axis, just as it is for a rank-one column.
    The FAQ's output indices determine the enumeration orientation.
    """
    if len(env_names) not in (1, 2, 4):
        raise NumpyInterpreterError("overlap side requires one, two, or four envelope factors")
    axis = None
    for name in env_names:
        key = _scoped_array_name(name, ctx.var_index_sets)
        if key is None:
            raise NumpyInterpreterError(f"overlap factor {name!r} has no declared position axis")
        declared = ctx.var_index_sets[key]
        if axis is None:
            axis = declared
        elif axis != declared:
            raise NumpyInterpreterError(
                f"overlap factor {name!r} starts on {declared!r}, expected {axis!r}"
            )
    candidates = [symbol for symbol in order if sym_to_set.get(symbol) == axis]
    if not candidates:
        raise NumpyInterpreterError(f"no overlap range draws from position axis {axis!r}")
    if len(candidates) > 2:
        raise NumpyInterpreterError(
            f"overlap position axis {axis!r} has ambiguous ranges {candidates}"
        )
    return candidates[-1] if right else candidates[0]


def _overlap_spec(clause: Any) -> dict | None:
    """The ``overlap`` payload of a join clause, or ``None`` for an ``on`` clause.

    A clause is one or the other (esm-schema.json pins this with a ``oneOf``); a
    clause carrying BOTH is a malformed gate and is rejected rather than silently
    resolved by precedence.
    """
    if not isinstance(clause, dict):
        return None
    ov = clause.get("overlap")
    if ov is None:
        return None
    if clause.get("on") is not None:
        raise NumpyInterpreterError(
            "a join clause is either an 'on' equi-join or an 'overlap' spatial "
            "gate, not both (CONFORMANCE_SPEC §5.5.6)"
        )
    if not isinstance(ov, dict):
        raise NumpyInterpreterError(f"join 'overlap' must be an object; got {type(ov).__name__}")
    return ov


def _resolve_overlap_join(
    ov: dict[str, Any],
    sym_to_set: dict[str, str],
    ctx: EvalContext,
    order: list[str],
) -> _JoinGate:
    try:
        eps = float(ov.get("eps", 0.0))
        if not np.isfinite(eps) or eps < 0.0:
            raise NumpyInterpreterError(f"overlap eps must be finite and nonnegative, got {eps}")
        src_env = list(ov.get("src_env") or [])
        tgt_env = list(ov.get("tgt_env") or [])
        sym_l = _overlap_env_sym(src_env, sym_to_set, ctx, order)
        sym_r = _overlap_env_sym(tgt_env, sym_to_set, ctx, order, right=True)
        candidates = broad_phase.overlap_candidate_index(
            broad_phase.envelope_vectors_from_cols(
                src_env, [_overlap_env_array(name, ctx) for name in src_env]
            ),
            broad_phase.envelope_vectors_from_cols(
                tgt_env, [_overlap_env_array(name, ctx) for name in tgt_env]
            ),
            eps=eps,
        )
    except (NumpyInterpreterError, broad_phase.BroadPhaseError, ValueError) as exc:
        raise NumpyInterpreterError(f"E_TREEWALK_JOIN_OVERLAP: {exc}") from exc
    return _JoinGate(sym_l, sym_r, candidates=candidates)


def _resolve_join(
    expr: ExprNode,
    raw_ranges: dict[str, Any],
    sym_positions: dict[str, list[int]],
    ctx: EvalContext,
) -> list[_JoinGate]:
    """Resolve every join clause into a :class:`_JoinGate` (RFC §5.3 / §5.5.6).

    An ``on`` clause yields one gate per key pair, carrying bucket ``codes``
    keyed by 1-based position; a contraction tuple contributes a ⊗-term iff
    ``codes_l[posL] == codes_r[posR]``. An ``overlap`` clause yields ONE gate
    carrying the broad-phase candidate index, built once here from the
    const-array envelope factors; a tuple contributes iff ``(posL, posR)`` is a
    candidate. All clauses are ANDed (multiple clauses compose).
    """
    clauses = getattr(expr, "join", None) or []
    sym_to_set = {
        s: spec["from"]
        for s, spec in raw_ranges.items()
        if isinstance(spec, dict) and "from" in spec
    }
    # The node's canonical range order, which is what orders the candidates of
    # an index set drawn by SEVERAL ranges (§5.5.8 "Two ranges over one index
    # set").
    order = _canonical_range_order(getattr(expr, "output_idx", None), raw_ranges)
    gates: list[_JoinGate] = []
    for clause in clauses:
        ov = _overlap_spec(clause)
        if ov is not None:
            gates.append(_resolve_overlap_join(ov, sym_to_set, ctx, order))
            continue
        on = (clause or {}).get("on") or []
        if not on:
            raise NumpyInterpreterError(
                "join clause requires at least one key-column pair in 'on' "
                "(RFC semiring-faq-unified-ir §5.3)"
            )
        # A clause's `syms` names the two range symbols its pairs are read at
        # (§5.5.8) — the self-join disambiguation. Without it the DEFAULT side
        # assignment applies, which is inert unless one index set is drawn by
        # several of the node's ranges.
        csyms = (clause or {}).get("syms")
        if csyms is not None:
            if not (isinstance(csyms, (list, tuple)) and len(csyms) == 2):
                raise NumpyInterpreterError(
                    f"join 'syms' must be a 2-element [left, right] pair of range "
                    f"symbols; got {csyms!r} (CONFORMANCE_SPEC §5.5.8)"
                )
            for cs in csyms:
                if cs not in raw_ranges:
                    raise NumpyInterpreterError(
                        f"join 'syms' names {cs!r}, which is not a range symbol of "
                        f"this aggregate ({sorted(raw_ranges)}); both entries must "
                        f"name one of its 'ranges' (CONFORMANCE_SPEC §5.5.8)"
                    )
        pick_l = "left" if csyms is None else str(csyms[0])
        pick_r = "right" if csyms is None else str(csyms[1])
        for pair in on:
            if not (isinstance(pair, (list, tuple)) and len(pair) == 2):
                raise NumpyInterpreterError(
                    f"join 'on' entry {pair!r} must be a [left, right] key-column pair (RFC §5.3)"
                )
            sym_l, vals_l = _resolve_join_key_column(
                pair[0], raw_ranges, sym_to_set, sym_positions, ctx, pick_l, order
            )
            sym_r, vals_r = _resolve_join_key_column(
                pair[1], raw_ranges, sym_to_set, sym_positions, ctx, pick_r, order
            )
            codes_l, codes_r = _encode_join_keys(vals_l, vals_r)
            gates.append(
                _JoinGate(
                    sym_l,
                    sym_r,
                    dict(zip(sym_positions[sym_l], codes_l)),
                    dict(zip(sym_positions[sym_r], codes_r)),
                )
            )
    return gates


def _resolve_join_key_column(
    key: str,
    raw_ranges: dict[str, Any],
    sym_to_set: dict[str, str],
    sym_positions: dict[str, list[int]],
    ctx: EvalContext,
    pick: str = "left",
    order: list[str] | None = None,
) -> tuple[str, list[Any]]:
    """Resolve one join key column to ``(range_symbol, key_values)`` (RFC §5.3).

    Two key kinds are supported, in the CONFORMANCE_SPEC §5.5.8 precedence
    order ("binders shadow declarations" — the same order §5.5.6 fixes for
    namespacing):

    * A **range symbol / index set** — the categorical / interval key column,
      resolved via :func:`_join_sym_for_key` / :func:`_key_member_values`.
    * A **data column** (§5.5.8): a declared 1-D variable whose shape index set
      names one of this node's ranges, whose materialised values ARE the key
      values. This is how a relational port (EPA MOVES/NONROAD) spells every
      join — one table's ``sourceTypeID`` column against another's.
    """
    # BINDERS FIRST (§5.5.8 / §5.5.6): a key naming one of this node's own range
    # symbols, or the index set one of them draws {from}, is the iterated-index
    # spelling and takes precedence over any same-named declared variable.
    if key in raw_ranges or key in set(sym_to_set.values()):
        sym = _join_sym_for_key(key, raw_ranges, sym_to_set, pick, order)
        if sym not in sym_positions:
            raise NumpyInterpreterError(
                f"join key symbol {sym!r} is not an output or contracted range of "
                f"this aggregate (RFC §5.3)"
            )
        return sym, _key_member_values(sym, raw_ranges, sym_positions[sym], ctx)

    # Otherwise a DATA COLUMN (§5.5.8): a declared 1-D variable over one of this
    # node's ranges. Its declared shape's index set names the range (the same
    # first-axis rule :func:`_overlap_env_sym` applies to an envelope factor),
    # and its materialised array supplies the key values.
    set_key = _scoped_array_name(key, ctx.var_index_sets)
    if set_key is not None:
        sym = _join_sym_for_key(
            ctx.var_index_sets[set_key], raw_ranges, sym_to_set, pick, order, "column_axis"
        )
        if sym not in sym_positions:
            raise NumpyInterpreterError(
                f"join key column {key!r} resolves to range symbol {sym!r}, which is "
                f"not an output or contracted range of this aggregate (§5.5.8)"
            )
        col = np.asarray(_overlap_env_array(key, ctx), dtype=float).reshape(-1)
        # A COMPUTED column (an observed the document's own arithmetic defines,
        # not a `const` literal) keys by exact binary64 equality whatever its
        # values (§5.5.8). A DECLARED one -- loader, parameter or caller data, or
        # a `const`-defined unknown -- is admissible only where every value is
        # finite and exactly integral, and is then an integer ID column.
        ring = _scoped_array_name(key, ctx.derived_rings)
        computed = ring is not None and ring not in ctx.const_array_names
        vals: list[Any] = []
        for p in sym_positions[sym]:
            v = float(col[p - 1])
            if computed:
                vals.append(v)
                continue
            if not np.isfinite(v) or v != round(v):
                raise FloatJoinKeyError(
                    f"float_join_key: join key column {key!r} holds the value {v} at "
                    f"position {p}, which is not a finite integer; a declared key "
                    f"column must be integer IDs (CONFORMANCE_SPEC §5.5.8 / §5.5.1 rule 1)"
                )
            vals.append(int(round(v)))
        return sym, vals

    # Neither: let the existing resolver raise its named diagnostic.
    sym = _join_sym_for_key(key, raw_ranges, sym_to_set, pick, order)
    if sym not in sym_positions:
        raise NumpyInterpreterError(
            f"join key symbol {sym!r} is not an output or contracted range of "
            f"this aggregate (RFC §5.3)"
        )
    return sym, _key_member_values(sym, raw_ranges, sym_positions[sym], ctx)


def _join_admits(gates: list[_JoinGate], binding: dict[str, int]) -> bool:
    """True iff every gate admits ``binding`` — an equi-join gate's two key
    columns are equal (§5.3), an OVERLAP gate's two range positions are a
    broad-phase candidate pair (§5.5.6)."""
    for g in gates:
        if g.candidates is None:
            if g.codes_l[binding[g.sym_l]] != g.codes_r[binding[g.sym_r]]:
                return False
        elif (int(binding[g.sym_l]), int(binding[g.sym_r])) not in g.candidates:
            return False
    return True


def _filter_admits(filter_expr: Expr, ctx: EvalContext) -> bool:
    """Evaluate a scalar boolean filter predicate for the current binding."""
    val = np.asarray(_require_real(eval_expr(filter_expr, ctx), "aggregate filter"))
    if val.size != 1:
        raise NumpyInterpreterError(
            "aggregate 'filter' predicate must evaluate to a scalar for each "
            "index combination (RFC semiring-faq-unified-ir §5.3)"
        )
    return bool(val.reshape(-1)[0])


#: ⊕ operators this vectorized reduction path can fold, and the numpy ufunc whose
#: ``.reduce`` carries the contraction. Every entry's semiring identity 0̄
#: (``empty_zero``) doubles as the ufunc ``initial`` AND the value a filtered-out
#: term is masked to — so a masked term is a genuine no-op under ⊕ (RFC §5.1),
#: giving an empty admitted set the identity exactly as the scalar path does.
_REDUCE_UFUNCS: dict[str, Any] = {
    "+": np.add,
    "*": np.multiply,
    "max": np.maximum,
    "min": np.minimum,
}


def _gather_faq_factor(
    var: str, syms: list[str], ctx: EvalContext, sym_0based: dict[str, list[int]]
) -> np.ndarray | None:
    """Slice a plain gather along each of its named FAQ axes."""
    if len(set(syms)) != len(syms) or _const_gather_name(var, ctx) is not None:
        return None
    if var in sym_0based or var in ctx.locals:
        return None
    arr = _resolve_symbol(var, ctx)
    if not isinstance(arr, np.ndarray) or arr.ndim != len(syms):
        return None
    cols = [np.asarray(sym_0based[s], dtype=int) for s in syms]
    for values, n in zip([sym_0based[s] for s in syms], arr.shape):
        # A range is monotonic, so its two ends decide whether it leaves the axis.
        if values and not (0 <= values[0] < n and 0 <= values[-1] < n):
            beyond = [(z < 0) | (z >= n) for z, n in zip(cols, arr.shape)]
            cells = [np.where(o, 0, z) for z, o in zip(cols, beyond)]
            outside = functools.reduce(np.logical_or.outer, beyond)
            return _gather_or_zero(arr, np.ix_(*cells), outside)
    sl = arr[cols[0]] if len(cols) == 1 else arr[np.ix_(*cols)]
    return np.asarray(sl, dtype=float)


def _eval_faq_operator_cached(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    raw_ranges: dict[str, Any],
    reducer: str,
    empty_zero: float,
    filter_expr: Expr | None,
) -> np.ndarray | None:
    """Cache the written invariant prefix of a join-gated product.

    The cached weight is the left fold of the invariant gathers. The final
    factor is gathered afresh from the varying field. Keep the join mask
    separate so excluded tuples never enter the reduction.
    """
    op_cache = ctx.op_cache
    if op_cache is None or not ctx.invariant_names:
        return _decline(
            "operator-cache", "operator caching is off, or nothing is known loader-invariant"
        )
    if reducer != "+" or filter_expr is not None or not reduce_syms:
        return _decline(
            "operator-cache", "⊕ is not '+', or the node carries a filter, or it does not contract"
        )

    box_syms = out_syms + reduce_syms
    factors = _ordered_product_gathers(expr.expr, frozenset(box_syms))
    if (
        factors is None
        or len(factors) < 2
        or factors[-1][0] in ctx.invariant_names
        or any(var not in ctx.invariant_names for var, _ in factors[:-1])
    ):
        return _decline(
            "operator-cache",
            "the product must have an invariant prefix and one final varying gather",
        )

    box_ranges = out_ranges_exp + _expand_reduce_ranges(resolved, reduce_syms)
    box_shape = tuple(len(r) for r in box_ranges)
    if 0 in box_shape:
        return np.full(out_shape, empty_zero, dtype=float)
    sym_0based = {s: [v - 1 for v in r] for s, r in zip(box_syms, box_ranges)}

    node_id = id(expr)
    try:
        var, syms = factors[-1]
        varying = _gather_faq_factor(var, syms, ctx, sym_0based)
        if varying is None:
            return _decline("operator-cache", f"the varying factor {var!r} is not a plain gather")
        cached = op_cache.get(node_id)
        if cached is None or cached[0] != box_ranges:
            invariant = []
            for var, indices in factors[:-1]:
                arr = _gather_faq_factor(var, indices, ctx, sym_0based)
                if arr is None:
                    return _decline(
                        "operator-cache", f"the invariant factor {var!r} is not a plain gather"
                    )
                invariant.append(_align_faq_factor(arr, indices, box_syms))
            with np.errstate(over="ignore", invalid="ignore"):
                weight = _apply_mul(invariant)
            op_cache[node_id] = (box_ranges, weight)
        else:
            _, weight = cached

        gates = _resolve_join(expr, raw_ranges, dict(zip(box_syms, box_ranges)), ctx)
        mask = _join_admits_mask(gates, box_syms, box_ranges, box_shape)
        if mask is None:
            return _decline("operator-cache", "the join does not code to a dense combined-box mask")
        admitted = np.broadcast_to(mask, box_shape).reshape(math.prod(out_shape), -1)
        with np.errstate(over="ignore", invalid="ignore"):
            term = weight * _align_faq_factor(varying, syms, box_syms)
            rows = np.broadcast_to(term, box_shape).reshape(admitted.shape)
            out = _fold_admitted_rows(reducer, rows, admitted, empty_zero)
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline(
            "operator-cache", f"the cached contraction raised {type(exc).__name__}: {exc}"
        )
    return out.reshape(out_shape)


def _eval_faq_reduce_vectorized(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    reducer: str,
    empty_zero: float,
    filter_expr: Expr | None,
    raw_ranges: dict[str, Any] | None = None,
) -> np.ndarray | None:
    """Vectorized fast path for a (possibly join- and/or filter-gated) reducing
    aggregate.

    The general counterpart of :func:`_materialize_map` (which only handles the
    non-reducing pure map): bind EVERY index symbol — output AND contracted — to
    its 1-based ``arange`` reshaped to broadcast on its own axis of the combined
    ``[out… , reduce…]`` box, evaluate the body ONCE over that whole box (so each
    ``index(var, i, j, …)`` factor becomes one vectorized gather via
    :func:`_eval_index`, resolving state / params / loader ``input_arrays`` /
    materialized ``derived_rings`` alike), then ⊕-reduce over the trailing
    contracted axes.

    Both gates collapse to a dense boolean mask over the SAME combined box, so a
    non-admitted cell is set to the semiring identity 0̄ (``empty_zero``) — a
    no-op under ⊕, identical to the scalar path skipping it (RFC
    semiring-faq-unified-ir §5.3 / §7.2):

    * a ``filter`` predicate is evaluated over the box to a boolean mask;
    * an equi-``join`` resolves to key-column codes (:func:`_resolve_join`) whose
      admitted tuples are the dense :func:`_join_admits_mask` over the combined
      box — the vectorized form of the per-cell :func:`_join_admits` gate. Every
      join key symbol (output OR contracted) is an axis of the box, so the mask
      that the scalar loop walks tuple-by-tuple is built in one broadcast compare.

    This is what lets the conservative-regrid APPLY reductions — the row-sums
    ``A_j[j] = Σ_{i:bin(i)=bin(j)} A_ij`` and the weighted regrids
    ``field_tgt[j] = Σ_i A_ij·field_i / A_j`` gated by a broad-phase bin
    equi-join — evaluate as a handful of numpy ops over the already-materialized
    ``A_ij`` matrix instead of a Python loop over every (source, target) pair (the
    dense ``_eval_faq_scalar`` → ``_reduce_over_gated`` walk).

    Per-cell values are computed by the SAME gather the scalar path uses, and the
    admitted terms of each output cell are folded left to right in the per-cell
    walk's order (descending for a reverse scan window, esm-spec §4.3.1), so the
    answer is the scalar path's bit for bit.
    Returns ``None`` — caller falls back to the scalar loop — for an unsupported
    ⊕, an empty index box, a join whose keys are not all box axes, or any body /
    filter that does not evaluate + broadcast cleanly over the box (e.g. a ragged
    bound or a non-array gather). ⊗ is folded by the body evaluation itself, so
    the semiring's ⊗ need not be ×.
    """
    if reducer not in _REDUCE_UFUNCS and reducer != "or":
        return _decline("gated-reduce", f"⊕ {reducer!r} has no numpy ufunc")
    if not reduce_syms:
        return _decline(
            "gated-reduce",
            "the node does not contract; the gated pure-map tier handles it",
        )

    red_ranges_exp = _expand_reduce_ranges(resolved, reduce_syms)
    all_syms = list(out_syms) + list(reduce_syms)
    all_ranges_exp = list(out_ranges_exp) + red_ranges_exp
    ndim = len(all_syms)
    if ndim == 0:
        return _decline("gated-reduce", "the node has no index symbols at all")
    combined_shape = tuple(list(out_shape) + [len(r) for r in red_ranges_exp])
    if 0 in out_shape:
        # No output cells — nothing to compute; the scalar path returns the same
        # empty array. Cheap to hand back so the reduce logic below stays simple.
        return np.zeros(out_shape, dtype=float)

    got = _gated_box_term(
        expr, ctx, all_syms, all_ranges_exp, combined_shape, raw_ranges, filter_expr, "gated-reduce"
    )
    if got is None:
        return None
    term, admit = got
    # Each output cell's admitted terms, in the per-cell walk's order: the
    # contracted axes trail the box, so a row of the 2-D view runs them in
    # `_cartesian` order (last symbol fastest), reversed for a reverse scan
    # window (esm-spec §4.3.1). They are folded left to right by
    # `_fold_admitted_rows` — never by a pairwise `ufunc.reduce` — so the answer
    # is the per-cell walk's bit for bit, forward or reverse.
    n_out = int(np.prod(out_shape, dtype=np.int64))
    term2d = np.broadcast_to(term, combined_shape).reshape(n_out, -1)
    admit2d = (
        np.ones(term2d.shape, dtype=bool)
        if admit is None
        else np.broadcast_to(admit, combined_shape).reshape(n_out, -1)
    )
    if _folds_descending(filter_expr, reduce_syms, out_syms):
        term2d = term2d[:, ::-1]
        admit2d = admit2d[:, ::-1]
    with np.errstate(over="ignore", invalid="ignore"):
        out = _fold_admitted_rows(reducer, term2d, admit2d, empty_zero)
    return out.reshape(out_shape)


def _enclosing_array_refs(
    expr: ExprNode, ctx: EvalContext, raw_ranges: dict[str, Any]
) -> dict[str, np.ndarray]:
    """The enclosing index symbols this node reads that an enclosing whole-box
    tier has bound to an array (not shadowed by one of the node's own ranges)."""
    refs: dict[str, np.ndarray] = {}
    for name, val in ctx.locals.items():
        if name in raw_ranges or not (isinstance(val, np.ndarray) and val.ndim > 0):
            continue
        if _expr_mentions(expr, name):
            refs[name] = val
    return refs


def _eval_faq_reduce_nested(
    expr: ExprNode,
    ctx: EvalContext,
    outer: dict[str, np.ndarray],
    out_syms: list[str],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    raw_ranges: dict[str, Any],
    reducer: str,
    empty_zero: float,
    filter_expr: Expr | None,
) -> np.ndarray | None:
    """A rank-0 reduction nested in an enclosing whole-box evaluation, whose body
    or filter reads the enclosing index symbols (``W[i] = Σ_{j ≥ i} g[j]``).

    The enclosing box goes in FRONT: each enclosing symbol keeps its array over
    the enclosing box ``S`` and gains trailing unit axes, this node's contracted
    symbols are bound on axes after ``S``, and the body, filter and join mask
    evaluate once over ``S × reduce``. Each enclosing cell's admitted terms are
    then folded left to right in :func:`_cartesian` order by
    :func:`_fold_admitted_rows` — the per-cell walk's fold, at that cell's binding
    of the enclosing symbols. The window is fixed per enclosing cell, so it
    folds ascending whatever its comparison (esm-spec §4.3.1): a nested node
    has no output index to scan. The result has shape ``S``, which the
    enclosing tier broadcasts like any other body value.

    Declines for a node with output indices of its own, an unsupported ⊕, or a
    body / filter / join that does not evaluate over the stacked box.
    """
    tier = "nested-reduce"
    if out_syms or not reduce_syms:
        return _decline(tier, "the node has output indices of its own, or does not contract")
    if reducer not in _REDUCE_UFUNCS and reducer != "or":
        return _decline(tier, f"⊕ {reducer!r} has no numpy ufunc")
    try:
        red_ranges = _expand_reduce_ranges(resolved, reduce_syms)
        lead = np.broadcast_shapes(*(v.shape for v in outer.values()))
    except (NumpyInterpreterError, ValueError, TypeError, KeyError) as exc:
        return _decline(tier, f"the boxes do not line up: {type(exc).__name__}: {exc}")
    k, m = len(lead), len(reduce_syms)
    red_shape = tuple(len(r) for r in red_ranges)
    full = tuple(lead) + red_shape
    n_rows = int(np.prod(lead, dtype=np.int64))
    if 0 in red_shape:
        return np.full(lead, empty_zero, dtype=float)
    if n_rows * int(np.prod(red_shape, dtype=np.int64)) > _CONTRACTION_BOX_CAP:
        return _decline(tier, "the stacked box is over the materialization cap")
    join_mask = None
    if getattr(expr, "join", None):
        try:
            sym_positions = {s: list(r) for s, r in zip(reduce_syms, red_ranges)}
            gates = _resolve_join(expr, raw_ranges, sym_positions, ctx)
            join_mask = _join_admits_mask(gates, reduce_syms, red_ranges, red_shape)
        except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
            return _decline(tier, f"join resolution raised {type(exc).__name__}: {exc}")
        if join_mask is None:
            return _decline(tier, "a join key is not one of the node's contracted axes")
    prev = dict(ctx.locals)
    try:
        for name, val in outer.items():
            padded = val.reshape((1,) * (k - val.ndim) + val.shape + (1,) * m)
            ctx.locals[name] = np.asarray(padded, dtype=float)
        for axis, (s, r) in enumerate(zip(reduce_syms, red_ranges)):
            shp = [1] * (k + m)
            shp[k + axis] = len(r)
            ctx.locals[s] = np.asarray(r, dtype=float).reshape(shp)
        with np.errstate(divide="ignore", invalid="ignore", over="ignore"):
            term = np.broadcast_to(
                np.asarray(_require_real(_compile_expr(expr.expr)(ctx), "aggregate body"), float),
                full,
            )
            admit = np.ones(full, dtype=bool)
            if filter_expr is not None:
                keep = _box_aligned_mask(np.asarray(_compile_expr(filter_expr)(ctx)), len(full))
                admit = admit & np.broadcast_to(keep, full)
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline(
            tier,
            f"the body or the filter does not evaluate over the stacked box: "
            f"{type(exc).__name__}: {exc}",
        )
    finally:
        ctx.locals = prev
    if join_mask is not None:
        admit = admit & join_mask.reshape((1,) * k + red_shape)
    term2d = term.reshape(n_rows, -1)
    admit2d = admit.reshape(n_rows, -1)
    with np.errstate(over="ignore", invalid="ignore"):
        out = _fold_admitted_rows(reducer, term2d, admit2d, empty_zero)
    return out.reshape(lead)


def _box_aligned_mask(keep: np.ndarray, ndim: int) -> np.ndarray:
    """A whole-box ``filter`` value as a boolean mask, or ``ValueError``.

    Every index symbol of a whole-box tier is bound to a range reshaped onto its
    OWN axis of the ``ndim``-D box, so a filter written over the node's symbols
    evaluates to a 0-D or a full-rank array. Any other rank is an array whose
    axes no symbol names — a variable read by bare name — and numpy broadcasting
    would align it with the box's LAST axes, a different symbol whenever two
    extents coincide (issue #441). The caller declines on ``ValueError`` and the
    scalar path refuses the non-scalar predicate. A declared-shape variable read
    that way is refused before any build (``faq_bare_array_operand``); this
    covers an array whose shape no declaration states."""
    if keep.ndim not in (0, ndim):
        raise ValueError(
            f"the filter evaluated to a rank-{keep.ndim} array over a {ndim}-D box; "
            "its axes are not the node's symbols"
        )
    return keep.astype(bool)


def _entry_aligned_mask(keep: np.ndarray, n: int) -> np.ndarray:
    """A flat-entry ``filter`` value as a boolean mask over ``n`` entries, or
    ``ValueError``.

    The flat-entry tiers bind every index symbol to an ``n``-entry vector, so a
    filter written over the node's symbols evaluates to a 0-D value or to
    exactly ``n`` entries. Anything else is an array whose axes no symbol names,
    and broadcasting would stretch or align it by accident, so the caller
    declines (see :func:`_box_aligned_mask`)."""
    keep = _box_aligned_mask(keep, 1)
    if keep.ndim == 1 and keep.shape[0] != n:
        raise ValueError(
            f"the filter evaluated to {keep.shape[0]} values over {n} entries; "
            "its axis is not the node's symbols"
        )
    return np.broadcast_to(keep, (n,))


def _gated_box_term(
    expr: ExprNode,
    ctx: EvalContext,
    all_syms: list[str],
    all_ranges_exp: list[list[int]],
    combined_shape: tuple[int, ...],
    raw_ranges: dict[str, Any] | None,
    filter_expr: Expr | None,
    tier: str,
) -> tuple[np.ndarray, np.ndarray | None] | None:
    """``(body over the whole box, the gates' dense admit mask)``, or ``None``.

    The half the two gated whole-box tiers share: resolve the equi-``join``
    (RFC semiring-faq-unified-ir §5.3) and the ``filter`` predicate (§7.2) to one
    dense boolean mask over ``combined_shape``, and evaluate the body once over
    the same box. What each caller then DOES with a non-admitted cell differs —
    a reduction sets it to the semiring identity so it is a no-op under ⊕, a
    pure map's cell simply IS the identity — so the mask comes back separate
    rather than already applied.

    The join is resolved BEFORE the index box is bound: key coding reads only the
    ctx registries and the declared ranges, not the broadcast bindings.

    Declines (``None``, recording ``tier``) for a join key that is not an axis of
    the box, an overlap candidate set (which must DRIVE enumeration rather than
    mask it, §5.5.6), or a body or filter that does not evaluate and broadcast
    over the box. The caller then falls back to the scalar path, which
    re-resolves and raises the authoritative error.
    """
    join_mask: np.ndarray | None = None
    if getattr(expr, "join", None):
        if raw_ranges is None:
            return _decline(tier, "a join is present but the caller passed no raw ranges")
        try:
            sym_positions = {s: list(r) for s, r in zip(all_syms, all_ranges_exp)}
            gates = _resolve_join(expr, raw_ranges, sym_positions, ctx)
            join_mask = _join_admits_mask(gates, all_syms, all_ranges_exp, combined_shape)
        except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
            return _decline(tier, f"join resolution raised {type(exc).__name__}: {exc}")
        if join_mask is None:
            return _decline(
                tier,
                "a join key is not an axis of the box, or the gate carries an overlap "
                "candidate set",
            )

    try:
        with _bound_index_box(ctx, all_syms, all_ranges_exp):
            # A non-admitted term divides by A_j=0 in the regrid body; that value
            # is discarded by the mask, so silence the transient divide/invalid
            # warnings.
            with np.errstate(divide="ignore", invalid="ignore"):
                term = np.asarray(
                    _require_real(_compile_expr(expr.expr)(ctx), "aggregate body"),
                    dtype=float,
                )
                term = np.broadcast_to(term, combined_shape)
                admit = join_mask
                if filter_expr is not None:
                    keep = _box_aligned_mask(
                        np.asarray(_compile_expr(filter_expr)(ctx)), len(combined_shape)
                    )
                    keep = np.broadcast_to(keep, combined_shape)
                    admit = keep if admit is None else (admit & keep)
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline(
            tier,
            f"the body or the filter does not evaluate and broadcast over the box: "
            f"{type(exc).__name__}: {exc}",
        )
    return term, admit


def _eval_faq_gated_map(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    raw_ranges: dict[str, Any] | None,
    empty_zero: float,
    reducer: str,
    filter_expr: Expr | None,
) -> np.ndarray | None:
    """Whole-box fast path for a join- and/or filter-gated PURE MAP.

    The gated counterpart of :func:`_materialize_map`, and the tier that closes
    the one structural hole the compiler census found: every other gated tier
    needs a contraction (:func:`_eval_faq_prefix_scan`,
    :func:`_eval_faq_operator_cached` and
    :func:`_eval_faq_reduce_vectorized` all require one), so before this a node
    whose output indices are its ONLY ranges walked per cell by construction —
    the conservative-regrid narrow phase ``W_ij``, among others.

    With no contracted range each output cell reduces over exactly ONE candidate
    term, so the scalar path's answer (:func:`_reduce_over_gated` with a
    one-element product) is: the body where the gates admit the cell, and the
    semiring identity 0̄ where they do not. That makes the whole node one
    masked box evaluation, and it is bit-for-bit the scalar path's — no ⊕-fold
    happens at all, so unlike a contraction there is not even a summation order
    to preserve. It is therefore valid for EVERY semiring, not only the ones
    with a numpy ufunc; the one ⊕ that is not a no-op over a single term is
    ``bool_and_or``, whose first fold step normalizes a term to 0.0/1.0
    (:func:`_reduce_step`), and that is reproduced here.

    Returns ``None`` — caller falls back to the exact scalar path — for anything
    :func:`_gated_box_term` declines.
    """
    if reduce_syms:
        return _decline("gated-map", "the node contracts; the gated reduce tier handles it")
    if not out_syms or not out_shape:
        return _decline("gated-map", "the node has no output symbols, or an empty output box")
    if 0 in out_shape:
        return np.zeros(out_shape, dtype=float)

    got = _gated_box_term(
        expr, ctx, out_syms, out_ranges_exp, out_shape, raw_ranges, filter_expr, "gated-map"
    )
    if got is None:
        return None
    term, admit = got
    if reducer == "or":
        # ⊕ = bool_and_or: the scalar fold's FIRST step is `1.0 if val != 0.0
        # else 0.0`, not `val`, so a single admitted term is normalized rather
        # than passed through. Every other ⊕ opens with `return val`.
        term = np.where(term != 0.0, 1.0, 0.0)
    if admit is None:
        # Only reachable with an empty `join` list and no filter, which the
        # dispatcher does not route here. `astype` rather than `asarray`: the
        # body may still be the read-only broadcast view, and every other tier
        # hands back an array its caller owns.
        return np.asarray(term).astype(float).reshape(out_shape)
    return np.asarray(np.where(admit, term, empty_zero), dtype=float).reshape(out_shape)


def _expr_mentions(node: Expr, name: str) -> bool:
    """Whether ``name`` occurs anywhere in ``node`` as a bare symbol reference.

    Walks ``args`` PLUS every sidecar Expression field, not just ``args``
    (esm-spec §4.9.5) — a reference hiding in a nested body, filter, key or
    bound is still a reference. Used to decline a prefix scan whose body reads
    the scanned output symbol.
    """
    if not isinstance(node, ExprNode):
        return isinstance(node, str) and node == name
    # Kept on the node, like its compiled closure.
    names = getattr(node, "_mentioned_names", None)
    if names is None:
        names = frozenset(leaf for leaf in walk_once(node) if isinstance(leaf, str))
        setattr(node, "_mentioned_names", names)
    return name in names


def _match_scan_filter(filter_expr: Expr | None) -> tuple[str, str, bool] | None:
    """Match a scan filter as ``(lo, hi, inclusive)``: the comparison ``lo <= hi``
    (``lo < hi`` when not inclusive) between two bare symbols, in any of its
    spellings (``a <= b``, ``a < b``, ``b >= a``, ``b > a``). Which of the two is
    the contracted index decides the direction (:func:`_scan_direction`)."""
    if not isinstance(filter_expr, ExprNode) or len(filter_expr.args or []) != 2:
        return None
    lhs, rhs = filter_expr.args[0], filter_expr.args[1]
    if not isinstance(lhs, str) or not isinstance(rhs, str):
        return None
    op = filter_expr.op
    if op in ("<=", "<"):
        return lhs, rhs, op == "<="
    if op in (">=", ">"):
        return rhs, lhs, op == ">="
    return None


def _scan_direction(
    filter_expr: Expr | None, reduce_syms: list[str], out_syms: list[str]
) -> tuple[bool, str, str, bool] | None:
    """``(forward, j, i, inclusive)`` for a cumulative-scan filter (esm-spec
    §4.3.1) over exactly one contracted index ``j`` and an output index ``i``:
    FORWARD for ``j <= i`` / ``j < i`` (a prefix window), REVERSE for
    ``j >= i`` / ``j > i`` (a suffix window, "to-top"). ``None`` otherwise."""
    if len(reduce_syms) != 1:
        return None
    matched = _match_scan_filter(filter_expr)
    if matched is None:
        return None
    lo, hi, inclusive = matched
    j = reduce_syms[0]
    if lo == j and hi in out_syms:
        return True, j, hi, inclusive
    if hi == j and lo in out_syms:
        return False, j, lo, inclusive
    return None


def _folds_descending(
    filter_expr: Expr | None, reduce_syms: list[str], out_syms: list[str]
) -> bool:
    """Whether the node is a REVERSE scan, whose window esm-spec §4.3.1 folds
    DESCENDING under every ⊕ — from its high end, as
    ``((b_N ⊕ b_{N-1}) ⊕ …) ⊕ b_i`` — so that one right-to-left running
    accumulator is exactly the definition. Every other window folds ascending."""
    d = _scan_direction(filter_expr, reduce_syms, out_syms)
    return d is not None and not d[0]


def _running_extremum(reducer: str, seq: np.ndarray) -> np.ndarray:
    """Running ``max`` / ``min`` along the last axis, bit for bit the per-cell
    :func:`_reduce_step` chain seeded from the first term: the accumulator is
    replaced only by a term that strictly beats it, a zero result takes its
    IEEE 754-2019 sign (:func:`_signed_zero_extremum`), and from the first NaN on
    every cell is NaN (esm-spec §4.2). ``np.maximum.accumulate`` keeps the later
    of two equal zeros, so it is not used for the values.

    The NaN-skipping running value (``fmax`` / ``fmin``) marks the positions where
    the accumulator is replaced; each cell then takes the term at the latest
    replacement at or before it, or NaN once a NaN has been seen."""
    beats = np.greater if reducer == "max" else np.less
    running = (np.fmax if reducer == "max" else np.fmin).accumulate(seq, axis=-1)
    replaced = np.ones(seq.shape, dtype=bool)
    replaced[..., 1:] = beats(running[..., 1:], running[..., :-1])
    pos = np.where(replaced, np.arange(seq.shape[-1]), 0)
    acc = np.take_along_axis(seq, np.maximum.accumulate(pos, axis=-1), axis=-1)
    acc = _signed_zero_extremum(reducer, acc, seq, running=True)
    seen_nan = np.logical_or.accumulate(np.isnan(seq), axis=-1)
    return np.where(seen_nan, np.nan, acc)


def _eval_faq_prefix_scan(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    reducer: str,
    empty_zero: float,
) -> np.ndarray | None:
    """`O(N)` fast path for a cumulative (prefix or suffix) reduction, esm-spec §4.3.1.

    A prefix reduction reaches the general reducing paths as a full triangular
    box: ``N`` output cells × ``N`` contracted terms, of which half are masked
    away. That is ``O(N²)`` time *and* ``O(N²)`` memory in the dense vectorized
    path. Recognized here, the body is evaluated over the contracted axis ALONE
    and the answer falls out of one ``ufunc.accumulate`` — ``O(N)`` in both.

    It is also *more* conformant, not merely faster. ``ufunc.reduce`` over the
    dense box sums pairwise, whereas ``ufunc.accumulate`` is a sequential left
    fold — exactly the ascending-``j`` fold the spec pins as normative for a
    forward window, and run over the reversed axis, the descending fold it pins
    for a reverse (``j >= i``) window. Both are the orders the
    scalar oracle and the other bindings use, so this path makes a scan
    bit-identical across bindings where the dense path was merely close.

    Declines (``None``) — leaving the general paths to handle it — unless every
    precondition holds. Each is a correctness requirement, not a heuristic:

    * exactly one contracted index, named by the filter (otherwise the admitted
      set is not a prefix of a single axis);
    * the filter is exactly a comparison against an output symbol, with no
      conjunction, so "admitted" and "j ≤ i" (or "j ≥ i") coincide;
    * the contracted range equals the scanned output range, so ``j = i`` is the
      term entering the window at step ``i``;
    * the body does not read the scanned symbol — if it did, every cell's summand
      would differ and no partial result could be reused;
    * no ``join`` / ``distinct`` / ``key``, and a ⊕ with an accumulate ufunc.
    """
    if getattr(expr, "join", None) or getattr(expr, "distinct", None):
        return _decline("prefix-scan", "the node carries a `join` or a `distinct`")
    if getattr(expr, "key", None) is not None:
        return _decline("prefix-scan", "the node carries a `key`")
    ufunc = _REDUCE_UFUNCS.get(reducer)
    if ufunc is None or len(reduce_syms) != 1 or not out_syms or 0 in out_shape:
        return _decline(
            "prefix-scan",
            "⊕ has no accumulate ufunc, or the node does not contract exactly one "
            "index over a non-empty output box",
        )

    direction = _scan_direction(getattr(expr, "filter", None), reduce_syms, out_syms)
    if direction is None:
        return _decline(
            "prefix-scan",
            "the filter is not exactly a comparison of the contracted index against an "
            "output index",
        )
    forward, j_name, i_name, inclusive = direction
    scan_axis = out_syms.index(i_name)

    # `j = i` must be the newly admitted term at step `i`: same interval.
    try:
        j_range = _expand_reduce_range(resolved[j_name])
    except (NumpyInterpreterError, KeyError, IndexError, ValueError, TypeError) as exc:
        return _decline("prefix-scan", f"the contracted range does not resolve: {exc}")
    i_range = out_ranges_exp[scan_axis]
    reverse_output = i_range[0] > i_range[-1]
    # Both are arithmetic progressions and `j_range` ascends, so equal length
    # and endpoints make them the same list (read backwards if `i` descends).
    lo, hi = (i_range[-1], i_range[0]) if reverse_output else (i_range[0], i_range[-1])
    if len(j_range) != len(i_range) or (j_range and (j_range[0], j_range[-1]) != (lo, hi)):
        return _decline("prefix-scan", "the contracted range is not the scanned output range")
    if _expr_mentions(expr.expr, i_name):
        return _decline(
            "prefix-scan", "the body reads the scanned symbol, so no partial result is reusable"
        )

    # Evaluate the body over [other output axes…, j] — the scanned output axis is
    # absent by construction, since the body cannot reference it.
    other_syms = [s for k, s in enumerate(out_syms) if k != scan_axis]
    other_ranges = [r for k, r in enumerate(out_ranges_exp) if k != scan_axis]
    box_syms = other_syms + [j_name]
    box_ranges = other_ranges + [j_range]
    box_shape = tuple(len(r) for r in box_ranges)
    try:
        with _bound_index_box(ctx, box_syms, box_ranges):
            with np.errstate(divide="ignore", invalid="ignore"):
                terms = np.asarray(_compile_expr(expr.expr)(ctx), dtype=float)
                terms = np.broadcast_to(terms, box_shape)
    except (NumpyInterpreterError, IndexError, ValueError, TypeError, KeyError) as exc:
        return _decline(
            "prefix-scan",
            f"the body does not evaluate and broadcast over the reduced box: "
            f"{type(exc).__name__}: {exc}",
        )

    with np.errstate(divide="ignore", invalid="ignore", over="ignore"):
        # A reverse scan folds each suffix from its HIGH end (§4.3.1), so one
        # accumulator running right to left is exactly the definition.
        seq = np.ascontiguousarray(terms if forward else terms[..., ::-1])
        if reducer in ("max", "min"):
            acc = _running_extremum(reducer, seq)
        else:
            acc = ufunc.accumulate(seq, axis=terms.ndim - 1)
        if not forward:
            acc = acc[..., ::-1]
    acc = np.asarray(acc, dtype=float)
    if not inclusive:
        # Strict: cell k sees only the terms strictly before (forward) or after
        # (reverse) it, so shift by one and seed the end cell with the identity —
        # the empty reduction, not an error.
        shifted = np.empty_like(acc)
        if forward:
            shifted[..., :1] = empty_zero
            shifted[..., 1:] = acc[..., :-1]
        else:
            shifted[..., -1:] = empty_zero
            shifted[..., :-1] = acc[..., 1:]
        acc = shifted

    # Restore the declared output order and put the scanned axis back in place.
    if reverse_output:
        acc = acc[..., ::-1]
    result = np.moveaxis(acc, -1, scan_axis)
    return np.ascontiguousarray(result, dtype=float).reshape(out_shape)


def _eval_faq_scalar(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    resolved: dict[str, Any],
    raw_ranges: dict[str, Any],
    reducer: str,
    empty_zero: float,
    filter_expr: Expr | None,
) -> np.ndarray:
    """Scalar (per-output-cell) evaluation path for an aggregate.

    The one non-vectorized evaluator: it serves both a plain reduction and one
    carrying a join and/or filter (an ungated node just resolves to zero gates).
    The contraction visits each dense reduce range in increasing index order
    (decreasing for a reverse scan). For each combination the join gate (value
    equality of key columns, §5.3) and the filter predicate (§7.2) decide whether
    it contributes a ⊗-term. An empty set of admitted terms reduces to the
    semiring identity 0̄ (§5.1).
    """
    red_ranges_exp = _expand_reduce_ranges(resolved, reduce_syms)
    sym_positions: dict[str, list[int]] = {}
    for s, r in zip(out_syms, out_ranges_exp):
        sym_positions[s] = list(r)
    for s, r in zip(reduce_syms, red_ranges_exp):
        sym_positions[s] = list(r)

    gates = _resolve_join(expr, raw_ranges, sym_positions, ctx)

    # An OVERLAP gate resolves its WHOLE admissible pair set once, so it DRIVES
    # this expansion instead of merely filtering it (§5.5.6 / Wall #1).
    ov = broad_phase.overlap_driver(gates)
    # Both branches below walk the output box in Python, one cell at a time. The
    # gate resolution above does not, so the refusal sits here, where the tier
    # the report names is known and before any cell is visited.
    _enter_per_cell("scalar-gate-driven" if ov is not None else "scalar")
    if ov is not None:
        return _eval_faq_scalar_gate_driven(
            expr,
            ctx,
            out_syms,
            out_ranges_exp,
            out_shape,
            reduce_syms,
            red_ranges_exp,
            reducer,
            empty_zero,
            filter_expr,
            gates,
            ov,
        )

    cartesian_red = _cartesian(red_ranges_exp) if reduce_syms else [()]
    if _folds_descending(filter_expr, reduce_syms, out_syms):
        # A reverse (to-top) scan folds its suffix window from the high end
        # (esm-spec §4.3.1).
        cartesian_red = cartesian_red[::-1]

    out = np.zeros(out_shape, dtype=float)
    for multi_idx, local_binding in _iter_output_cells(out_syms, out_ranges_exp, out_shape):
        out[multi_idx] = _reduce_over_gated(
            expr.expr,
            ctx,
            local_binding,
            reduce_syms,
            cartesian_red,
            reducer,
            empty_zero,
            gates,
            filter_expr,
        )
    return out


def _eval_faq_scalar_gate_driven(
    expr: ExprNode,
    ctx: EvalContext,
    out_syms: list[str],
    out_ranges_exp: list[list[int]],
    out_shape: tuple[int, ...],
    reduce_syms: list[str],
    red_ranges_exp: list[list[int]],
    reducer: str,
    empty_zero: float,
    filter_expr: Expr | None,
    gates: list[_JoinGate],
    ov: _JoinGate,
) -> np.ndarray:
    """OVERLAP-gate DRIVEN expansion of a DENSE aggregate (§5.5.6 "Join
    admission" / projection-pushdown Wall #1).

    An overlap gate resolves its whole admissible pair set once, so it can drive
    enumeration rather than filter it. :func:`broad_phase.overlap_drive_plan` is
    the shared decision — the value-invention producer
    (``value_invention._vi_enumerate_join``) applies the identical policy,
    differing only in loop shape because its ranges may be ragged and are
    therefore resolved lazily. Three shapes reach here, decided PER OUTPUT CELL:

    * ``restrict`` — one gated axis is an OUTPUT index (already bound) and the
      other is contracted. This is the ISRM binning aggregate ``E[c] = Σ_r […]``
      and its record-output mirror ``P[r] = Σ_c […]``: the contracted axis
      iterates only this output cell's candidate partners, so the aggregate
      costs ``O(|candidates|)`` in total rather than ``O(N_c·N_r)``.
    * ``pairs`` — both gated axes are contracted AND are the only two contracted
      axes (the scalar-reduction form); the candidate pairs bind both at once.
    * ``reject`` — both gated axes are already bound and the pair is not a
      candidate: no leaf is admitted at all.

    Anything else plans ``none`` and falls through to the full product. In EVERY
    shape :func:`_join_admits` still runs per leaf, and the driven sequence is
    the exact order-preserving SUBSEQUENCE of the product the gate would have
    admitted — so the emitted terms, and hence the ⊕-reduction, are BIT-IDENTICAL
    to the filtered full product. The driver removes work; it never changes an
    answer.

    IDENTITY FILL (normative, §5.5.6). Driving means an output position with NO
    candidate pair is never visited. Such a position is filled with the
    semiring's ``0̄`` — ``empty_zero``, exactly what the full product would have
    produced after rejecting every tuple — not a hole, not ``NaN``, not a stale
    buffer value. An emission record outside the grid therefore reads as ``0``
    under the additive monoid.
    """
    out = np.full(out_shape, empty_zero, dtype=float)
    red_index = {s: d for d, s in enumerate(reduce_syms)}
    # A reverse scan (one contracted index, so never the `pairs` shape) folds
    # each window from its high end (esm-spec §4.3.1); the sequences below
    # are built ascending and reversed.
    descending = _folds_descending(filter_expr, reduce_syms, out_syms)
    # `_cartesian` varies the LAST symbol fastest, so an unrestricted full
    # product is built once and reused across cells that plan `none`.
    full_cartesian: list[tuple[int, ...]] | None = None

    for multi_idx, local_binding in _iter_output_cells(out_syms, out_ranges_exp, out_shape):
        plan = broad_phase.overlap_drive_plan(
            ov, reduce_syms, local_binding, lambda s: red_ranges_exp[red_index[s]]
        )
        kind = plan[0]
        if kind == "reject":
            continue  # no admitted leaf ⇒ the identity fill already in `out`
        if kind == "restrict":
            d = red_index[plan[1]]
            iters = list(red_ranges_exp)
            iters[d] = plan[2]
            cartesian_red = _cartesian(iters)
        elif kind == "pairs" and len(reduce_syms) == 2:
            # `_cartesian` varies `reduce_syms[-1]` fastest, so ordering the
            # pairs by (slow-axis position, fast-axis position) reproduces
            # exactly the subsequence the full product would have emitted.
            fast_is_l = plan[1] == reduce_syms[-1]
            prs = sorted(plan[3], key=(lambda pr: (pr[1], pr[0])) if fast_is_l else None)
            cartesian_red = [
                (int(pr[1]), int(pr[0])) if fast_is_l else (int(pr[0]), int(pr[1])) for pr in prs
            ]
        else:
            if full_cartesian is None:
                full_cartesian = _cartesian(red_ranges_exp) if reduce_syms else [()]
                if descending:
                    full_cartesian.reverse()
            cartesian_red = full_cartesian
        if descending and kind == "restrict":
            cartesian_red.reverse()
        broad_phase.ENUM_VISITS[0] += len(cartesian_red)
        out[multi_idx] = _reduce_over_gated(
            expr.expr,
            ctx,
            local_binding,
            reduce_syms,
            cartesian_red,
            reducer,
            empty_zero,
            gates,
            filter_expr,
        )
    return out


def _reduce_over_gated(
    body: Expr,
    ctx: EvalContext,
    local_binding: dict[str, int],
    reduce_syms: list[str],
    cartesian_red: list[tuple[int, ...]],
    reducer: str,
    empty_zero: float,
    gates: list[tuple[str, str, dict[int, int], dict[int, int]]],
    filter_expr: Expr | None,
) -> float:
    """Reduce ``body`` over the contracted product, gated by join + filter.

    Folds term by term in ``_cartesian`` order, skipping any contraction
    combination that fails the inner equi-join (RFC §5.3) or the filter predicate (§7.2). Returns
    the semiring identity ``empty_zero`` (0̄) when no combination is admitted.
    """
    acc: float | None = None
    prev = dict(ctx.locals)
    try:
        ctx.locals.update(local_binding)
        for red_point in cartesian_red:
            binding = dict(local_binding)
            for s, v in zip(reduce_syms, red_point):
                binding[s] = v
            if gates and not _join_admits(gates, binding):
                continue
            for s, v in zip(reduce_syms, red_point):
                ctx.locals[s] = v
            if filter_expr is not None and not _filter_admits(filter_expr, ctx):
                continue
            val = float(_require_real(eval_expr(body, ctx), "aggregate body"))
            acc = _reduce_step(reducer, acc, val)
    finally:
        ctx.locals = prev
    return acc if acc is not None else empty_zero


def _makearray_shape(expr: ExprNode) -> Shape:
    """The dense shape from region bounds, without reading their values:
    ``1 … max stop`` over the non-empty regions (esm-spec §4.3.2)."""
    regions = expr.regions or []
    values = expr.values or []
    if len(regions) != len(values):
        raise NumpyInterpreterError(
            f"makearray: regions/values length mismatch ({len(regions)} vs {len(values)})"
        )
    if not regions:
        raise NumpyInterpreterError("makearray requires at least one region")

    ndim = len(regions[0])
    if any(len(region) != ndim for region in regions):
        raise NumpyInterpreterError("makearray regions have inconsistent ndim")
    return tuple(makearray_extents(regions))


def _eval_makearray(expr: ExprNode, ctx: EvalContext) -> np.ndarray:
    """Build a dense array from a list of region/value pairs."""
    shape = _makearray_shape(expr)
    ndim = len(shape)
    regions = expr.regions or []
    values = expr.values or []

    # Stencil makearray carrying its own loop symbols (``output_idx``, set by the
    # pointwise lift, esm-spec §10.5). Each region's value expression indexes the
    # grid relative to those loop symbols (``index(sp, i+1, j)``), so it MUST be
    # evaluated with the symbols bound to that region's own arange — never to an
    # enclosing aggregate's scalar cell (which would read ``i+1`` out of bounds).
    # Delegate to the region-wise vectorized builder, which binds + restores per
    # region. Absent ``output_idx`` (every ESD-discretized / const makearray) this
    # is skipped, so behaviour is byte-for-byte unchanged there.
    if expr.output_idx:
        out_syms = [s for s in expr.output_idx if isinstance(s, str)]
        if len(out_syms) == ndim:
            # Codegen is safe here: the box (this node's own output_idx ×
            # its region bounds) is entirely node-derived, hence static.
            return _materialize_makearray_vectorized(expr, ctx, out_syms, shape, allow_codegen=True)

    out = np.zeros(shape, dtype=float)
    for region, value_expr in zip(regions, values):
        if is_empty_region(region):
            continue  # §4.3.2: an empty region's value is never consulted
        v = _require_real(eval_expr(value_expr, ctx), "makearray region value")
        slicer = tuple(slice(int(lo) - 1, int(hi)) for lo, hi in region)
        if isinstance(v, np.ndarray):
            region_shape = tuple(max(int(hi) - int(lo) + 1, 0) for lo, hi in region)
            out[slicer] = _fit_region_value(v, region_shape)
        else:
            out[slicer] = float(v)
    return out


def _eval_broadcast(expr: ExprNode, ctx: EvalContext) -> np.ndarray:
    """Apply the scalar operator named in ``fn`` element-wise to ``args``
    (esm-spec §4.3.4).

    ``broadcast`` is pure notation: ``{"op": "broadcast", "fn": F, "args": A}``
    denotes exactly what ``{"op": F, "args": A}`` denotes. That equivalence is
    enforced BY CONSTRUCTION here — the operands are evaluated and handed to
    :func:`_apply_scalar_op`, the same kernel table :func:`eval_expr` uses — so
    the two spellings cannot compute different answers. In particular a
    ONE-operand node applies ``fn`` as a unary operator (``fn: "-"`` negates,
    ``fn: "log"`` takes a log); the previous implementation folded pairwise from
    ``args[0]`` and so returned a lone operand UNCHANGED, silently discarding
    ``fn`` (issue #101).

    **Operand alignment.** Operands that carry DECLARED index-set names have
    already been aligned BY NAME (transposed / rank-lifted into the result's
    axis frame) by :mod:`earthsci_ast.index_alignment` before evaluation, so for
    them this is a plain element-wise combine and ``broadcast`` agrees with
    ``{"op": F, ...}`` exactly. What remains here is the ANONYMOUS-shape case —
    ``reshape``/``transpose``/``concat``/``makearray`` results and literal
    arrays, which carry no axis names — where ``broadcast`` keeps its
    established Julia-parity rule: LEFT-align (pad every operand's shape with
    trailing 1s to the maximum rank) rather than NumPy's right-align, so
    ``(3,) .+ (1,3)`` is ``(3,3)``. That padding is a no-op on name-aligned
    operands (already at full rank), which is precisely why the two rules
    coexist without the one contradicting the other.
    """
    fn_name = expr.fn
    if fn_name is None:
        raise NumpyInterpreterError(
            "broadcast node has no `fn` field naming its scalar operator (esm-spec §4.3.4)"
        )
    if not expr.args:
        raise NumpyInterpreterError("broadcast requires at least 1 arg")
    arrs = [_as_array(eval_expr(a, ctx)) for a in expr.args]
    max_ndim = max(a.ndim for a in arrs)
    aligned = [
        a.reshape(list(a.shape) + [1] * (max_ndim - a.ndim)) if a.ndim < max_ndim else a
        for a in arrs
    ]
    result = _apply_scalar_op(fn_name, aligned, where="broadcast `fn`")
    return np.asarray(result, dtype=float)


def _eval_reshape(expr: ExprNode, ctx: EvalContext) -> np.ndarray:
    if not expr.args:
        raise NumpyInterpreterError("reshape requires at least 1 arg")
    v = eval_expr(expr.args[0], ctx)
    arr = _as_array(v)
    shape = expr.shape or []
    concrete_shape: list[int] = []
    for s in shape:
        if isinstance(s, int):
            concrete_shape.append(s)
        else:
            raise NumpyInterpreterError(
                f"reshape symbolic shape {s!r} not supported in NumPy interpreter"
            )
    # Julia uses column-major; NumPy is row-major by default. Use Fortran
    # ordering to match the Julia binding's reshape semantics.
    return np.asarray(arr, dtype=float).reshape(concrete_shape, order="F")


def _eval_transpose(expr: ExprNode, ctx: EvalContext) -> np.ndarray:
    if not expr.args:
        raise NumpyInterpreterError("transpose requires 1 arg")
    v = eval_expr(expr.args[0], ctx)
    arr = _as_array(v)
    if expr.perm is not None:
        return np.transpose(arr, axes=list(expr.perm))
    return np.transpose(arr)


def _eval_concat(expr: ExprNode, ctx: EvalContext) -> np.ndarray:
    if not expr.args:
        raise NumpyInterpreterError("concat requires at least 1 arg")
    arrs = [np.atleast_1d(_as_array(eval_expr(a, ctx))) for a in expr.args]
    axis = expr.axis if expr.axis is not None else 0
    return np.concatenate(arrs, axis=axis)


def fold_constant_expr(expr: Expr, bindings: dict[str, float] | None = None) -> float:
    """Evaluate a scalar AST expression with optional named scalar bindings.

    Wraps :func:`eval_expr` with an empty-state ``EvalContext`` so callers can
    fold a closed AST (e.g. a unit-conversion constant) or evaluate a scalar
    AST against a tiny binding dict (e.g. one raw-value sample for a
    one-variable conversion expression). Bindings are exposed through the
    interpreter's symbol-resolution path; ``state_layout``/``state_shapes`` are
    empty so any array op or unbound symbol surfaces as
    :class:`NumpyInterpreterError`.

    The expression must reduce to a scalar; an array result raises.
    """
    ctx = EvalContext(
        state_layout={},
        state_shapes={},
        param_values=dict(bindings) if bindings else {},
        observed_values={},
        y=np.empty((0,), dtype=float),
        t=0.0,
    )
    result = eval_expr(expr, ctx)
    if isinstance(result, np.ndarray):
        if result.shape == ():
            return float(result)
        raise NumpyInterpreterError(
            f"fold_constant_expr expected a scalar result, got array of shape {result.shape}"
        )
    return float(result)


def build_partition(model: dict[str, Any]) -> Partition:
    """Run the build-time cadence-partition pass over a parsed model.

    This is the dependency-partition analysis (``CONFORMANCE_SPEC.md`` §5.7, the
    ESS ``structural_simplify`` analogue) the build phase runs *before* it
    compiles the per-step hot tree: it classifies every node by cadence
    (``const ⊏ discrete ⊏ continuous``, ``class(node) = max`` over inputs, the
    gather rule classing index expressions independently of the array), derives
    the two-threshold materialization frontier, and checks the three guards. It
    **generalises** the constant-fold :func:`fold_constant_expr` already
    performs — applied once at the ``const`` threshold and again at the
    ``discrete`` one — so topology FAQs fold via the relational engine in the
    ``const`` / ``discrete`` phase and never reach the hot path. The per-step
    recursive :func:`eval_expr` walk the rest of this module performs for existing
    (all-continuous) rules is **unchanged**: the partition only schedules which
    sub-DAGs are pre-evaluated into buffers the hot evaluator then reads as
    constants.

    Thin delegator to :func:`earthsci_ast.cadence.partition`; see that module
    for the full contract. Raises
    :class:`earthsci_ast.cadence.CadenceError` on a guard violation.
    """
    return _partition_model(model)


def evaluate(expr: Expr, bindings: dict[str, float]) -> float:
    """Evaluate a scalar AST expression against a dict of float variable bindings.

    This is the official ESS Python runner entry point (the public API
    imported as ``from earthsci_ast import evaluate``). It wraps
    :func:`eval_expr` with an empty-state :class:`EvalContext` so callers
    don't need to construct one themselves.

    ``bindings`` maps free-variable names to their numeric values. The
    special key ``"t"`` supplies the simulation time (defaults to ``0.0``
    if absent). Returns the scalar result as a Python ``float``.
    Raises :class:`NumpyInterpreterError` if any variable in ``expr`` is
    not in ``bindings``. The whole expression is walked first
    (:func:`refuse_unevaluable_operators`), so an operator this interpreter
    cannot evaluate is refused before any of it is evaluated.
    """
    refuse_unevaluable_operators(expr)
    t = float(bindings.get("t", 0.0))
    param_values = {k: float(v) for k, v in bindings.items() if k != "t"}
    ctx = EvalContext(
        state_layout={},
        state_shapes={},
        param_values=param_values,
        observed_values={},
        y=np.empty((0,), dtype=float),
        t=t,
    )
    result = eval_expr(expr, ctx)
    if isinstance(result, np.ndarray):
        if result.shape == ():
            return float(result)
        raise NumpyInterpreterError(
            f"evaluate() expected a scalar result, got array of shape {result.shape}"
        )
    return float(result)


def expr_contains_array_op(expr: Expr) -> bool:
    """Return True if ``expr`` contains any array op node (esm_types.ARRAY_OPS)."""
    if isinstance(expr, ExprNode):
        if expr.op in ARRAY_OPS:
            return True
        return any_child(expr, expr_contains_array_op)
    return False


# ===========================================================================
# Causal self-reference (recurrence) along one index axis — esm-spec §4.3.1.1
# ===========================================================================
#
# The one construct in the array runtime whose output cells are NOT
# independent, which is why it gets its own driver instead of sharing the
# per-cell faq walk: the recurrence axis must be the outer loop, each cell
# must be published before the axis advances, and no reordering / batching path
# may touch it (CONFORMANCE_SPEC §5.19.2). Recognition and well-foundedness live
# in :mod:`earthsci_ast.recurrence`, shared with the load-time validator.


class _RecurScope:
    """The partially materialized array of a sweeping recurrence.

    ``written`` is not redundant with the axis bounds. A read is admitted only
    when the cell it names has ALREADY been published, which the bounds alone
    cannot decide (a body may compute its index from a contracted symbol whose
    lag straddles zero). An unwritten or out-of-range read is FAIL-CLOSED
    (CONFORMANCE_SPEC §5.19.4) — never the §5.5.5 zero ghost, and never a bare
    NaN either: a recurrence feeds itself, so one substituted zero propagates
    along the whole axis, and a ``max(x, 0)`` in the body would launder even a
    NaN sentinel back into a plausible number.
    """

    __slots__ = ("name", "origin", "cells", "written", "_round")

    def __init__(
        self,
        name: str,
        ranges: list[tuple[int, int]],
        round_fn: Callable[[float], float],
    ) -> None:
        self.name = name
        self.origin = [lo for lo, _ in ranges]
        shape = tuple(max(hi - lo + 1, 0) for lo, hi in ranges)
        self.cells = np.zeros(shape, dtype=float)
        self.written = np.zeros(shape, dtype=bool)
        self._round = round_fn

    def _flat(self, one_based: Sequence[float]) -> tuple[int, ...] | None:
        """``one_based`` (a cell's declared coordinates) as a 0-based tuple, or
        ``None`` when the position lies outside the cell frame."""
        if len(one_based) != self.cells.ndim:
            return None
        out: list[int] = []
        for d, raw in enumerate(one_based):
            i = _scalar_position(float(raw) - self.origin[d] + 1, self.cells.shape[d])
            if i < 0:
                return None
            out.append(i)
        return tuple(out)

    def publish(self, one_based: Sequence[int], value: float) -> None:
        """Publish one cell so later cells may read it.

        Rounded to the ACTIVE working precision BEFORE it is stored, not only
        when the finished array is handed back (CONFORMANCE_SPEC §5.19.3a). The
        carried state is a cell of the variable being defined, so it carries
        that variable's ``element_type`` — and for a ``Float32`` document that
        has to hold at every step of the fold, exactly as it does in the
        ``real*4`` reference this construct exists to reproduce. Carrying
        binary64 partials and narrowing on the way out would run the fold at a
        precision the document did not declare and silently beat the reference
        it is checked against.
        """
        pos = self._flat(one_based)
        if pos is None:  # pragma: no cover — the sweep only visits real cells
            return
        self.cells[pos] = self._round(value)
        self.written[pos] = True

    def read(self, one_based: Sequence[float]) -> float:
        """One PUBLISHED cell, or raise ``E_TREEWALK_RECUR_UNAVAILABLE``."""
        pos = self._flat(one_based)
        if pos is None or not self.written[pos]:
            at = ",".join(str(int(_nearest(i))) for i in one_based)
            raise NumpyInterpreterError(
                f"E_TREEWALK_RECUR_UNAVAILABLE: causal self-read of '{self.name}' at cell "
                f"[{at}] is not available — the position is outside the recurrence axis, or "
                f"the sweep has not published that cell yet (esm-spec §4.3.1.1; "
                f"CONFORMANCE_SPEC.md §5.19.4: a causal self-read is fail-closed, never the "
                f"§5.5.5 zero ghost and never a NaN a `max(x, 0)` could launder). Guard the "
                f"base case inside the body, e.g. `ifelse(k <= 1, <base>, <recurrence>)`."
            )
        # Rounded on the way out as well as on the way in, so a `Float32`
        # document's body sees a binary32 operand rather than one that merely
        # happened to be stored narrow.
        return self._round(float(self.cells[pos]))

    def finish(self) -> np.ndarray:
        return self.cells


def _f32_round(v: float) -> float:
    """One value at binary32 working precision, carried in the f64 container.

    Widening f32→f64 is exact, so the container is invisible; what changes is
    that every stored and every read-back value is exactly representable in
    binary32 (esm-spec §11.3.1)."""
    return float(np.float32(v))


def _identity_round(v: float) -> float:
    return float(v)


def rounding_for_element_type(element_type: str | None) -> Callable[[float], float]:
    """The working-precision rounding of a declared ``element_type``.

    ``Float64`` (and an absent declaration) is the default and takes the
    identical code path it took before this existed, so its results are
    bit-unchanged by construction rather than by testing."""
    return _f32_round if element_type == "Float32" else _identity_round


def _recurrence_axis_ranges(
    rec: Any,
    frame_ranges: dict[str, Any],
    ctx: EvalContext,
) -> list[tuple[int, int]]:
    """The frame's per-axis ``(lo, hi)``, checked sweepable.

    A UNIT-STEP ascending interval specifically, and nothing looser: a strided
    axis has no unambiguous "previous position", and a ragged / derived /
    unresolved axis carries no static total order to fold along at all. This is
    the one check the EVALUATOR makes and the validator does not — the validator
    sees ranges before they are resolved against the registry, so it would only
    be guessing (esm-spec §4.3.1.1 rejection 6)."""
    out: list[tuple[int, int]] = []
    for name in rec.idx_names:
        vals = _recurrence_dense_range(frame_ranges.get(name), ctx)
        if vals is None or vals != list(range(vals[0], vals[-1] + 1)):
            raise recurrence.RecurrenceError(
                RECURRENCE_NOT_WELLFOUNDED,
                f"axis '{name}' of the recurrence definition of '{rec.var}' is not a static "
                f"unit-step ascending interval. A ragged, derived, strided or unresolved axis "
                f"carries no total order to fold along (esm-spec §4.3.1.1).",
            )
        out.append((vals[0], vals[-1]))
    return out


def _recurrence_dense_range(spec: Any, ctx: EvalContext) -> list[int] | None:
    """One range spec expanded to its dense 1-based values, or ``None`` when it
    cannot be resolved statically (ragged, derived-but-unmaterialized, absent).

    Feeds both the lag-bound derivation (where an unresolvable symbol makes a lag
    UNPROVABLE, hence admitted and left to the fail-closed read) and the axis
    check above (where it is fatal)."""
    if spec is None:
        return None
    try:
        resolved = _resolve_range_spec(spec, ctx)
    except NumpyInterpreterError:
        return None
    if isinstance(resolved, _RaggedRange):
        return None
    try:
        vals = _expand_range(resolved)
    except (TypeError, ValueError):
        return None
    return vals or None


def sweep_recurrence(
    var: str,
    rhs: Expr,
    ctx: EvalContext,
    element_type: str | None = None,
) -> np.ndarray | None:
    """Materialize ``var`` from a recurrence definition, or ``None``.

    ``None`` means ``rhs`` contains no causal self-read of ``var``, so the caller
    evaluates it exactly as it did before this construct existed. Raises
    :class:`~earthsci_ast.recurrence.RecurrenceError` for a self-read that is not
    well founded and :class:`NumpyInterpreterError` (with
    ``E_TREEWALK_RECUR_UNAVAILABLE``) for one the sweep cannot resolve.

    The order is the whole point of the construct, so it is fixed (esm-spec
    §4.3.1.1 "Evaluation order"): the recurrence axis is the OUTERMOST loop,
    ascending; the remaining axes iterate inside it, ascending, in ``output_idx``
    order; and each cell is published before the axis advances, so a later
    cell's self-read observes the value the sweep already wrote.
    """

    # A cheap necessary condition first: an equation whose RHS never mentions the
    # variable it defines cannot be a recurrence, and this is the test every
    # ordinary observed pays (memoized on the node) instead of a full walk.
    if not recurrence.mentions(rhs, var):
        return None

    def bounds(spec: Any) -> tuple[int, int] | None:
        vals = _recurrence_dense_range(spec, ctx)
        return None if vals is None else (vals[0], vals[-1])

    rec = recurrence.analyze_recurrence(
        var, var, rhs, symbol_bounds=bounds, require_static_axis=True
    )
    if rec is None:
        return None

    frame = rec.frame_node
    frame_ranges = frame.ranges if isinstance(frame.ranges, dict) else {}
    ranges = _recurrence_axis_ranges(rec, frame_ranges, ctx)
    body = recurrence.cell_restricted_body(
        frame,
        rec.idx_names,
        lambda fields: replace(frame, **fields),
    )

    scope = _RecurScope(var, ranges, rounding_for_element_type(element_type))
    axis = rec.axis
    # Every axis EXCEPT the recurrence axis forms the inner product. Cells
    # sharing a recurrence coordinate cannot read one another — every self-read
    # is strictly earlier on that axis — so their relative order cannot change a
    # value; it is fixed anyway (`output_idx` order, ascending), so nothing about
    # the result is left to an implementation.
    inner_axes = [d for d in range(len(ranges)) if d != axis]
    inner_values = [list(range(ranges[d][0], ranges[d][1] + 1)) for d in inner_axes]

    prev_locals = dict(ctx.locals)
    prev_recur = ctx.recur
    previous_shared = ctx.shared_values
    ctx.shared_values = {}
    ctx.recur = scope
    try:
        cell = [lo for lo, _ in ranges]
        for i in range(ranges[axis][0], ranges[axis][1] + 1):
            cell[axis] = i
            ctx.locals[rec.idx_names[axis]] = i
            for combo in _cartesian(inner_values) if inner_axes else [()]:
                for d, v in zip(inner_axes, combo):
                    cell[d] = int(v)
                    ctx.locals[rec.idx_names[d]] = int(v)
                value = _require_real(eval_expr(body, ctx), f"recurrence body of '{var}'")
                # Published BEFORE the axis advances, which IS the construct:
                # the next cell's self-read must observe this value.
                scope.publish(cell, float(value))
    finally:
        ctx.recur = prev_recur
        ctx.shared_values = previous_shared
        ctx.locals.clear()
        ctx.locals.update(prev_locals)
    return scope.finish()
