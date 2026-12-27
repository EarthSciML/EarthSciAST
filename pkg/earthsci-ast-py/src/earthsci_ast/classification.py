"""The esm 1.0.0 classification API — esm-spec §6.3.1.

The format declares exactly **two** variable types, ``unknown`` and
``parameter``. Everything finer that a solver needs is **derived**, never
declared: whether an unknown is an ODE state, an observed quantity or an
algebraic one follows from the model's ``equations``; whether a parameter is
Brownian, discrete, sampled or constant follows from its ``distribution`` and
``update``.

esm-spec §6.3.1 therefore requires every binding to expose the *same* pure
functions of a model, spelled in the language's idiom (snake_case here). This
module is that surface for the Python binding, and it is the **only** sanctioned
way to ask these questions. A site that used to branch on
``variable.type == "state"`` calls :func:`is_ode_state`; one that branched on
``"observed"`` calls :func:`observed_unknowns`; ``"brownian"`` /
``"discrete"`` call :func:`brownian_parameters` / :func:`discrete_parameters`.
Reading a declared type to answer a derived question is precisely what 1.0.0
removes.

Partitions
==========

The three unknown sets partition the model's unknowns, and the four parameter
sets partition its parameters. :func:`assert_partitions` checks both; the
package's conformance suite runs it over the whole corpus.

============================  ==========================================
``ode_states``                unknowns under ``D(·, t)`` on some equation LHS
``observed_unknowns``         unknowns defined by a bare-variable LHS
``algebraic_unknowns``        unknowns constrained only implicitly
============================  ==========================================

============================  ==========================================
``brownian_parameters``       ``update.kind == "wiener"``
``discrete_parameters``       any OTHER update
``sampled_parameters``        a ``distribution`` and no ``update``
``constant_parameters``       neither
============================  ==========================================

:func:`system_kind` derives what the optional ``system_kind`` FIELD declares,
by a three-row table tested IN ORDER, first match wins (esm-spec §6.3.1):

1. any Brownian parameter → ``"sde"``;
2. no time-derivative equation at all → ``"nonlinear"``;
3. otherwise → ``"ode"``.

Spatial derivatives do not affect the kind: there is no ``"pde"`` kind any
more (esm 2.4.0). A model that DECLARES ``system_kind: "pde"`` loads with a
``deprecated_system_kind`` warning, and the declared value counts as absent
(:func:`declared_system_kind` returns ``None`` for it).

Dual representation
===================

Every function accepts EITHER a parsed :class:`~.esm_types.Model` dataclass or
the raw ``dict`` form of a model node (what ``json.load`` on a ``.esm`` yields).
The binding carries both: :mod:`.flatten` / :mod:`.validation` work on
dataclasses, :mod:`.structural_checks` / :mod:`.cadence` / :mod:`.prepare` work
on raw dicts. One derivation serving both is the point — two would be two
chances to disagree.

The cross-language oracle is ``tests/conformance/classification/``.
"""

from __future__ import annotations

import contextlib
from collections.abc import Callable, Iterable, Iterator, Mapping
from contextvars import ContextVar
from dataclasses import dataclass
from itertools import product
from typing import Any

from .esm_types import EXPR_WIRE_SPEC, ExprNode
from .expr_walk import iter_free_names, loop_symbols

__all__ = [
    "SYSTEM_KINDS",
    "ClassificationError",
    "algebraic_unknowns",
    "assert_partitions",
    "brownian_parameters",
    "cells_set",
    "constant_parameters",
    "declared_system_kind",
    "discrete_parameters",
    "equation_shape",
    "explicit_initial_condition",
    "faq_output_box",
    "ic_as_values",
    "ic_target",
    "index_set_extent",
    "inlined_unknowns",
    "is_brownian_parameter",
    "is_discrete_parameter",
    "is_initial_condition",
    "is_observed_unknown",
    "is_ode_state",
    "mentions_ic",
    "model_nodes",
    "observed_definitions",
    "observed_unknowns",
    "ode_states",
    "parameters",
    "sampled_parameters",
    "solved_form",
    "start_value_reads",
    "system_kind",
    "unknowns",
]


#: The closed set of derived system kinds (esm-spec §6.3).
SYSTEM_KINDS = ("ode", "nonlinear", "sde")

#: The declared ``system_kind`` value deprecated at esm 2.4.0. It is accepted
#: on load (with a ``deprecated_system_kind`` warning) and treated as absent.
DEPRECATED_SYSTEM_KIND_VALUE = "pde"

#: The independent variable a time derivative is taken with respect to. ``D``
#: with no ``wrt`` at all is read as a time derivative (the common shorthand).
_TIME = "t"

# The child-bearing ExprNode fields, as (dataclass field name, wire key, kind),
# in canonical visit order. Derived from the ONE wire-codec declaration in
# esm_types so a newly added expression-bearing field is walked automatically.
_CHILD_SPEC: tuple[tuple[str, str, str], ...] = tuple(
    (name, wire, kind) for name, wire, kind, _req in EXPR_WIRE_SPEC if kind in ("expr", "expr_list")
)


class ClassificationError(Exception):
    """A model that cannot be classified (e.g. a cycle among observed
    definitions, which the DAE contract forbids)."""


# === Dual-representation accessors =========================================


def _field(obj: Any, name: str, default: Any = None) -> Any:
    """Read ``name`` off either a Mapping (raw JSON) or a dataclass."""
    if isinstance(obj, Mapping):
        return obj.get(name, default)
    value = getattr(obj, name, default)
    return default if value is None else value


def _op(node: Any) -> str | None:
    """The operator tag of an expression node, or None for a leaf."""
    if isinstance(node, Mapping):
        op = node.get("op")
        return op if isinstance(op, str) else None
    if isinstance(node, ExprNode):
        return node.op
    return None


def _args(node: Any) -> list:
    if isinstance(node, Mapping):
        args = node.get("args")
        return list(args) if isinstance(args, (list, tuple)) else []
    if isinstance(node, ExprNode):
        return list(node.args or [])
    return []


def _slot(node: Any, field_name: str, wire_key: str) -> Any:
    if isinstance(node, Mapping):
        return node.get(wire_key)
    return getattr(node, field_name, None)


def children(node: Any) -> Iterator[Any]:
    """Yield every expression-bearing child of ``node``, in canonical order,
    for BOTH the dict and the :class:`~.esm_types.ExprNode` spellings.

    This descends every Expression child — ``args``, the integral bounds, an
    aggregate ``expr`` / ``filter`` / ``key``, and ``makearray`` ``values`` —
    not just ``args``. A spatial derivative buried in
    an aggregate body is still a spatial derivative.
    """
    if not isinstance(node, (Mapping, ExprNode)):
        return
    for name, wire, kind in _CHILD_SPEC:
        child = _slot(node, name, wire)
        if child is None:
            continue
        if kind == "expr":
            yield child
        elif kind == "expr_list":
            if isinstance(child, (list, tuple)):
                yield from child


def walk(node: Any) -> Iterator[Any]:
    """Yield ``node`` and every descendant expression, depth first. A node
    object that occurs again is yielded, with its descendants, only the first
    time."""
    seen: set[int] = set()
    stack = [node]
    while stack:
        node = stack.pop()
        if isinstance(node, (Mapping, ExprNode)):
            if id(node) in seen:
                continue
            seen.add(id(node))
            stack.extend(reversed(list(children(node))))
        yield node


def _variables(model: Any) -> dict[str, Any]:
    """The model node's ``variables`` map (name → variable, dict or dataclass)."""
    variables = _field(model, "variables", {}) or {}
    return dict(variables) if isinstance(variables, Mapping) else {}


def _equations(model: Any) -> list:
    """The model's equations that are not initialization equations: an
    equation that mentions ``ic`` anywhere holds at ``t0`` only (esm-spec
    §11.4.3) and takes no part in classification (§6.3.1) or the main balance
    (§4.9.4)."""
    return list(_unknown_classes(model).equations)


def _var_type(var: Any) -> str | None:
    kind = _field(var, "type")
    return kind if isinstance(kind, str) else None


def _update(var: Any) -> Any:
    """A parameter's ``update``: one rule (Mapping / ``ParameterUpdate``), an
    ordered list of ≥2 rules, or None."""
    return _field(var, "update")


def _distribution(var: Any) -> Any:
    return _field(var, "distribution")


# === Unknowns ==============================================================


def unknowns(model: Any) -> list[str]:
    """Every variable declared ``type: "unknown"``, sorted."""
    return sorted(n for n, v in _variables(model).items() if _var_type(v) == "unknown")


def parameters(model: Any) -> list[str]:
    """Every variable declared ``type: "parameter"``, sorted."""
    return sorted(n for n, v in _variables(model).items() if _var_type(v) == "parameter")


def _base_name(expr: Any) -> str | None:
    """The variable an LHS position ultimately names: a bare string is itself,
    ``index(u, …)`` is ``u``, and an ``faq`` whose ``expr`` is an ``index``
    (the arrayed definition ``y[i] ~ f(…)`` as documents actually spell it) is
    that index's base. Anything else has no single base name.

    The aggregate unwrap is the mirror of :func:`_derivative_targets`' — that one
    sees through the same shell for a ``D`` body, and §6.3.1 reads BOTH defining
    spellings through the LHS's base name. Without it an array-shaped observed
    written the indexed way was credited to nobody, so
    :func:`observed_definitions` did not know it was an observed at all — which is
    what made a §6.6.5 assertion on such an observed refuse to look up its field
    (issue #232's Python half)."""
    if isinstance(expr, str):
        return expr
    op = _op(expr)
    if op == "index":
        args = _args(expr)
        return _base_name(args[0]) if args else None
    if op == "faq":
        inner = _slot(expr, "expr", "expr")
        if inner is not None and _op(inner) == "index":
            return _base_name(inner)
    return None


def _is_time_derivative(node: Any) -> bool:
    """``D(·)`` with no ``wrt``, or ``wrt == "t"``."""
    if _op(node) != "D":
        return False
    wrt = _slot(node, "wrt", "wrt")
    return wrt is None or wrt == _TIME


def _derivative_targets(lhs: Any) -> set[str]:
    """The base variables credited as ODE states by one equation LHS.

    A derivative LHS may be wrapped: ``D(u)``, ``D(u[i])``, and an ``faq``
    whose ``expr`` is a ``D(...)`` (the arrayed per-cell ODE form) all credit the
    base variable.
    """
    if _is_time_derivative(lhs):
        return {name for name in (_base_name(a) for a in _args(lhs)) if name}
    if _op(lhs) == "faq":
        inner = _slot(lhs, "expr", "expr")
        return _derivative_targets(inner) if inner is not None else set()
    return set()


def lhs_targets(lhs: Any) -> set[str]:
    """The variables one equation LHS TARGETS (esm-spec §4.9.4): the base of
    a derivative (:func:`_derivative_targets`), else the base name of a bare
    or indexed LHS (:func:`_base_name`). An expression LHS targets nothing."""
    found = _derivative_targets(lhs)
    if found:
        return found
    name = _base_name(lhs)
    return {name} if name else set()


@dataclass(frozen=True)
class DottedTargets:
    """The unknowns the models of a document target by a dotted name, each by its
    full scoped name (esm-spec §4.6): ``M.c`` for ``M.c ~ …`` inside ``M``, and
    ``P.S.c`` for ``S.c ~ …`` inside its parent ``P``. The per-model
    classification reads a model's own names, so it does not see these."""

    #: Named by a bare left-hand side, so inlined (:func:`inlined_unknowns`).
    bare: frozenset[str] = frozenset()
    #: Defined by a left-hand side of either form (:func:`observed_unknowns`).
    defined: frozenset[str] = frozenset()
    #: Under a time derivative (:func:`ode_states`).
    differentiated: frozenset[str] = frozenset()


def dotted_targets(models: Mapping[str, Any]) -> DottedTargets:
    """The :class:`DottedTargets` of ``models`` and their subsystems."""
    bare: set[str] = set()
    defined: set[str] = set()
    differentiated: set[str] = set()

    def visit(path: str, model: Any) -> None:
        subsystems = _field(model, "subsystems") or {}

        def full(name: str) -> str:
            # A subsystem's name is read here, any other from the top level.
            return f"{path}.{name}" if name.partition(".")[0] in subsystems else name

        for eq in _field(model, "equations") or ():
            lhs = _lhs(eq)
            targets = {name for name in lhs_targets(lhs) if "." in name}
            if _derivative_targets(lhs):
                differentiated.update(map(full, targets))
            else:
                defined.update(map(full, targets))
                if isinstance(lhs, str):
                    bare.update(map(full, targets))
        for name, sub in subsystems.items():
            visit(f"{path}.{name}", sub)

    for name, model in models.items():
        visit(name, model)
    return DottedTargets(frozenset(bare), frozenset(defined), frozenset(differentiated))


def is_implicit_lhs(lhs: Any) -> bool:
    """True for an equation LHS that constrains its operands only implicitly
    (``H*H*SO4 ~ Ksp``, ``s - f(s) ~ 0``, ``D(a + b) ~ 3``): not an unknown (bare,
    indexed, or an ``faq`` over an ``index``), not a time derivative crediting a
    base variable, and not ``ic``. A time derivative of an EXPRESSION credits no
    variable and is counted. A spatial derivative is not: it is a rewrite target,
    which the ``unlowered_operator`` gate reports instead."""
    if _base_name(lhs) is not None or _derivative_targets(lhs):
        return False
    op = _op(lhs)
    if op == "ic" or _is_spatial_d(lhs):
        return False
    if op == "faq":
        inner = _slot(lhs, "expr", "expr")
        if inner is not None and (_is_spatial_d(inner) or _base_name(inner) is not None):
            return False
    return True


def _is_spatial_d(expr: Any) -> bool:
    """A spatial derivative: a ``partial`` call (esm-spec §4.2), or a ``D`` built
    in code whose ``wrt`` is present and is not ``"t"`` (a loaded document reads
    such a ``D`` as ``partial``)."""
    return _op(expr) == "partial" or (_op(expr) == "D" and not _is_time_derivative(expr))


def _lhs(equation: Any) -> Any:
    return _field(equation, "lhs")


def _rhs(equation: Any) -> Any:
    return _field(equation, "rhs")


def faq_loop_symbols(node: Any) -> frozenset[str]:
    """The loop symbols a ``faq`` binds. Empty for any other node.

    On an equation's left-hand side (``faq{k}(y[k]) ~ …``, or its ``D`` form) they
    are bound over the whole equation: a bare ``k`` on the right-hand side is the
    loop index, even when the component declares a ``k`` (esm-spec §4.3)."""
    return frozenset(loop_symbols(node)) if _op(node) == "faq" else frozenset()


def in_left_hand_frame(lhs: Any, rhs: Any) -> Any:
    """The right-hand side ``rhs`` as an expression that stands by itself.

    In ``faq{k}(y[k]) ~ 2*k`` the left-hand side binds the ``k`` of ``2*k``
    (:func:`faq_loop_symbols`), so apart from its equation the right-hand side reads
    ``faq{k}(2*k)``. One that reads no output symbol of the left-hand side is
    returned as it is. Accepts the dict and :class:`ExprNode` spellings."""
    if _op(lhs) != "faq":
        return rhs
    output_idx = _slot(lhs, "output_idx", "output_idx") or []
    symbols = {s for s in output_idx if isinstance(s, str)}
    if not symbols or symbols.isdisjoint(iter_free_names(rhs, seen=set())):
        return rhs
    ranges = _slot(lhs, "ranges", "ranges") or {}
    frame = {
        "output_idx": list(output_idx),
        "ranges": {s: r for s, r in ranges.items() if s in symbols},
        "expr": rhs,
    }
    if isinstance(lhs, Mapping):
        return {"op": "faq", "args": [], **frame}
    return ExprNode(op="faq", args=[], **frame)


def mentions_ic(expr: Any) -> bool:
    """Whether ``expr`` (dict or :class:`ExprNode` spelling) has an ``ic`` node
    anywhere."""
    return any(_op(node) == "ic" for node in walk(expr))


def is_initial_condition(equation: Any) -> bool:
    """True for an INITIALIZATION equation: one that mentions ``ic`` anywhere in
    either side (esm 2.5.0, esm-spec §11.4.3) — ``ic(x) ~ v``, and also
    ``ic(x) + ic(y) ~ total``. It holds at ``t0`` only; it neither defines an
    unknown nor participates in the §4.9.4 balance."""
    return mentions_ic(_lhs(equation)) or mentions_ic(_rhs(equation))


# === Initialization equations (esm-spec §11.4.3) ===========================
#
# The one answer to "is this an explicit initial condition / in solved form,
# and for which target?" and "which cells does it set, how many scalar
# equations is it?". Flatten, validate, the build's planner and strip all ask
# here, on either spelling of an expression.


def ic_target(node: Any) -> str | None:
    """``u`` when ``node`` is exactly ``ic(u)`` of a variable reference (bare or
    scoped), else ``None``. ``ic(D(x))`` has no target."""
    if _op(node) != "ic":
        return None
    args = _args(node)
    return args[0] if len(args) == 1 and isinstance(args[0], str) else None


def start_value_reads(expr: Any) -> set[str]:
    """The unknowns whose starting value ``expr`` reads: the ``w`` of every
    ``ic(w)`` in it."""
    out: set[str] = set()
    for node in walk(expr):
        name = ic_target(node)
        if name is not None:
            out.add(name)
    return out


def solved_form(
    lhs: Any, rhs: Any, can_target: Callable[[str], bool] | None = None
) -> tuple[str, Any] | None:
    """``(u, e)`` when the equation ``lhs ~ rhs`` is in SOLVED FORM for ``u``
    (esm-spec §11.4.3): one side is exactly ``ic(u)``, ``can_target(u)`` holds
    (the caller's test that ``u`` is an unknown that is not an observed), and
    the other side ``e`` does not mention ``ic(u)``. The left-hand spelling is
    tried first. ``index(ic(u), k) ~ e`` is not in solved form."""
    for side, other in ((lhs, rhs), (rhs, lhs)):
        u = ic_target(side)
        if u is None or (can_target is not None and not can_target(u)):
            continue
        if u not in start_value_reads(other):
            return u, other
    return None


def explicit_initial_condition(
    lhs: Any, rhs: Any, can_target: Callable[[str], bool] | None = None
) -> tuple[str, Any] | None:
    """``(u, e)`` when ``lhs ~ rhs`` is an EXPLICIT initial condition (esm-spec
    §11.4.3): ``ic(u) ~ e`` or the mirrored ``e ~ ic(u)``, ``e`` mentioning no
    ``ic`` at all, and ``can_target(u)`` (``u`` not an observed; ``validate``,
    which cannot tell, passes none)."""
    for side, other in ((lhs, rhs), (rhs, lhs)):
        u = ic_target(side)
        if u is None or (can_target is not None and not can_target(u)):
            continue
        if not mentions_ic(other):
            return u, other
    return None


def ic_as_values(expr: Any) -> Any:
    """``expr`` (either spelling) with every ``ic(a)`` read as ``a``: a scope
    that binds each unknown's name to its starting value evaluates it as the
    starting values, and its index sets are the operands'."""
    if _op(expr) == "ic" and len(_args(expr)) == 1:
        return ic_as_values(_args(expr)[0])
    if isinstance(expr, ExprNode):
        from .expr_walk import map_children

        return map_children(expr, ic_as_values)
    if isinstance(expr, Mapping):
        return {k: ic_as_values(v) for k, v in expr.items()}
    if isinstance(expr, list):
        return [ic_as_values(v) for v in expr]
    return expr


def index_set_extent(entry: Any) -> int | None:
    """The extent of a declared index set: its ``size``, else the number of its
    ``members``; ``None`` when the document does not state it."""
    size = _field(entry, "size")
    if isinstance(size, int) and not isinstance(size, bool):
        return size
    members = _field(entry, "members")
    if isinstance(members, (list, tuple)):
        return len(members)
    return None


def load_time_extent(entry: Any) -> int | None:
    """The extent of an index set known at load (esm-spec §6.3): an
    ``interval`` whose ``size`` is an integer, or a ``categorical`` set's
    member count. ``None`` for every other kind (``derived``, ``ragged``) and
    for an interval whose size is not yet an integer. An interval sized by a
    metaparameter a data source's ``extent`` binds (§8.9.4) is not load-time
    either; that exclusion needs the document and is the caller's."""
    if _field(entry, "kind") not in ("interval", "categorical"):
        return None
    return index_set_extent(entry)


class _NotNumeric(Exception):
    pass


def _nested_dims(value: Any) -> tuple[int, ...] | None:
    """The per-axis lengths of a row-major nested array, or ``None`` when two
    sibling entries disagree (a ragged array). Raises :class:`_NotNumeric` for a
    leaf that is neither a number nor an array."""
    if isinstance(value, (list, tuple)):
        if not value:
            return (0,)
        inner = [_nested_dims(v) for v in value]
        if any(d is None or d != inner[0] for d in inner):
            return None
        return (len(value), *inner[0])
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return ()
    raise _NotNumeric


def inline_array_shape_fault(
    value: Any, axes: list[str] | tuple[str, ...], extents: list[int] | tuple[int, ...]
) -> str | None:
    """Why the inline array ``value`` does not match the declared shape
    ``axes`` with load-time ``extents`` (esm-spec §6.3: every array at nesting
    depth k has exactly extent(axis k+1) entries, and every entry at depth
    rank(shape) is a number), or ``None`` when it matches. A wrong extent, a
    wrong rank and a ragged array are all ``inline_array_shape_mismatch``."""
    shape = f"[{', '.join(axes)}]"
    try:
        dims = _nested_dims(value)
    except _NotNumeric:
        return f"inline array data holds an entry that is neither a number nor an array; it does not match the declared shape {shape}"
    if dims is None:
        return (
            f"inline array data is ragged; it does not match the declared shape {shape} "
            f"with extents [{', '.join(str(n) for n in extents)}]"
        )
    if len(dims) != len(extents):
        return (
            f"inline array data has rank {len(dims)} but the declared shape {shape} "
            f"has rank {len(extents)}"
        )
    for axis, got, want in zip(axes, dims, extents):
        if got != want:
            return (
                f"inline array data has extent {got} on axis '{axis}' but the declared "
                f"extent is {want}"
            )
    return None


def faq_range_bounds(name: str, spec: Any, index_sets: Any) -> tuple[int, int]:
    """Resolve one static FAQ range, including a contracted index."""
    if isinstance(spec, Mapping) and "from" in spec:
        entry = (index_sets or {}).get(spec["from"])
        n = index_set_extent(entry) if entry is not None else None
        if n is None:
            raise ValueError(f"output index {name!r}: index set {spec['from']!r} has no size")
        return (1, n)
    elif (
        isinstance(spec, (list, tuple))
        and len(spec) == 2
        and all(isinstance(b, int) and not isinstance(b, bool) for b in spec)
    ):
        return (int(spec[0]), int(spec[1]))
    else:
        raise ValueError(f"output index {name!r} has no static [lo, hi] range")


def faq_output_box(node: Any, index_sets: Any) -> list[tuple[int, int]] | None:
    """The 1-based inclusive ``(lo, hi)`` of each output index of ``node``, a
    ``faq`` with output indices, in ``output_idx`` order: a singleton ``1``,
    a literal ``[lo, hi]``, or ``[1, extent]`` of a declared index set. ``None`` when
    ``node`` is not such a ``faq``; :class:`ValueError` when a range has no
    static extent."""
    if _op(node) != "faq":
        return None
    out_idx = _slot(node, "output_idx", "output_idx")
    if not out_idx:
        return None
    ranges = _slot(node, "ranges", "ranges") or {}
    box: list[tuple[int, int]] = []
    for name in out_idx:
        if type(name) is int and name == 1:
            box.append((1, 1))
            continue
        spec = ranges.get(name) if isinstance(ranges, Mapping) else None
        box.append(faq_range_bounds(name, spec, index_sets))
    return box


def indexed_observed_extent_mismatch(
    name: str, shape: list[str] | None, frame: Any, index_sets: Any
) -> str | None:
    """Describe a mismatch when both the declared array and FAQ are dense and static."""
    if not shape or not index_sets:
        return None
    ranges = _slot(frame, "ranges", "ranges") or {}
    indices = _slot(frame, "output_idx", "output_idx") or []
    if len(indices) != len(shape):
        return None
    axes = list(shape)
    for index in indices:
        spec = ranges.get(index)
        if isinstance(spec, Mapping):
            if "from" not in spec or spec.get("of"):
                return None
            axes.append(spec["from"])
    if any(
        _field(index_sets.get(axis), "kind") not in ("interval", "categorical") for axis in axes
    ):
        return None
    declared = [index_set_extent(index_sets[axis]) for axis in shape]
    if None in declared:
        return None
    try:
        box = faq_output_box(frame, index_sets)
    except ValueError:
        return None
    if not box or any(lo != 1 for lo, _ in box):
        return None
    produced = [hi for _, hi in box]
    if produced == declared:
        return None
    return (
        f"array_shape_mismatch: '{name}' declares extents {declared}, but its defining faq "
        f"ranges over extents {produced} (esm-spec §6.3.1)"
    )


def _range_count(spec: Any, index_sets: Any) -> int | None:
    """How many values a ``faq`` range takes, or ``None`` when that is not static."""
    if isinstance(spec, Mapping):
        entry = None if spec.get("of") else (index_sets or {}).get(spec.get("from"))
        return index_set_extent(entry) if entry is not None else None
    if not isinstance(spec, (list, tuple)) or any(type(b) is not int for b in spec):
        return None
    start, step, stop = spec if len(spec) == 3 else (spec[0], 1, spec[-1])
    return len(range(start, stop + (1 if step > 0 else -1), step)) if step else None


def anonymous_extents(node: Any, index_sets: Any) -> list[int] | None:
    """The extents of ``node``, a ``faq`` with an output index over an inline range
    or an inline ``const`` array: an array with no index sets of its own, which
    aligns with others by position (esm-spec §4.3.4 rule 2). ``None`` for any
    other node, a ``faq`` over index sets (rule 1) included, and for one with an
    extent that is not static."""
    if _op(node) == "const":
        try:
            dims = _nested_dims(_slot(node, "value", "value"))
        except _NotNumeric:
            return None
        return list(dims) if dims else None
    indices = _slot(node, "output_idx", "output_idx") if _op(node) == "faq" else None
    if not indices:
        return None
    ranges = _slot(node, "ranges", "ranges") or {}
    specs = [None if type(name) is int else ranges.get(name) for name in indices]
    if all(isinstance(spec, Mapping) for spec in specs):
        return None
    extents = [
        1 if type(name) is int else _range_count(spec, index_sets)
        for name, spec in zip(indices, specs)
    ]
    return None if None in extents else extents


def anonymous_extent_mismatch(
    name: str, extents: Any, value: Any, index_sets: Any, elementwise: Any
) -> str | None:
    """Why ``value``, the right-hand side of an equation writing cells of ``name``
    over ``extents``, has no element for some cell, or no cell for some element: it
    is, or reads through the ops of ``elementwise``, an anonymous array
    (:func:`anonymous_extents`) with more axes, or with an extent that is neither
    the cells' nor 1. ``None`` when it has none."""
    # An expression may hold one object many times; it is asked about once.
    seen: set[int] = set()
    stack = [value]
    while stack:
        node = stack.pop()
        if id(node) in seen:
            continue
        seen.add(id(node))
        produced = anonymous_extents(node, index_sets)
        if produced is None:
            if _op(node) in elementwise:
                stack.extend(reversed(_args(node)))
        elif not set(produced) <= {1} and not (
            len(produced) <= len(extents)
            and all(n in (1, want) for n, want in zip(produced, extents))
        ):
            return (
                f"array_shape_mismatch: an equation for '{name}' writes cells over extents "
                f"{list(extents)}, but its right-hand side reads an array of extents {produced} "
                f"(esm-spec §4.3.4)"
            )
    return None


def written_extents(lhs: Any, shape: Any, index_sets: Any) -> list[int] | None:
    """The extents of the cells an equation's left-hand side writes: the
    ``shape`` of a variable written whole, the ranges of an indexed left-hand side,
    or ``None`` when they are not static."""
    if _op(lhs) != "faq":
        return list(shape) if shape else None
    ranges = _slot(lhs, "ranges", "ranges") or {}
    extents = [
        _range_count(ranges.get(name), index_sets)
        for name in _slot(lhs, "output_idx", "output_idx") or []
    ]
    return None if not extents or None in extents else extents


def cells_set(value: Any, extents: tuple[int, ...], index_sets: Any) -> list[int]:
    """The cells (0-based row-major offsets into a variable of ``extents``) an
    initial condition whose value side is ``value`` sets: the box of a ``faq``
    with output indices, else every cell (esm-spec §11.4.3, "Explicit initial
    conditions"). :class:`ValueError` for a box that does not fit."""
    if not extents:
        return [0]
    box = faq_output_box(value, index_sets)
    total = 1
    for n in extents:
        total *= n
    if box is None:
        return list(range(total))
    return box_offsets(box, extents)


def box_offsets(
    box: list[tuple[int, int]], extents: tuple[int, ...], subscripts: Iterable[Any] | None = None
) -> list[int]:
    """Row-major offsets for a 1-based inclusive box."""
    if len(box) != len(extents):
        raise ValueError(f"{len(box)} output indices for a {len(extents)}-D unknown")
    for (lo, hi), n in zip(box, extents):
        if lo < 1 or hi > n:
            raise ValueError(f"the output range [{lo}, {hi}] is outside 1..{n}")
    out: list[int] = []
    # Repeated subscripts share one loop coordinate (e.g. the diagonal).
    keys = list(subscripts) if subscripts is not None else list(range(len(box)))
    bounds = dict(zip(keys, box, strict=True))
    positions = {key: i for i, key in enumerate(bounds)}
    projection = [positions[key] for key in keys]
    for multi in product(*(range(lo, hi + 1) for lo, hi in bounds.values())):
        lin = 0
        for axis, n in zip(projection, extents):
            lin = lin * n + (multi[axis] - 1)
        out.append(lin)
    return out


def equation_shape(
    lhs: Any,
    rhs: Any,
    declared_axes: Callable[[str], Any],
    index_sets: Any,
) -> list[int]:
    """The extents of an equation's result (esm-spec §4.3.4): the union, by
    index-set name, of its sides' frames. A ``faq`` with output indices
    contributes its box, an operand consumed by ``index`` or by a ``faq``
    without output indices contributes none, ``ic(a)`` is ``a``'s frame, and a
    bare name its declared axes (``declared_axes(name)``). Its product is the
    equation's count of scalar equations; ``index(ic(u), k) ~ e`` is one."""
    frame: dict[Any, int] = {}

    def visit(e: Any) -> None:
        if isinstance(e, str):
            for ax in declared_axes(e) or ():
                if ax not in frame:
                    entry = (index_sets or {}).get(ax)
                    frame[ax] = (index_set_extent(entry) if entry is not None else None) or 1
            return
        op = _op(e)
        if op is None or op == "index":
            return
        if op == "faq":
            box = faq_output_box(e, index_sets)
            ranges = _slot(e, "ranges", "ranges") or {}
            for name, (lo, hi) in zip(_slot(e, "output_idx", "output_idx") or (), box or ()):
                spec = ranges.get(name)
                key = spec["from"] if isinstance(spec, Mapping) and "from" in spec else (lo, hi)
                frame.setdefault(key, max(hi - lo + 1, 0))
            return
        for a in _args(e):
            visit(a)

    visit(lhs)
    visit(rhs)
    return list(frame.values())


@dataclass(frozen=True)
class _UnknownClasses:
    """What the equations of one model node say about its unknowns: the one
    computation behind the accessors below."""

    #: The equations that are not initialization equations.
    equations: list[Any]
    unknowns: set[str]
    states: set[str]
    #: Each observed unknown's first defining right-hand side, over both
    #: left-hand spellings and over the bare one alone.
    definitions: dict[str, Any]
    bare_definitions: dict[str, Any]


#: The classes already computed in the enclosing :func:`reading_unchanged_models`
#: block, by model node identity; each entry keeps its model alive.
_CLASSES: ContextVar[dict[int, tuple[Any, _UnknownClasses]] | None] = ContextVar(
    "unknown_classes", default=None
)


@contextlib.contextmanager
def reading_unchanged_models() -> Iterator[None]:
    """While active, each model node is classified once however often its
    unknowns are asked for. For a pass that only reads: no model it asks about
    may be edited before the block ends, and nothing outlives it."""
    if _CLASSES.get() is not None:
        yield
        return
    token = _CLASSES.set({})
    try:
        yield
    finally:
        _CLASSES.reset(token)


def _unknown_classes(model: Any) -> _UnknownClasses:
    known = _CLASSES.get()
    if known is None:
        return _classify_unknowns(model)
    if id(model) not in known:
        known[id(model)] = (model, _classify_unknowns(model))
    return known[id(model)][1]


def _classify_unknowns(model: Any) -> _UnknownClasses:
    equations = _field(model, "equations", []) or []
    if not isinstance(equations, (list, tuple)):
        equations = []
    equations = [eq for eq in equations if not is_initial_condition(eq)]
    declared = set(unknowns(model))
    states: set[str] = set()
    for equation in equations:
        states |= _derivative_targets(_lhs(equation)) & declared
    definitions: dict[str, Any] = {}
    bare_definitions: dict[str, Any] = {}
    for equation in equations:
        lhs = _lhs(equation)
        name = _base_name(lhs)
        if name is None or name not in declared or name in states:
            continue
        definitions.setdefault(name, in_left_hand_frame(lhs, _rhs(equation)))
        if isinstance(lhs, str):
            bare_definitions.setdefault(name, _rhs(equation))
    return _UnknownClasses(equations, declared, states, definitions, bare_definitions)


def ode_states(model: Any) -> list[str]:
    """Unknowns appearing under ``D(·, t)`` on some equation LHS (esm-spec
    §6.3.1), sorted."""
    return sorted(_unknown_classes(model).states)


def is_ode_state(model: Any, name: str) -> bool:
    """Membership test for :func:`ode_states` — the replacement for every
    ``variable.type == "state"`` branch."""
    declared = _variables(model).get(name)
    if declared is None or _var_type(declared) != "unknown":
        return False
    return any(name in _derivative_targets(_lhs(eq)) for eq in _equations(model))


def observed_definitions(model: Any, bare_only: bool = False) -> dict[str, Any]:
    """Map each observed unknown to its DEFINING equation's RHS, as
    :func:`in_left_hand_frame` gives it.

    An observed unknown is one an equation defines with a bare-variable LHS;
    its definition lives in the model's ``equations`` (esm-spec §6.3.1), and
    this function reads it from there. The FIRST defining equation wins, so classification does not
    depend on equation order for the *set* it returns.

    An indexed LHS (``y[i] ~ f(i)``, the arrayed-observed form) defines its base
    array, so it is credited here too: its cadence must resolve through its RHS
    exactly as a scalar observed's does, and refusing to credit it would seed a
    const-backed geometry array CONTINUOUS and stop it folding. Pass
    ``bare_only`` to restrict to the strict ``y ~ f(…)`` form — see
    :func:`inlined_unknowns` for what that distinction is for.
    """
    classes = _unknown_classes(model)
    return dict(classes.bare_definitions if bare_only else classes.definitions)


def inlined_unknowns(model: Any) -> list[str]:
    """The observed unknowns whose defining LHS is a BARE VARIABLE, sorted.

    This is the strict ``y ~ f(…)`` form of esm-spec §6.3.1, and it is the one
    that is *eliminable by inlining*: the definition is substituted into its
    consumers and the unknown contributes no output of its own. An ARRAYED
    definition (``y[i] ~ f(i)``) is observed too — :func:`observed_definitions`
    credits it, so its cadence still resolves through its RHS — but it
    materializes into a buffer its consumers index rather than being inlined,
    which is why the cadence pass reports it as an output buffer and this set
    does not include it.
    """
    return sorted(n for n, _rhs in observed_definitions(model, bare_only=True).items())


def observed_unknowns(model: Any) -> list[str]:
    """Unknowns defined by a bare-variable LHS (``y ~ f(…)``) — eliminable,
    materializable (esm-spec §6.3.1), sorted."""
    return sorted(observed_definitions(model))


def is_observed_unknown(model: Any, name: str) -> bool:
    """Membership test for :func:`observed_unknowns`."""
    return name in observed_definitions(model)


def algebraic_unknowns(model: Any) -> list[str]:
    """Unknowns constrained only implicitly (``H*H*SO4 ~ Ksp``), sorted.

    Defined as the complement, which is what makes the three sets a partition by
    construction rather than by coincidence.
    """
    classes = _unknown_classes(model)
    return sorted(classes.unknowns - classes.states - classes.definitions.keys())


# === Parameters ============================================================


def _update_rules(var: Any) -> list[Any]:
    """A parameter's update rules as a list: ``[]`` for no update, ``[rule]`` for
    the single-rule object form, and the rules themselves for the array form."""
    update = _update(var)
    if update is None:
        return []
    if isinstance(update, (list, tuple)):
        return list(update)
    return [update]


def _update_kind(rule: Any) -> str | None:
    kind = _field(rule, "kind")
    return kind if isinstance(kind, str) else None


def _is_parameter(model: Any, name: str) -> bool:
    var = _variables(model).get(name)
    return var is not None and _var_type(var) == "parameter"


def is_brownian_parameter(model: Any, name: str) -> bool:
    """Membership test for :func:`brownian_parameters`."""
    if not _is_parameter(model, name):
        return False
    return any(_update_kind(r) == "wiener" for r in _update_rules(_variables(model)[name]))


def brownian_parameters(model: Any) -> list[str]:
    """Parameters whose ``update.kind`` is ``"wiener"`` — the SDE noise sources
    (esm-spec §6.3.1), sorted.

    With an update ARRAY a parameter is Brownian iff ANY rule is ``wiener``. The
    schema forbids ``wiener`` inside an array (a driving noise process is the
    parameter's whole value), so in practice an array means discrete; the test is
    written over all the rules anyway rather than assuming the schema held.
    """
    return sorted(n for n in parameters(model) if is_brownian_parameter(model, n))


def is_discrete_parameter(model: Any, name: str) -> bool:
    """Membership test for :func:`discrete_parameters`."""
    if not _is_parameter(model, name):
        return False
    rules = _update_rules(_variables(model)[name])
    return bool(rules) and not any(_update_kind(r) == "wiener" for r in rules)


def discrete_parameters(model: Any) -> list[str]:
    """Parameters carrying any update OTHER than ``wiener`` — piecewise-constant
    between refreshes (esm-spec §6.3.1), sorted."""
    return sorted(n for n in parameters(model) if is_discrete_parameter(model, n))


def sampled_parameters(model: Any) -> list[str]:
    """Parameters with a ``distribution`` and no ``update`` — drawn once at
    setup (esm-spec §6.3.1), sorted."""
    variables = _variables(model)
    return sorted(
        n
        for n in parameters(model)
        if _distribution(variables[n]) is not None and not _update_rules(variables[n])
    )


def constant_parameters(model: Any) -> list[str]:
    """Parameters with neither a ``distribution`` nor an ``update`` — plain
    constants (esm-spec §6.3.1), sorted."""
    variables = _variables(model)
    return sorted(
        n
        for n in parameters(model)
        if _distribution(variables[n]) is None and not _update_rules(variables[n])
    )


# === System kind ===========================================================


def _has_time_derivative_equation(model: Any) -> bool:
    return any(_derivative_targets(_lhs(eq)) for eq in _equations(model))


def system_kind(model: Any) -> str:
    """Derive the model's MTK system kind (esm-spec §6.3.1).

    Three rows tested IN ORDER, first match wins — the order is normative:

    1. any Brownian parameter → ``"sde"``;
    2. no time-derivative equation at all → ``"nonlinear"``;
    3. otherwise → ``"ode"``.

    Spatial derivatives do not affect the kind (there is no ``"pde"`` kind).
    A binding uses this derivation whenever the ``system_kind`` FIELD is absent
    (or declares the deprecated ``"pde"``), and reports ``system_kind_mismatch``
    when a present field contradicts it.
    """
    if brownian_parameters(model):
        return "sde"
    if not _has_time_derivative_equation(model):
        return "nonlinear"
    return "ode"


def declared_system_kind(model: Any) -> str | None:
    """The model's explicit ``system_kind`` field, or None when absent. Compare
    against :func:`system_kind` to detect ``system_kind_mismatch``.

    The deprecated value ``"pde"`` counts as absent (esm 2.4.0): it returns
    None, so it never reports a mismatch and never overrides the derivation."""
    declared = _field(model, "system_kind")
    if not isinstance(declared, str) or declared == DEPRECATED_SYSTEM_KIND_VALUE:
        return None
    return declared


def effective_system_kind(model: Any) -> str:
    """The kind a caller choosing a solver should act on: the declared
    ``system_kind`` field when the document states one, otherwise the §6.3.1
    derivation.

    This is the composition ``declared ?? derived`` of the other two members of
    the family (API_SPEC.md §8 item 11) — the third of three distinct questions:

    * :func:`system_kind` — what the model's CONTENT implies (always answers);
    * :func:`declared_system_kind` — what the document SAYS, or ``None``;
    * :func:`effective_system_kind` — what to actually DO (always answers).

    It deliberately does not diagnose disagreement between the two: a declared
    field that contradicts the derivation is reported as
    ``system_kind_mismatch`` by :func:`~earthsci_ast.validation.validate`, and a
    caller that has already validated its document wants one answer, not a
    second copy of the check.
    """
    return declared_system_kind(model) or system_kind(model)


# === Partition assertion + document traversal ==============================


def assert_partitions(model: Any) -> None:
    """Assert the §6.3.1 invariant: the three unknown sets partition the
    unknowns and the four parameter sets partition the parameters, disjointly
    and exhaustively. Raises :class:`ClassificationError` otherwise.

    The spec states these ARE partitions; a binding that derives rather than
    declares them can break the property silently, so it is checked rather than
    assumed.
    """
    for label, whole, parts in (
        (
            "unknowns",
            set(unknowns(model)),
            (ode_states(model), observed_unknowns(model), algebraic_unknowns(model)),
        ),
        (
            "parameters",
            set(parameters(model)),
            (
                brownian_parameters(model),
                discrete_parameters(model),
                sampled_parameters(model),
                constant_parameters(model),
            ),
        ),
    ):
        seen: set[str] = set()
        for part in parts:
            overlap = seen & set(part)
            if overlap:
                raise ClassificationError(
                    f"the {label} sets are not disjoint: {sorted(overlap)} appears twice"
                )
            seen |= set(part)
        if seen != whole:
            raise ClassificationError(
                f"the {label} sets do not cover the {label}: "
                f"missing={sorted(whole - seen)}, extra={sorted(seen - whole)}"
            )


def model_nodes(document: Any, _prefix: str = "") -> Iterator[tuple[str, Any]]:
    """Yield ``(dot_path, model_node)`` for every model in a document, INCLUDING
    nested subsystems, so classification can be reported per model node.

    Classification is a property of one model node. A binding that flattens the
    document first and classifies once returns a single merged answer, which the
    ``subsystem_scope`` conformance fixture rejects.
    """
    models = _field(document, "models", {}) or {}
    if isinstance(models, Mapping):
        for name, model in models.items():
            path = f"{_prefix}{name}"
            yield path, model
            yield from _subsystem_nodes(model, f"{path}.")


def _subsystem_nodes(model: Any, prefix: str) -> Iterator[tuple[str, Any]]:
    subsystems = _field(model, "subsystems", {}) or {}
    if not isinstance(subsystems, Mapping):
        return
    for name, sub in subsystems.items():
        # A `{"ref": ...}` placeholder is not a model node until it is resolved,
        # and a data source is not a component at all from 1.0.0.
        if isinstance(sub, Mapping) and set(sub) <= {"ref"}:
            continue
        if not (_field(sub, "variables") or _field(sub, "equations")):
            continue
        path = f"{prefix}{name}"
        yield path, sub
        yield from _subsystem_nodes(sub, f"{path}.")
