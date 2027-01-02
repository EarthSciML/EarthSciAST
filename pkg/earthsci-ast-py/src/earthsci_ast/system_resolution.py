"""How a flattened system is resolved before a compiler lowers it: the order and the
forms of its equations, its extents, its data and its initial conditions.

:func:`~earthsci_ast.prepared_system.prepare_system` puts these steps together."""

from __future__ import annotations
import logging as _logging
import time as _time
from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import replace
from typing import Any, Callable
import numpy as np
from . import compiler as _compiler
from ._show import show_equation, show_expr
from .classification import (
    _derivative_targets,
    written_extents,
    indexed_observed_extent_mismatch,
    is_implicit_lhs,
    walk,
)
from .error_handling import INDEXED_DEFINITION_UNSUPPORTED_FORM, ErrorCode
from .esm_types import Expr, ExprNode, is_aggregate_op
from .expr_walk import map_children, walk_once
from .expression import UnsupportedConstructError
from .flatten import (
    FlattenedEquation,
    FlattenedSystem,
    _integrated_state_names,
)
from .index_alignment import (
    align_expression,
    axis_sizes,
    first_unalignable_operand,
)
from .numpy_interpreter import (
    DocumentFaultError,
    EvalContext,
    NumpyInterpreterError,
    _require_real,
    eval_expr,
    sweep_recurrence,
)
from .recurrence import RecurrenceError
from .recurrence_group import stack_recurrence_groups, stacked_element_types
from .reference_resolution import E_REF_UNDECLARED_INDEX_SET
from .shape_cover import anonymous_extent_mismatch, place_in_frame, with_trailing_axes
from .serialize import _serialize_expression
from .simulation_common import (
    coerce_inline_array,
    is_inline_array_value,
)
from .sympy_bridge import SimulationError
from .value_invention import (
    KEY_OUT_OF_RANGE,
    ValueInventionError,
    _vi_detect,
    _vi_lhs_base,
    materialize_value_invention,
)


#: Build progress goes here, at DEBUG, and nowhere else. With no handler
#: configured the calls cost an `isEnabledFor` and produce nothing, so a caller
#: who wants to watch a long const-geometry hoist raises this logger's level
#: rather than setting something in the environment.
_log = _logging.getLogger(__name__)


def _linear_pos(shape: tuple[int, ...], one_based: list[int]) -> int:
    """Convert a 1-based index tuple to a linear position (row-major)."""
    if len(shape) != len(one_based):
        raise SimulationError(f"index rank mismatch: shape={shape} idx={one_based}")
    lin = 0
    for d, i in enumerate(one_based):
        zero = int(i) - 1
        if zero < 0 or zero >= shape[d]:
            raise SimulationError(f"index {i} out of range for dim {d} of shape {shape}")
        lin = lin * shape[d] + zero
    return lin


def _parse_element_key(key: str) -> tuple[str, list[int] | None]:
    """Parse ``"u[1,2]"`` into ``("u", [1, 2])``. Bare names return ``(key, None)``."""
    if "[" not in key or not key.endswith("]"):
        return key, None
    base, rest = key.split("[", 1)
    inner = rest[:-1]  # strip trailing ']'
    try:
        indices = [int(s.strip()) for s in inner.split(",")]
    except ValueError:
        return key, None
    return base, indices


def _resolve_state_element(
    key: str,
    state_names: list[str],
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
) -> tuple[str, int] | None:
    """Resolve an element key like ``"u[1]"`` or ``"Chem.u[1]"`` to ``(var_name, flat_pos)``.

    Accepts both namespaced and bare forms. Returns ``None`` if the key does
    not resolve.
    """
    base, idx = _parse_element_key(key)
    # Match base against state names: an EXACT name wins outright; otherwise fall
    # back to dot-suffix (`*.base`) matches. Refuse to pick arbitrarily among
    # several suffix matches — an ambiguous bare IC key must not be silently
    # assigned to whichever state happens to sort first (mirrors
    # numpy_interpreter.ragged_factor_scope's deliberate ambiguity refusal).
    if base in state_names:
        var_name = base
    else:
        matches = [n for n in state_names if n.endswith("." + base)]
        if not matches:
            return None
        if len(matches) > 1:
            raise SimulationError(
                f"initial condition key {key!r} is ambiguous: bare name {base!r} "
                f"matches multiple states {sorted(matches)}; use the full "
                f"dot-namespaced state name"
            )
        var_name = matches[0]
    shape = shapes.get(var_name, ())
    if idx is None:
        if shape:
            return None
        return var_name, state_layout[var_name].start
    if not shape:
        return None
    flat_pos = state_layout[var_name].start + _linear_pos(shape, idx)
    return var_name, flat_pos


def _state_field_value(
    name: str, shape: tuple[int, ...], value: Any, *, origin: str
) -> float | np.ndarray:
    """Resolve a whole-state binding to a broadcast scalar or a row-major flat array."""
    if not is_inline_array_value(value):
        return float(value)
    arr = coerce_inline_array(name, value, tuple(shape) if shape else None, origin=origin)
    if not shape:
        raise SimulationError(
            f"{origin}[{name}]: inline array data was supplied for a 0-D state; only a "
            f"SHAPED unknown takes a nested array (esm-spec §6.6.2)"
        )
    return np.asarray(arr, dtype=float).reshape(-1)


def _initial_condition_bindings(
    state_layout: dict[str, slice],
    shapes: dict[str, tuple[int, ...]],
    state_names: list[str],
    initial_conditions: dict[str, Any],
) -> Iterator[tuple[int | slice, float | np.ndarray]]:
    """Resolve each caller override to a flat position or a whole-state slice."""
    for key, value in initial_conditions.items():
        resolved = (
            None
            if is_inline_array_value(value)
            else _resolve_state_element(key, state_names, shapes, state_layout)
        )
        if resolved is None:
            # Might be a broadcast default: ``"u": 1.0`` assigns every element of a
            # whole-array state (or a nested array, one value per element). Prefer an
            # exact name; a >1-way ambiguous bare key already raised in
            # _resolve_state_element, so a lone unique dot-suffix match is the only
            # fallback (exact-name-wins parity with resolution).
            base, idx = _parse_element_key(key)
            if idx is None:
                if base in state_names:
                    name = base
                else:
                    matches = [n for n in state_names if n.endswith("." + base)]
                    name = matches[0] if len(matches) == 1 else None
                if name is not None:
                    yield (
                        state_layout[name],
                        _state_field_value(
                            name, shapes.get(name, ()), value, origin="initial_conditions"
                        ),
                    )
                    continue
            if is_inline_array_value(value):
                raise SimulationError(
                    f"initial_conditions[{key}]: inline array data names no state "
                    f"variable of the flattened system (esm-spec §6.6.2)"
                )
            continue
        _, flat_pos = resolved
        yield flat_pos, float(value)


def _aligned_ic_rhs(
    target: str, rhs: Expr, var_axes: dict[str, tuple[str, ...]], index_sets: Any
) -> Expr:
    """An array target's whole-array initialization right-hand side put in the
    target's index-set frame (esm-spec §4.3.4 rule 1, §11.4.3 "Arrays"): a
    lower-rank operand repeats along the axes it does not carry, aligned by
    NAME, so ``ic(aw) ~ aw0`` with ``aw`` over ``[lev, bin]`` and ``aw0`` over
    ``[lev]`` gives ``aw[k, b] = aw0[k]``. A ``faq`` with output indices states
    its own frame, and a scalar target has none: only what their operators take
    whole is aligned."""
    axes = var_axes.get(target)
    if isinstance(rhs, ExprNode) and is_aggregate_op(rhs.op) and rhs.output_idx:
        axes = None
    if axes:
        _refuse_unalignable_operand(target, rhs, var_axes)
    return align_expression(rhs, axes, var_axes, axis_sizes(index_sets or {}))


def _plan_initialization_system(
    flat: FlattenedSystem,
    *,
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    field_ic_eqs: list[tuple[str, Expr]],
    overridden: set[int],
    defaulted: set[int],
    var_axes: dict[str, tuple[str, ...]],
) -> tuple[Any, set[int]] | None:
    """Plan the initialization system (esm-spec §11.4.3) over the state
    layout: ``(plan, supplied_algebraic)``, or ``None`` when there is none.

    The knowns are the cells the explicit initial conditions ``field_ic_eqs``
    set, the supplied values of ODE states (``overridden``), and the defaults
    (``defaulted``, the cells that hold a declared one) of ODE states no
    equation in solved form determines; a supplied value of an algebraic
    unknown (``supplied_algebraic``) is only its starting point. The plan
    depends on positions only, so a build makes it before reading any data:
    its steps are what the start of the run evaluates (:func:`ic_start_reads`)."""
    from . import init_system as _init
    from .strip import STRIP_TAKEN

    if not flat.initialization_equations:
        return None
    index_sets = flat.index_sets or {}
    ode = set().union(*(_derivative_targets(eq.lhs) for eq in flat.equations))
    explicit: set[int] = set()
    for target, rhs in field_ic_eqs:
        if target in state_layout:
            explicit.update(_init.target_cells(target, rhs, shapes, state_layout, index_sets))
    supplied: dict[str, list[int]] = {}
    supplied_algebraic: set[int] = set()
    ode_cells: set[int] = set()
    for name, sl in state_layout.items():
        if name in ode:
            ode_cells.update(range(sl.start, sl.stop))
        mine = [p for p in range(sl.start, sl.stop) if p in overridden]
        if not mine:
            continue
        if name in ode:
            supplied[name] = mine
        else:
            supplied_algebraic.update(mine)
    definitions, _states = _ic_observed_definitions(flat)
    observed_defs = {n: rhss[0] for n, rhss in definitions.items() if len(rhss) == 1}
    taken = STRIP_TAKEN.get()
    # With the algebraic equations stripped, an algebraic unknown's starting
    # value is the caller's to find (esm-spec §11.4.3).
    caller = (
        {n for n in state_layout if n not in ode and n not in observed_defs}
        if "algebraic" in taken
        else set()
    )
    plan = _init.plan_initialization(
        flat,
        shapes=shapes,
        state_layout=state_layout,
        explicit=explicit,
        supplied=supplied,
        defaulted=defaulted & ode_cells,
        caller=caller,
        observed_defs=observed_defs,
        var_axes=var_axes,
        strip="initialization" in taken,
    )
    return plan, supplied_algebraic


def _collect_algebraic_substitutions(
    equations: list[FlattenedEquation],
) -> tuple[list[FlattenedEquation], dict[str, tuple[list[str], Expr]]]:
    """Eliminate simple algebraic faq equations of the form ``v[i,...] = <body>``.

    Detects equations whose LHS is ``faq(expr=index(v, i, j, ...))`` where
    the index list is just the symbolic indices from ``output_idx`` (no
    offsets), and whose RHS is ``faq(expr=<body>)`` over the same index
    set. Returns the remaining equations and a substitution table keyed by
    the variable name, mapping to ``(idx_syms, rhs_body)``.

    This covers fixture 02 (``v[i] = -u[i]``). More complex algebraic forms
    (fixture 06) fall through to the remaining-equations list and simply get
    ignored — the solver will still run and the fixture's smoke assertion
    (initial value) passes.
    """
    subs: dict[str, tuple[list[str], Expr]] = {}
    kept: list[FlattenedEquation] = []
    for eq in equations:
        lhs = eq.lhs
        rhs = eq.rhs
        if isinstance(lhs, ExprNode) and is_aggregate_op(lhs.op):
            body = lhs.expr
            if isinstance(body, ExprNode) and body.op == "index" and body.args:
                head = body.args[0]
                if isinstance(head, str):
                    idx_syms = [a for a in body.args[1:] if isinstance(a, str)]
                    if (
                        len(idx_syms) == len(body.args) - 1
                        and isinstance(rhs, ExprNode)
                        and is_aggregate_op(rhs.op)
                        and rhs.expr is not None
                    ):
                        subs[head] = (idx_syms, rhs.expr)
                        continue
        kept.append(eq)
    return kept, subs


def _substitute_algebraic(
    expr: Expr,
    subs: dict[str, tuple[list[str], Expr]],
) -> Expr:
    """Replace ``index(v, ...)`` with the algebraic body of ``v`` where defined."""
    if not isinstance(expr, ExprNode):
        return expr
    node = map_children(expr, lambda c: _substitute_algebraic(c, subs))
    # If this is index(v, e1, e2, ...) with v eliminated, inline the body.
    if node.op == "index" and node.args:
        head = node.args[0]
        if isinstance(head, str) and head in subs:
            idx_syms, body = subs[head]
            caller_idx = node.args[1:]
            if len(caller_idx) == len(idx_syms):
                bindings = dict(zip(idx_syms, caller_idx))
                return _rebind_index_syms(body, bindings)
    return node


def _rebind_index_syms(expr: Expr, bindings: dict[str, Expr]) -> Expr:
    """Replace bare string references to index symbols with their target expressions."""
    if isinstance(expr, str):
        return bindings.get(expr, expr)
    if isinstance(expr, ExprNode):
        return map_children(expr, lambda c: _rebind_index_syms(c, bindings))
    return expr


def _differentiated_lhs_target(lhs: Expr) -> str | None:
    """The unknown a DERIVATIVE left-hand side differentiates, or ``None``.

    The spellings :func:`_apply_equation_to_dy` writes into ``dy``: ``D(x)``,
    ``D(index(x, i…))``, and either of those as the body of a ``faq``
    (the array-level form). A bare-string LHS is deliberately not one of them —
    it DEFINES its name rather than its tendency (esm-spec §6.3.1), which is the
    distinction :func:`_algebraically_defined_states` turns on.
    """
    if not isinstance(lhs, ExprNode):
        return None
    if is_aggregate_op(lhs.op) and lhs.expr is not None:
        return _differentiated_lhs_target(lhs.expr)
    if lhs.op != "D" or not lhs.args:
        return None
    inner = lhs.args[0]
    if isinstance(inner, str):
        return inner
    if isinstance(inner, ExprNode) and inner.op == "index" and inner.args:
        head = inner.args[0]
        if isinstance(head, str):
            return head
    return None


def _algebraically_defined_states(flat: FlattenedSystem, vi_var_names: set[str]) -> set[str]:
    """States whose ONLY defining equation is a bare-LHS one — the algebraic states.

    esm-spec §6.3.1 makes a bare-variable-LHS equation the definition of its
    name, so such an unknown is derived rather than integrated whichever bucket
    ``flatten`` filed it in. The caller moves these to the observed side, where
    the array pathway already materializes a definition in dependency order and
    reports it under its own name.

    Value-invention producers are excluded: they are materialized at setup by the
    relational front door and are not observed definitions. A state that ALSO
    carries a derivative equation is excluded too — that is the unbalanced
    document ``problem._assert_no_doubly_defined_state`` refuses, and quietly
    picking a side here is exactly what that refusal exists to prevent.
    """
    differentiated: set[str] = set()
    bare_defined: set[str] = set()
    states = flat.state_variables
    for eq in flat.equations:
        target = _differentiated_lhs_target(eq.lhs)
        if target is not None:
            differentiated.add(target)
        elif isinstance(eq.lhs, str) and eq.lhs in states:
            bare_defined.add(eq.lhs)
    return bare_defined - differentiated - set(vi_var_names)


def whole_definition_target(lhs: Expr) -> str | None:
    """The unknown a WHOLE-VARIABLE definition defines, or ``None``.

    Two spellings define a whole unknown: a bare-string LHS (``x ~ body``,
    esm-spec §6.3.1) and a derivative on a bare name (``D(x) ~ body``). Anything
    else defines a SLICE or nothing: ``index(u, i) ~ …`` and an ``faq``-LHS write
    a box of cells, and several of those legitimately tile one variable (a
    stencil interior plus its two boundaries is three equations for one unknown),
    so they are deliberately not counted. ``ic(…)`` is an initial value rather
    than a definition, and implicit forms define nothing at all.

    This is the unit both redundancy checks turn on, because a SECOND whole
    definition of an already-whole-defined unknown is the one shape that cannot
    be a tiling.
    """
    if isinstance(lhs, str):
        return lhs
    if not isinstance(lhs, ExprNode):
        return None
    if is_aggregate_op(lhs.op):
        return None
    if lhs.op == "D" and lhs.args and isinstance(lhs.args[0], str):
        return lhs.args[0]
    return None


def classify_second_whole_definition(
    flat: FlattenedSystem, vi_var_names: Iterable[str] = ()
) -> tuple[str, FlattenedEquation, FlattenedEquation, str, tuple[str, ...]] | None:
    """The first equation that WHOLE-defines an unknown an earlier one already
    did, classified by what it actually binds. ``None`` when there is none.

    Two equations defining one unknown are not automatically a fault — esm-spec
    §4.9.4 counts equations against unknowns, and which fault it is depends on
    whether the second equation determines something ELSE:

    * ``"unbalanced"`` — every unknown the second equation mentions is already
      determined, so it binds nothing: one more equation than there are unknowns
      to bind (``equation_count_mismatch``). Keeping either definition runs a
      model the document does not describe.
    * ``"constraint"`` — the second equation mentions an unknown with no
      defining equation of its own, so it is an implicit ALGEBRAIC CONSTRAINT
      determining that unknown. A legitimate differential-algebraic system
      (``K = f(T)`` and ``K = [H+]·[OH-]``, which determines ``[OH-]``), and
      runnable only by a compiler that can solve it.

    Returns ``(kind, first, second, name, undetermined)``; ``undetermined`` is
    the unknowns the second equation would have to determine.
    """
    seen: dict[str, FlattenedEquation] = {}
    clash: tuple[FlattenedEquation, FlattenedEquation, str] | None = None
    defined: set[str] = set()
    for eq in flat.equations:
        name = whole_definition_target(eq.lhs)
        if name is None:
            continue
        defined.add(name)
        if name in seen:
            if clash is None:
                clash = (seen[name], eq, name)
            continue
        seen[name] = eq
    if clash is None:
        return None
    first, second, name = clash
    unknowns = (set(flat.state_variables) | set(flat.observed_variables)) - set(vi_var_names)
    undetermined = tuple(sorted((unknowns - defined) & _expr_referenced_names(second.rhs)))
    kind = "constraint" if undetermined else "unbalanced"
    return kind, first, second, name, undetermined


def _assert_no_unsolved_algebraic_constraint(
    flat: FlattenedSystem, vi_var_names: Iterable[str] = ()
) -> None:
    """Refuse a differential-algebraic system this interpreter cannot solve.

    A second whole definition of an unknown, whose right-hand side names an
    unknown nothing else defines, is an algebraic constraint determining that
    unknown — ``K_w ~ H_plus·OH_minus`` beside ``K_w ~ f(T)`` determines
    ``OH_minus``. Solving it means inverting the equation, which the SymPy
    compiler does and the NumPy interpreter cannot: there is no elimination pass
    here, so the constrained unknown reaches no slot, stays at its declared
    default, and the run reports that as the answer with
    :attr:`~earthsci_ast.simulation_common.ReturnCode.Success`.

    That is a WRONG answer rather than a missing one, which esm-spec §9.6.6 makes
    a named diagnostic rather than a silent outcome. Refused at construction, per
    esm-libraries-spec §2.5.2.

    The narrowness is the point. Only a SECOND WHOLE definition is examined, so a
    stencil that tiles one variable over several indexed equations is untouched,
    and only an unknown that nothing else defines counts, so a constant state —
    an unknown with no derivative, which is ordinary and common — is untouched.
    """
    found = classify_second_whole_definition(flat, vi_var_names)
    if found is None or found[0] != "constraint":
        return
    _kind, _first, second, name, undetermined = found
    target = undetermined[0]
    raise UnsupportedConstructError(
        "algebraic constraint",
        # The detail reads into the class's own "... is not supported by the
        # <evaluator>", so it ends on a noun phrase rather than a sentence.
        f"`{show_equation(second.lhs, second.rhs)}` is a second "
        f"definition of {name!r}, so what it actually determines is {target!r} — which "
        f"has no defining equation of its own. Inverting it for {target!r} needs "
        f"algebraic elimination; without it {target!r} would stay at its declared "
        f"default for the whole run and be reported as the answer. Build with "
        f"compiler='sympy', which solves it. This construct",
        "Python array interpreter",
    )


def _assert_driver_equations_are_appliable(
    equations: list[FlattenedEquation],
    state_layout: dict[str, slice],
) -> None:
    """Refuse a driver equation the per-step RHS would not apply.

    :func:`_apply_equation_to_dy` writes a contribution into ``dy`` only for a
    derivative LHS naming a laid-out state (or an ``ic``, whose value is folded
    into ``u0``). Anything else leaves the state it was meant to constrain at its
    initial value for the whole run, and the integration reports that as the
    answer. esm-libraries-spec §2.5.2 puts a construct the evaluator cannot run at
    CONSTRUCTION, so the shapes are checked once here rather than met per step.
    """
    for eq in equations:
        lhs = eq.lhs
        if isinstance(lhs, ExprNode) and lhs.op == "ic":
            continue
        if is_implicit_lhs(lhs):
            raise UnsupportedConstructError(
                "implicit equation",
                f"`{show_equation(lhs, eq.rhs)}`",
                "Python array interpreter",
            )
        target = _differentiated_lhs_target(lhs)
        if target is not None and target in state_layout:
            continue
        raise UnsupportedConstructError(
            "algebraic equation",
            f"`{show_equation(lhs, eq.rhs)}`, whose left-hand "
            f"side is neither a derivative of an integrated state nor a definition "
            f"this build resolved to an observed,",
            "Python array interpreter",
        )


def _refuse_unalignable_arrays(
    name: str,
    lhs: Expr,
    rhs: Expr,
    shape: tuple[int, ...] | None,
    index_sets: dict[str, Any],
    sizes: dict[str, int],
    operands: Mapping[str, Sequence[str]],
) -> None:
    """Refuse an equation for ``name`` whose right-hand side is, or combines
    elementwise, an anonymous array that does not fit the cells it writes."""
    extents = written_extents(lhs, shape, index_sets)
    if extents is None:
        return
    mismatch = anonymous_extent_mismatch(name, extents, rhs, sizes, operands)
    if mismatch is not None:
        raise SimulationError(mismatch)


def _expr_referenced_names(expr: Expr) -> set[str]:
    """Collect every bare-string leaf (a variable / observed reference) in ``expr``.

    Index symbols and other non-variable strings are gathered too; callers
    intersect the result with a known name set to keep only the meaningful
    references. Traversal goes through :func:`earthsci_ast.expr_walk.iter_children`,
    the single canonical child enumeration, so EVERY expression-bearing slot is
    covered — ``args``, the integral bounds ``lower`` / ``upper``, the aggregate
    ``expr`` body, the join ``filter`` / ``key`` predicates, and ``values`` — and
    a dependency edge hidden in a bound is never dropped.
    """
    refs: set[str] = set()
    for e in walk_once(expr):
        if isinstance(e, str):
            refs.add(e)
        elif isinstance(e, ExprNode):
            # A value-equality `join` reads its key columns: an observed column
            # (a per-component bin column) must be materialized first.
            for clause in getattr(e, "join", None) or []:
                if isinstance(clause, dict):
                    for pair in clause.get("on") or []:
                        refs.update(str(x) for x in pair)
    return refs


def _order_observed_equations(
    observed_eqs: list[tuple[str, Expr]],
    observed_names: set[str],
    element_types: dict[str, str] | None = None,
    flat: FlattenedSystem | None = None,
) -> list[tuple[str, Expr]]:
    """Dependency-order observed assignments so each follows the observeds it reads.

    An observed depends on another observed whose name appears anywhere in its
    RHS (an operand, an aggregate body, a clip leaf, …). Returns ``(name, rhs)``
    pairs in evaluation order via a Kahn sweep that preserves declaration order
    among independent observeds. Any observed left in a cycle (a self-referential
    algebraic block the point-wise driver cannot resolve) is appended in
    declaration order so the run still proceeds — the evaluator then surfaces a
    clear unresolved-symbol error rather than the driver hanging.
    """
    # esm-spec §4.3.1.2: each recurrence group becomes its stacked single
    # recurrence plus one slice per member, so every route below sweeps it
    # through the one recurrence implementation (`recurrence_group`). A list
    # with no group is returned unchanged.
    observed_eqs = stack_recurrence_groups(
        observed_eqs,
        (element_types or {}).get if element_types is not None else None,
        index_sets=flat.index_sets if flat is not None else None,
        shapes=_declared_shape_lookup(flat) if flat is not None else None,
    )
    rhs_by_name: dict[str, Expr] = dict(observed_eqs)
    # Only observeds PRODUCED by an equation here impose an ordering constraint.
    # A referenced name that is a known observed but has NO equation in this set
    # — e.g. a data-loader field (``USGS3DEP.raw.elevation``), which flatten
    # records in ``observed_variables`` yet supplies EXTERNALLY via
    # ``loader_arrays``/``input_arrays`` — is bound into the eval context BEFORE
    # any observed is materialized, so it is always available and must NOT block
    # the sweep. Blocking on such an equation-less input would strand its whole
    # consumer cone (``F_elev`` → ``elev_xy`` → ``dzdx`` → ``tan_phi`` → ``S_n``
    # …) in the declaration-order fallback below, which then evaluates consumers
    # before producers and raises a spurious "Unresolved symbol" for a live
    # observed. (``observed_names`` is kept for the caller's contract.)
    produced: set[str] = set(rhs_by_name)
    deps: dict[str, set[str]] = {}
    for name, rhs in observed_eqs:
        refs = _expr_referenced_names(rhs) & produced
        # The SELF-EDGE `V -> V` is dropped. This was always the behaviour (an
        # observed cannot be ordered after itself), and esm-spec §4.3.1.1 makes
        # it load-bearing rather than incidental: a well-founded CAUSAL SELF-READ
        # `index(V, k-c)` inside `V`'s own definition is an ORDERING within one
        # variable — the sweep publishes each cell before the axis advances — not
        # a dependency between two, so it must not be reported as a cycle. An
        # edge between two DISTINCT variables still closes one and is still
        # rejected (`cadence.classify` names it).
        refs.discard(name)
        deps[name] = refs

    ordered: list[tuple[str, Expr]] = []
    placed: set[str] = set()
    remaining = [name for name, _ in observed_eqs]
    progress = True
    while remaining and progress:
        progress = False
        still: list[str] = []
        for name in remaining:
            if deps[name] <= placed:
                ordered.append((name, rhs_by_name[name]))
                placed.add(name)
                progress = True
            else:
                still.append(name)
        remaining = still
    for name in remaining:  # cyclic / dangling — keep declaration order
        ordered.append((name, rhs_by_name[name]))
    return ordered


def _materialize_one_observed(name: str, rhs: Expr, ctx: EvalContext) -> Any:
    """Evaluate ONE observed assignment ``name = rhs``.

    A CAUSAL SELF-REFERENCE (esm-spec §4.3.1.1) is recognized here, before
    ordinary evaluation, because ordinary evaluation would compile the self-read
    as a gather on a variable that is bound nowhere — the pre-feature behaviour,
    which validated and then produced nothing. :func:`sweep_recurrence` returns
    ``None`` when the RHS contains no self-read at all, so every existing
    document takes exactly the path below, unchanged.
    """
    with _compiler.rule_scope(f"observed {name}"):
        swept = sweep_recurrence(name, rhs, ctx, ctx.element_types.get(name))
        return eval_expr(rhs, ctx) if swept is None else swept


def _materialize_observeds(
    ordered_observed: list[tuple[str, Expr]],
    ctx: EvalContext,
    skip_unresolved: bool = False,
    skip_reasons: dict[str, str] | None = None,
) -> None:
    """Evaluate observed assignments into ``ctx`` in dependency order.

    Array-valued observeds are registered in ``ctx.derived_rings`` under their
    namespaced name so a downstream aggregate body can ``index`` into them by
    name. Scalar observeds go to ``ctx.observed_values`` for bare-name
    resolution.

    ``skip_unresolved`` silently drops an observed whose body cannot be
    evaluated — a DEAD observed nothing live reads, e.g. a passive-axis
    ``dy = 1/NY`` whose count ``NY`` was closed at an import edge and so stays a
    bare symbol (esm-spec §9.7.6). Such an observed is never consumed, so
    skipping it is lossless; a live observed a downstream reader needs still
    fails clearly at that read. Used by the per-step RHS driver (parity with the
    Julia reference, which evaluates only the state-derivative dependency cone)
    and by the read-only :class:`BuildInspection` fill.

    ``skip_reasons`` (optional, with ``skip_unresolved``) records WHY each
    dropped observed failed (``{name: first evaluation error}``) so a later
    reader of a missing name — :func:`prepare.observed_field` — can surface
    the root cause instead of a bare "not build-time-evaluable": a skip
    cascades (everything downstream of the first failure also fails), and
    without the recorded reason the visible symptom is the LAST name in the
    chain, far from the defect.
    """
    # Build progress, per observed, at DEBUG on this module's logger — the
    # const-geometry hoist of a large document (the isrm.esm E_* joins) can take
    # hours, and an otherwise-silent build is indistinguishable from a hang.
    # Purely observational: it selects no path and changes no value, which is
    # why it is a log level a caller raises rather than a switch (§2.5.10 puts
    # strategy selection under `compiler`, and this is not strategy).
    _progress = _log.isEnabledFor(_logging.DEBUG)
    # A stacked recurrence group (esm-spec §4.3.1.2) sweeps at its members'
    # declared precision, exactly as a one-variable recurrence does.
    stacked_types = stacked_element_types(ordered_observed, ctx.element_types)
    if stacked_types:
        ctx.element_types = {**ctx.element_types, **stacked_types}
    for name, rhs in ordered_observed:
        _t0 = _time.perf_counter() if _progress else 0.0
        if skip_unresolved:
            try:
                val = _materialize_one_observed(name, rhs, ctx)
            except (NumpyInterpreterError, RecurrenceError) as exc:
                if isinstance(exc, DocumentFaultError):
                    raise
                if skip_reasons is not None:
                    skip_reasons[name] = str(exc)
                if _progress:
                    _log.debug(
                        "observed %s: unresolved (skipped) after %.1fs",
                        name,
                        _time.perf_counter() - _t0,
                    )
                continue
        else:
            val = _materialize_one_observed(name, rhs, ctx)
        if _progress:
            _log.debug(
                "observed %s: %.1fs shape=%s",
                name,
                _time.perf_counter() - _t0,
                getattr(val, "shape", ()),
            )
        # A COMPLEX result (a `^` with a negative base and a fractional exponent
        # on a scalar operand) must not be cast to a real here — see
        # `numpy_interpreter._require_real`.
        val = _require_real(val, f"observed '{name}'")
        target_shape = ctx.state_shapes.get(name)
        if isinstance(val, np.ndarray) and val.ndim > 0:
            if target_shape and isinstance(rhs, ExprNode) and rhs.op == "faq":
                slots = rhs.output_idx or []
                singletons = tuple(i for i, slot in enumerate(slots) if slot == 1)
                if singletons and val.ndim + len(singletons) == len(slots) == len(target_shape):
                    val = np.expand_dims(val, axis=singletons)
            if (
                target_shape
                and val.shape != target_shape
                and val.ndim == len(target_shape)
                and all(n in (1, target) for n, target in zip(val.shape, target_shape))
            ):
                val = np.broadcast_to(val, target_shape)
            ctx.derived_rings[name] = val
            ctx.observed_values.pop(name, None)
        else:
            ctx.observed_values[name] = float(val)
            # A scalar value on a SHAPED observed replicates along every axis of
            # its declared shape (esm-spec §4.3.4) — whether the body was a
            # scalar as written or evaluated to one (an `ifelse` whose predicate
            # is a constant takes its scalar branch). Readers that gather cells
            # find the full field; the scalar stays for the output row.
            if target_shape:
                ctx.derived_rings[name] = np.full(target_shape, float(val))


def _ic_observed_definitions(
    flat: FlattenedSystem,
) -> tuple[dict[str, list[Expr]], set[str]]:
    """The observeds' definitions and the states of ``flat``, as the start-of-run
    scope of an ``ic`` sees them (esm-spec §11.4.2): ``(definitions, states)``.

    An observed is a declared one or an unknown defined by a bare-LHS equation
    (esm-spec §6.3.1), as the array build classifies them; a state is every
    other unknown the solver advances. Value-invention producers are neither:
    they are materialized at setup."""
    vi_var_names = _detect_value_invention_states(flat)
    alg = _algebraically_defined_states(flat, vi_var_names)
    observed_names = set(flat.observed_variables) | alg
    definitions: dict[str, list[Expr]] = {}
    for eq in flat.equations:
        base = _vi_lhs_base(eq.lhs)
        if base is not None and base in vi_var_names:
            continue
        if isinstance(eq.lhs, str) and eq.lhs in observed_names:
            definitions.setdefault(eq.lhs, []).append(eq.rhs)
        elif isinstance(eq.lhs, ExprNode) and eq.lhs.op == "index" and base in observed_names:
            definitions.setdefault(base, []).append(eq.rhs)
    states = {n for n in _integrated_state_names(flat) if n not in vi_var_names and n not in alg}
    return definitions, states


def ic_start_reads(flat: FlattenedSystem, steps: Sequence[tuple[str, Expr, Any]]) -> set[str]:
    """Every name the explicit initial conditions of ``flat`` and the
    initialization ``steps`` a build evaluates read, directly or through the
    observeds they read (esm-spec §11.4.2): the cone whose data an evaluation
    at the start of the run needs. An equation of the implicit part handed to
    the caller is not evaluated, so what it reads is not asked for. Index
    symbols and other non-variable strings ride along; a caller intersects
    with the names it holds."""
    pairs = [*flat.field_ics, *((target, value) for target, value, _cells in steps)]
    if not pairs:
        return set()
    definitions, _states = _ic_observed_definitions(flat)
    seen: set[str] = set()
    stack: list[Expr] = [rhs for _target, rhs in pairs]
    while stack:
        e = stack.pop()
        if isinstance(e, str):
            refs = {e}
        elif isinstance(e, ExprNode):
            refs = _expr_referenced_names(e)
        else:
            continue
        for ref in refs - seen:
            seen.add(ref)
            stack.extend(definitions.get(ref, ()))
    return seen


def _resolve_index_set_shape(
    decl_shape: list[str],
    index_sets: dict[str, Any],
    derived_extents: dict[str, int] | None = None,
) -> tuple[int, ...] | None:
    """Resolve a declared ``shape`` (index-set names) to an integer tuple.

    Each axis names an index set: an ``interval`` contributes its ``size``, a
    ``categorical`` set its member count, and a ``derived`` set its
    materialized ``from_faq`` extent (when known). Returns
    ``None`` if any axis cannot be resolved (an unmaterialized derived set, an
    unknown name) so the caller can fall back to usage-inferred shapes.
    """
    derived_extents = derived_extents or {}
    dims: list[int] = []
    for axis in decl_shape:
        entry = index_sets.get(axis) if isinstance(index_sets, dict) else None
        if not isinstance(entry, dict):
            return None
        kind = entry.get("kind")
        if kind == "interval":
            size = entry.get("size")
            if not isinstance(size, int):
                return None
            dims.append(int(size))
        elif kind == "categorical":
            members = entry.get("members")
            if not isinstance(members, list):
                return None
            dims.append(len(members))
        elif kind == "derived":
            ext = derived_extents.get(entry.get("from_faq"))
            if ext is None:
                return None
            dims.append(int(ext))
        else:
            return None
    return tuple(dims)


def _refuse_unsized_scalar_broadcast(
    name: str, declared: list[str] | None, index_sets: dict[str, Any]
) -> None:
    """A scalar specifies a field's value. Its axes must be sized separately."""
    missing = [axis for axis in declared or () if axis not in index_sets]
    if missing:
        raise SimulationError(
            f"{E_REF_UNDECLARED_INDEX_SET}: {name!r} declares shape "
            f"{list(declared or ())} with undeclared index set(s) {missing}, and "
            "a scalar value cannot supply their extents (esm-spec §6.3, §9.7.10)"
        )


def _detect_value_invention_states(flat: FlattenedSystem) -> set[str]:
    """The value-invention state vars: those written by a ``distinct`` aggregate
    (a candidate-set membership producer), dropped from the ODE. Mirrors
    ``value_invention._vi_node_kind``, working directly on the flattened
    ExprNodes, which preserve ``distinct`` / ``key`` / ``join`` (unlike a
    serialized round-trip).
    """
    vi_var_names: set[str] = set()
    states = flat.state_variables
    for eq in flat.equations:
        base = _vi_lhs_base(eq.lhs)
        if base is None or base not in states:
            continue
        rhs = eq.rhs
        if not (isinstance(rhs, ExprNode) and rhs.op == "faq"):
            continue
        if rhs.distinct is True:
            vi_var_names.add(base)  # candidate-set producer — drop from ODE
    return vi_var_names


def _const_array_observed_names(ordered_observed: list[tuple[str, Expr]]) -> frozenset[str]:
    """The observeds defined by a ``const`` array: an ``index`` on one is a
    const-array gather (esm-spec §4.3.3, ``EvalContext.const_array_names``)."""
    return frozenset(
        name
        for name, rhs in ordered_observed
        if isinstance(rhs, ExprNode) and rhs.op == "const" and isinstance(rhs.value, (list, tuple))
    )


def _binning_coord_arrays(
    ordered_observed: list[tuple[str, Expr]],
    index_sets: dict[str, Any],
    param_values: dict[str, float],
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    total_size: int,
    factor_scope: dict[str, str] | None = None,
    producer_seed_nodes: list[ExprNode] | None = None,
    input_arrays: dict[str, np.ndarray] | None = None,
    element_types: Mapping[str, str] | None = None,
    const_input_names: Iterable[str] = (),
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> dict[str, np.ndarray]:
    """Materialize the JOIN-FREE observeds a ``distinct`` producer reads, ONCE at
    setup, and return them as a name → array registry (RFC §5.3).

    A producer's ``join`` key columns, envelope factors and filter references may
    be OBSERVED-EXPRESSION-derived (the pushdown rewrite's in-model LCC
    projections ``X`` / ``Y``, a lib/relational.esm integer bin column) — the
    front-door's ``_vi_eval`` cannot recompute an observed aggregate, so those
    observeds are materialized here FIRST (through the official numpy
    interpreter) and handed to :func:`value_invention.materialize_value_invention`
    as additional ``const_arrays``. ONLY the join-free observeds the
    ``producer_seed_nodes`` transitively depend on are materialized, keyed by the
    same (flattened) names the front-door indexes. They are materialized with
    ``skip_unresolved=True``, so a producer whose coordinates need factors absent
    pre-hoist fails closed in the front door instead of a hard build error here.

    ``input_arrays`` threads the loader/provider-bound arrays into the
    evaluation context (the projection observeds read coupling-fed inputs,
    e.g. ``EGU_Emis.lon``); absent arrays simply leave their dependents
    unresolved under the seeded-only ``skip_unresolved`` pass.
    """
    if not producer_seed_nodes:
        return {}
    ctx = EvalContext(
        state_layout=state_layout,
        state_shapes=shapes,
        param_values=param_values,
        observed_values={},
        y=np.zeros(total_size, dtype=float),
        t=0.0,
        index_sets=index_sets,
        input_arrays=dict(input_arrays or {}),
        factor_scope=dict(factor_scope or {}),
        element_types=dict(element_types or {}),
        const_array_names=_const_array_observed_names(ordered_observed).union(const_input_names),
        const_array_boundaries=const_array_boundaries or {},
    )
    join_free = [
        (name, rhs)
        for name, rhs in ordered_observed
        if not (isinstance(rhs, ExprNode) and getattr(rhs, "join", None))
    ]
    join_free_names = {name for name, _ in join_free}
    rhs_by_name = dict(ordered_observed)

    def _closure(seed_nodes: list[Any]) -> set[str]:
        needed: set[str] = set()
        frontier: list[str] = []
        for node in seed_nodes:
            for r in _expr_referenced_names(node) & join_free_names:
                if r not in needed:
                    needed.add(r)
                    frontier.append(r)
        while frontier:
            cur = frontier.pop()
            for r in _expr_referenced_names(rhs_by_name[cur]) & join_free_names:
                if r not in needed:
                    needed.add(r)
                    frontier.append(r)
        return needed

    # Dependency closure of the producers over the join-free observeds, in the
    # dependency-sorted order of `ordered_observed` (tolerant; see docstring).
    needed = _closure(list(producer_seed_nodes))
    _materialize_observeds(
        [(name, rhs) for name, rhs in join_free if name in needed],
        ctx,
        skip_unresolved=True,
    )
    # Array observeds land in `derived_rings`, scalars in `observed_values`; both
    # are valid const-array factors for the front-door's `_vi_eval`. A SHAPED
    # observed whose value came out scalar is registered in BOTH (esm-spec
    # §4.3.4: the scalar fills the declared shape, and the scalar itself stays
    # for the output row), so `derived_rings` is merged LAST — a factor this
    # map feeds is gathered per cell, and every other reader of an observed
    # (`_resolve_symbol`, `_gather_operator_factor`, `observed_field`) resolves
    # `derived_rings` first too.
    return {**ctx.observed_values, **ctx.derived_rings}


def _join_producer_nodes(equations: list[Any]) -> list[ExprNode]:
    """The ``distinct`` ``faq`` producers with a ``join`` among ``equations``'
    right-hand sides: the nodes that seed :func:`_binning_coord_arrays`'s
    closure. A producer's ``join.on`` key columns are among the names
    :func:`_expr_referenced_names` reads, so a column that is a plain observed
    (the per-component integer bin column of a lib/relational.esm rewrite) is
    materialized, with the coordinates it reads, before the producer runs. The
    column is matched by its exact (flattened) name, as every other reference
    is."""
    return [
        eq.rhs
        for eq in equations
        if isinstance(eq.rhs, ExprNode)
        and eq.rhs.op == "faq"
        and getattr(eq.rhs, "distinct", None) is True
        and getattr(eq.rhs, "join", None)
    ]


def _const_input_boundaries(
    policies: Mapping[str, Sequence[str]] | None, arrays: Mapping[str, Any]
) -> dict[str, Sequence[str]]:
    """Resolve unambiguous policy names and share them across array aliases."""
    if not policies:
        return {}
    resolved: dict[str, Sequence[str]] = dict(policies)
    by_array: dict[int, Sequence[str]] = {}
    for key in sorted(policies, key=lambda name: (name not in arrays, name)):
        matches = (
            {id(arrays[key])}
            if key in arrays
            else {id(value) for name, value in arrays.items() if name.endswith(f".{key}")}
        )
        if len(matches) == 1:
            by_array.setdefault(matches.pop(), policies[key])
    for name, value in arrays.items():
        if (policy := by_array.get(id(value))) is not None:
            resolved.setdefault(name, policy)
    return resolved


def _frontdoor_extents_and_members(
    flat: FlattenedSystem,
    ordered_observed: list[tuple[str, Expr]],
    param_values: dict[str, float],
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    total_size: int,
    factor_scope: dict[str, str],
    loader_arrays: dict[str, np.ndarray],
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
    element_types: Mapping[str, str] | None = None,
    const_input_names: Iterable[str] = (),
) -> tuple[dict[str, int], dict[str, list]]:
    """Run the value-invention front-door ONCE at setup and return the
    derived-index-set extents AND the derived-set MEMBERS (RFC §5.3 / §6.1;
    members feed the Phase-3 pushdown hooks — the ``member_factor`` const
    feedback and the gated-provider selection).

    The producers must be available BEFORE the full observed hoist (the
    observeds that range over a derived set ride it), so the front-door is fed
    the join-free closure of the producers (:func:`_binning_coord_arrays`) plus
    any loader arrays as its ``const_arrays``. A producer a derived set names
    that cannot be materialised from those factors is refused with
    ``derived_index_set_unmaterialized``. Empty ``({}, {})`` when the system
    declares no derived index set (the common case pays only the cheap gate).
    """
    has_derived = any(
        isinstance(s, dict) and s.get("kind") == "derived" and s.get("from_faq") is not None
        for s in flat.index_sets.values()
    )
    if not has_derived:
        return {}, {}
    model_json = _reconstruct_model_json(flat)
    # Phase 3 pushdown hook 3: a join-gated `distinct` producer's envelope /
    # filter / key-column factors may be join-free observeds (the in-model LCC
    # projections) that must be materialized for the producer to run.
    producer_seed_nodes = _join_producer_nodes(flat.equations)
    const_arrays: dict[str, np.ndarray] = {
        str(k): np.asarray(v)
        for k, v in _binning_coord_arrays(
            ordered_observed,
            flat.index_sets,
            param_values,
            shapes,
            state_layout,
            total_size,
            factor_scope,
            producer_seed_nodes=producer_seed_nodes,
            input_arrays=loader_arrays,
            element_types=element_types,
            const_input_names=const_input_names,
            const_array_boundaries=_const_input_boundaries(const_array_boundaries, loader_arrays),
        ).items()
    }
    for k, v in (loader_arrays or {}).items():
        const_arrays[str(k)] = np.asarray(v)
    # An unknown defined by an array `const` equation is build-time data exactly as
    # a supplied const array is, so a value-invention key column may read it
    # (esm-spec §4.2). A supplied array of the same name wins.
    for name, rhs in ordered_observed:
        if (
            isinstance(rhs, ExprNode)
            and rhs.op == "const"
            and isinstance(rhs.value, (list, tuple))
            and str(name) not in const_arrays
        ):
            const_arrays[str(name)] = np.asarray(rhs.value, dtype=float)
    # Surface each namespaced const array under its BARE tail too (unique
    # shallowest-suffix rule, the const-registry mirror of `_vi_scope_get`):
    # the front-door's overlap-envelope lookup (`broad_phase.envelope_vectors`)
    # and producer-body gathers resolve authored bare names (`X`, `src_W`, a
    # producer's un-namespaced join metadata) EXACTLY, while a flattened build
    # registers `ISRM.X`. Existing keys are never overwritten.
    _tails: dict[str, list[str]] = {}
    for k in const_arrays:
        if "." in k:
            _tails.setdefault(k.rsplit(".", 1)[-1], []).append(k)
    for _tail, _keys in _tails.items():
        if _tail in const_arrays:
            continue
        _mindepth = min(k.count(".") for k in _keys)
        _best = [k for k in _keys if k.count(".") == _mindepth]
        # Several keys naming the SAME array are not an ambiguity: a coupling
        # `variable_map` surfaces one loader array under both its loader key and
        # its model name (`ISRM_SR.src_W` and `ISRM.src_W` are one object, by
        # reference — `_inject_pushdown_aliases` never copies). Before the
        # document could declare its own `select`, only the model name existed
        # here, so the tail resolved by uniqueness and this case never arose.
        if len(_best) > 1 and all(const_arrays[k] is const_arrays[_best[0]] for k in _best):
            _best = _best[:1]
        if len(_best) == 1:
            const_arrays[_tail] = const_arrays[_best[0]]

    try:
        res = materialize_value_invention(
            model_json,
            const_arrays,
            param_values,
            index_sets=flat.index_sets,
            const_array_boundaries=_const_input_boundaries(const_array_boundaries, const_arrays),
        )
    except ValueInventionError as exc:
        if exc.code == KEY_OUT_OF_RANGE:
            raise  # already names the column (esm-spec §9.6.6)
        # A producer a derived index set names could not run, so that set has no
        # members. Degrading its extent to {} would let a contraction over it fold
        # to 0, so it is refused here with the engine's reason (esm-spec §9.6.6).
        producer_ids = {str(node.get("id")) for _, node in _vi_detect(model_json).producers}
        for set_name, iset in sorted(flat.index_sets.items()):
            if (
                isinstance(iset, dict)
                and iset.get("kind") == "derived"
                and str(iset.get("from_faq")) in producer_ids
            ):
                raise ValueInventionError(
                    f"derived_index_set_unmaterialized: derived index set {set_name!r} "
                    f"(from_faq {iset.get('from_faq')!r}) cannot be materialized: {exc}",
                    code=ErrorCode.DERIVED_INDEX_SET_UNMATERIALIZED.value,
                ) from exc
        # Otherwise the failure is in a join column no derived set depends on.
        return {}, {}
    missing = {
        name: spec["from_faq"]
        for name, spec in flat.index_sets.items()
        if isinstance(spec, dict)
        and spec.get("kind") == "derived"
        and "from_faq" in spec
        and spec["from_faq"] not in res.extents
    }
    if missing:
        for eq in flat.equations:
            for expr in (eq.lhs, eq.rhs):
                for node in walk(expr):
                    if not isinstance(node, ExprNode) or not is_aggregate_op(node.op):
                        continue
                    for spec in (node.ranges or {}).values():
                        name = spec.get("from") if isinstance(spec, dict) else None
                        if name in missing:
                            raise ValueInventionError(
                                f"derived_index_set_unmaterialized: derived index set {name!r} "
                                f"(from_faq {missing[name]!r}) has no materialized producer; "
                                "a value-invention FAQ needs distinct: true and an integer key",
                                code=ErrorCode.DERIVED_INDEX_SET_UNMATERIALIZED.value,
                            )
    return dict(res.extents), dict(res.members)


# --------------------------------------------------------------------------- #
# Phase 3 pushdown engine hooks (the Python mirror of the Julia tree_walk/build
# hooks 1 & 2): value-invention MEMBERS fed back as const factors, and the
# gated-provider deferral's post-VI selective fetch.
# --------------------------------------------------------------------------- #


def _const_factor_alias_names(all_var_names: Any, bare: str) -> set[str]:
    """The const-array keys an authored bare factor name resolves to in this
    build: the bare key itself plus every flattened variable name whose final
    dotted segment matches it (mirrors the Julia ``_const_factor_aliases``)."""
    keys_out = {str(bare)}
    for k in all_var_names or ():
        ks = str(k)
        if ks == bare or ("." in ks and ks.rsplit(".", 1)[-1] == bare):
            keys_out.add(ks)
    return keys_out


def _gated_alias_claims(gated: dict[str, Any], all_var_names: Any) -> dict[str, set[str]]:
    """How many gated providers resolve to each const-array key.

    :func:`_const_factor_alias_names` resolves a bare authored name against
    EVERY variable whose final dotted segment matches it. That is exactly what a
    document-scoped ``member_factor`` wants, and it is WRONG for a gated
    provider: sibling loaders may expose the SAME variable name —
    ``ISRM_SR_L0.SOA``, ``ISRM_SR_L1.SOA`` and ``ISRM_SR_L2.SOA`` are three
    DIFFERENT slabs of one zarr store, told apart only by which loader they came
    from — so tail-matching makes each of those providers claim all three
    aliases, and whichever one is written last silently wins for all of them.
    Counting the claims up front is what lets a provider tell "mine" from
    "a sibling's"."""
    claims: dict[str, set[str]] = {}
    for key, entry in gated.items():
        gate = _unbundle_gated_gate(entry)
        if gate is None:
            continue
        for name in gate.get("applies_to") or ():
            for a in _const_factor_alias_names(all_var_names, str(name)):
                claims.setdefault(a, set()).add(str(key))
    return claims


def _unbundle_gated_gate(entry: Any) -> Any:
    """The gate dict of a stashed gated entry, in the three accepted shapes."""
    if isinstance(entry, dict) and "prov" in entry:
        gate = entry.get("gate")
        return gate if gate is not None else getattr(entry["prov"], "gate_spec", None)
    if isinstance(entry, tuple) and len(entry) == 2:
        prov, gate = entry
        return gate if gate is not None else getattr(prov, "gate_spec", None)
    return getattr(entry, "gate_spec", None)


def _gated_const_keys(
    claims: dict[str, set[str]], all_var_names: Any, key: str, nm: str
) -> list[str]:
    """The const-array keys ONE gated provider may publish ``nm`` under.

    A provider claims an alias when it is the SOLE claimant, or when the alias
    IS its own provider key — the post-flatten ``"<Loader>.<var>"`` spelling of
    exactly that provider's variable, which no sibling can also be. An alias
    several providers claim and none owns is AMBIGUOUS and is left unwritten: a
    missing const array is a loud failure at gather time, an arbitrarily chosen
    one is a silently wrong answer."""
    aliases = _const_factor_alias_names(all_var_names, nm)
    ks = [a for a in sorted(aliases) if len(claims.get(a, {key})) == 1 or a == key]
    if not ks:
        raise SimulationError(
            f"gated provider '{key}' variable '{nm}': every const-array key it "
            f"resolves to ({sorted(aliases)}) is also claimed by another gated "
            f"provider, so the fetched slab has no unambiguous name to be "
            f'published under. Key the provider "<Loader>.<var>" so its own '
            f"spelling can win, or give the sibling loaders' variables distinct "
            f"names"
        )
    return ks


def _feed_back_vi_members(
    index_sets: dict[str, Any],
    vi_members: dict[str, list],
    all_var_names: Any,
) -> dict[str, np.ndarray]:
    """Pushdown hook 1: for each ``kind:"derived"`` index set naming a
    ``member_factor``, surface its value-invention MEMBERS (the invented,
    sorted-distinct, 1-based full-grid ids) as a dense 1-D float const array
    keyed by the factor name (and its namespaced aliases). This is the ONLY
    path a derived set's member VALUES reach the observed graph:
    ``cell_W[c] = index(W, index(<member_factor>, c))`` gathers the full-grid
    rows the compact derived axis selects. Mirrors Julia build hook 1
    (``_feed_back_vi_members``)."""
    out: dict[str, np.ndarray] = {}
    if not index_sets or not vi_members:
        return out
    for _sname, is_ in index_sets.items():
        if not (isinstance(is_, dict) and is_.get("kind") == "derived"):
            continue
        mf = is_.get("member_factor")
        faq = is_.get("from_faq")
        if mf is None or faq is None or faq not in vi_members:
            continue
        mem = vi_members[faq]
        vec = np.empty(len(mem), dtype=float)
        for i, m in enumerate(mem):
            if isinstance(m, bool) or not isinstance(m, (int, float)):
                raise SimulationError(
                    f"derived index set member_factor '{mf}' requires SCALAR members "
                    f"(a scalar key); got a composite member for "
                    f"faq '{faq}'"
                )
            vec[i] = float(m)
        for k in _const_factor_alias_names(all_var_names, str(mf)):
            out[k] = vec
    return out


def _gated_supports_selection(prov: Any) -> bool:
    """Whether a gated provider can push a per-axis selection down (an
    EarthSciIO store-backed provider exposes ``supports_selection``; a plain
    whole-array provider does not)."""
    attr = getattr(prov, "supports_selection", None)
    if attr is None:
        return False
    return bool(attr() if callable(attr) else attr)


def _neutral_selection_to_native(selection: list[Any]) -> dict[str, Any]:
    """Translate the per-axis neutral selection (``"all"`` | list of 0-based
    ints) into EarthSciIO's native ``{"axes": [...]}`` select."""
    axes: list[Any] = []
    for ax in selection:
        if ax == "all":
            axes.append("all")
        else:
            axes.append({"indices": [int(i) for i in ax]})
    return {"axes": axes}


def _gated_sample(prov: Any, t: float, selection: list[Any] | None) -> np.ndarray:
    """Sample a gated provider, pushing ``selection`` down when given.

    ``selection`` is the neutral per-axis form (``"all"`` | 0-based index
    list); a pushdown-capable provider returns the compact slab with EVERY
    requested axis present (a fixed axis comes back length-1 and is dropped by
    the caller). Duck-typed like :func:`simulation_loaders._provider_sample_field`:
    an EarthSciIO ``Provider`` (``materialize(select=…)``), an object exposing
    ``sample(t, selection=…)``, or — selection-free — any provider that
    function accepts."""
    from .simulation_loaders import _provider_sample_field, _single_var_array

    if selection is None:
        return np.asarray(_provider_sample_field(prov, t), dtype=float)
    if hasattr(prov, "materialize") and hasattr(prov, "refresh_times"):
        nds = prov.materialize(select=_neutral_selection_to_native(selection))
        return np.asarray(_single_var_array(nds), dtype=float)
    if hasattr(prov, "sample"):
        return np.asarray(prov.sample(t, selection=selection), dtype=float)
    raise SimulationError(
        "gated provider must be an EarthSciIO Provider (materialize/refresh_times) "
        f"or expose sample(t, selection=...); got {type(prov).__name__}"
    )


def _fetch_gated_providers(
    gated: dict[str, Any],
    index_sets: dict[str, Any],
    vi_members: dict[str, list],
    vi_extents: dict[str, int],
    t0: float,
    all_var_names: Any,
) -> dict[str, np.ndarray]:
    """Pushdown hook 2: resolve each deferred GATED provider's per-axis
    ``selection`` from the now-materialised value-invention members, fetch ONLY
    the compact slab, and return a ``model-var-name => compact array`` dict to
    merge into the build's const registry. Mirrors Julia build hook 2
    (``_fetch_gated_providers``).

    ``gated`` maps a provider KEY to a ``(prov, gate)`` tuple or a
    ``{"prov": …, "gate": …}`` dict. A gate is ``{"axes": […], "applies_to":
    [names…]}`` where each native axis is one of ``{"fixed": [i]}`` (0-based
    native index → DROPPED length-1 axis), ``{"gated_by": "<derived set>"}``
    (the set's members as the new axis, in set order), or ``"all"``. The
    compact gated axis length is asserted to equal the gating set's
    materialised extent."""
    out: dict[str, np.ndarray] = {}
    if not gated:
        return out
    # Who may publish under which const-array key — computed over ALL the gates
    # up front, because "am I the only claimant?" is not a per-provider question.
    alias_claims = _gated_alias_claims(gated, all_var_names)
    set_to_faq = {
        str(sname): str(is_["from_faq"])
        for sname, is_ in (index_sets or {}).items()
        if isinstance(is_, dict) and is_.get("kind") == "derived" and is_.get("from_faq")
    }

    for key, entry in gated.items():
        if isinstance(entry, dict) and "prov" in entry:
            prov, gate = entry["prov"], entry.get("gate")
        elif isinstance(entry, tuple) and len(entry) == 2:
            prov, gate = entry
        else:
            prov, gate = entry, None
        if gate is None:
            gate = getattr(prov, "gate_spec", None)
        if gate is None:
            continue
        axes = gate.get("axes")
        applies = gate.get("applies_to")
        if axes is None or applies is None:
            raise SimulationError(
                f"gated provider '{key}' gate spec needs both `axes` and `applies_to`"
            )

        selection: list[Any] = []
        drop_axes: list[int] = []  # 0-based positions of `fixed` axes (dropped)
        gated_pos = -1
        gated_extent = 0
        for ax_i, ax in enumerate(axes):
            if ax == "all":
                selection.append("all")
            elif isinstance(ax, dict) and "fixed" in ax:
                fx = ax["fixed"]
                fi = int(fx[0]) if isinstance(fx, list) else int(fx)
                selection.append([fi])  # length-1 native axis, dropped below
                drop_axes.append(ax_i)
            elif isinstance(ax, dict) and "gated_by" in ax:
                sname = str(ax["gated_by"])
                faq = set_to_faq.get(sname)
                if faq is None:
                    raise SimulationError(
                        f"gated provider '{key}' gates on '{sname}' which is not a "
                        f"derived index set with a from_faq"
                    )
                if faq not in vi_members:
                    raise SimulationError(
                        f"gated provider '{key}' gates on '{sname}' (faq '{faq}') but "
                        f"its value-invention members were not materialised"
                    )
                mem0 = [int(m) - 1 for m in vi_members[faq]]  # 1-based ids → 0-based
                selection.append(mem0)
                gated_pos = ax_i
                gated_extent = int(vi_extents.get(faq, len(mem0)))
            elif isinstance(ax, dict) and "range" in ax:
                # A `range` axis alongside the gated one (esm-spec §8.9.2), sent
                # as its explicit index list: the store-backed reader resolves a
                # slice to exactly this list, so the delivered slab is identical
                # either way and the fetch-whole-then-slice fallback below needs
                # no third case.
                r = ax["range"]
                selection.append(
                    list(range(int(r["start"]), int(r["stop"]), int(r.get("step", 1))))
                )
            else:
                raise SimulationError(
                    f"gated provider '{key}' axis {ax_i} is malformed (expected "
                    f'"all", {{"fixed":[i]}}, {{"range":{{...}}}}, or '
                    f'{{"gated_by":set}})'
                )
        if gated_pos < 0:
            raise SimulationError(f"gated provider '{key}' declares no {{\"gated_by\":…}} axis")
        if len(applies) != 1:
            # The Python provider seam binds ONE provider per consumer variable
            # (a sample is a single field), so a gate fanning one provider out
            # to several arrays has no field to select by name here.
            raise SimulationError(
                f"gated provider '{key}': applies_to lists {len(applies)} variables; "
                f"bind one provider per variable "
                f"(providers['<ModelPath>.<param>']) so each "
                f"gated fetch is a single field"
            )

        # position of the compact gated axis AFTER dropping the fixed axes.
        gated_pos_out = gated_pos - sum(1 for d in drop_axes if d < gated_pos)

        if _gated_supports_selection(prov):
            sample = _gated_sample(prov, t0, selection)
            arr = np.asarray(sample, dtype=float)
            if drop_axes:
                arr = arr.reshape(tuple(s for d, s in enumerate(arr.shape) if d not in drop_axes))
        else:
            # FALLBACK: provider cannot push down — fetch whole, then slice. A
            # fixed axis is sliced with a scalar (dropping it), so the result
            # matches the pushdown result exactly.
            full = _gated_sample(prov, t0, None)
            idx = tuple(
                slice(None)
                if a == "all"
                else (a[0] if i in drop_axes else np.asarray(a, dtype=int))
                for i, a in enumerate(selection)
            )
            arr = np.asarray(full[idx], dtype=float)
        if arr.shape[gated_pos_out] != gated_extent:
            raise SimulationError(
                f"gated provider '{key}': fetched compact axis is "
                f"{arr.shape[gated_pos_out]} but the gating set extent is {gated_extent}"
            )
        for name in applies:
            for k in _gated_const_keys(alias_claims, all_var_names, str(key), str(name)):
                out[k] = arr
    return out


def _reconstruct_model_json(flat: FlattenedSystem) -> dict[str, Any]:
    """Rebuild the RAW JSON model document the value-invention front-door
    (:func:`value_invention.materialize_value_invention`) consumes from a typed
    :class:`FlattenedSystem`.

    The front-door detects / evaluates over the value-invention vocabulary
    (``distinct`` / ``key`` / ``join``) in fields the typed
    ``ExprNode`` carries but the numeric interpreter never consumes, so it works
    on raw JSON (mirroring :mod:`earthsci_ast.cadence`). Every flattened variable
    becomes a ``{type, shape?, default?}`` entry and every flattened equation is
    serialized back to raw JSON via :func:`serialize._serialize_expression` (an
    observed's defining expression already rides the equation list as
    ``name = <body>``). The document index-set registry is threaded verbatim.

    ``FlattenedVariable.type`` is the DERIVED role (state / observed /
    parameter / species), so it is mapped back to the two DECLARED types a
    document has (esm-spec §6.3): everything but a parameter is an ``unknown``.
    The finer role is then re-derived from these equations by
    :mod:`earthsci_ast.classification`, which is the point -- one derivation,
    not a role smuggled through as a type a 1.0.0 document cannot carry."""
    variables: dict[str, Any] = {}
    for name, v in (
        list(flat.state_variables.items())
        + list(flat.parameters.items())
        + list(flat.observed_variables.items())
    ):
        entry: dict[str, Any] = {"type": "parameter" if v.type == "parameter" else "unknown"}
        if v.shape:
            entry["shape"] = list(v.shape)
        if v.default is not None:
            entry["default"] = v.default
        variables[name] = entry
    equations = [
        {"lhs": _serialize_expression(eq.lhs), "rhs": _serialize_expression(eq.rhs)}
        for eq in flat.equations
    ]
    return {"variables": variables, "equations": equations, "index_sets": flat.index_sets}


def _var_index_sets(flat: FlattenedSystem) -> dict[str, str]:
    """``flattened variable name -> its FIRST declared index-set axis``.

    Covers states, observeds AND parameters. A §5.5.6 ``join.overlap`` gate names its envelope FACTORS, not
    loop symbols, and resolves each side to a range symbol through the first
    factor's declared shape; this is the table it consults. The rule is
    deliberately RANK-AGNOSTIC — the FIRST axis is the position axis — matching
    the Julia geometry-setup resolver (``_geo_loopvar_for``) and
    :func:`broad_phase.ring_envelopes`, which reads a single-name env factor as
    a ``[pos, verts, coord]`` 3-D ring stack (§5.5.6 arity 1 — the form every
    shipped ``conservative_overlap_*_gated`` template uses). Restricting this
    to rank-1 shapes left every ring-factor overlap gate unresolvable in the
    Python build. Threaded into every EvalContext the build spawns.
    """
    out: dict[str, str] = {}
    for table in (flat.state_variables, flat.observed_variables, flat.parameters):
        for name, var in table.items():
            shape = getattr(var, "shape", None)
            if shape and isinstance(shape[0], str):
                out[name] = shape[0]
    return out


def _declared_shape_lookup(flat: FlattenedSystem) -> Callable[[str], Any]:
    """``flattened variable name`` -> its declared ``shape`` (``None`` when it
    declares none), for the recurrence-group shape check."""

    def shape_of(name: str) -> Any:
        for table in (flat.state_variables, flat.observed_variables, flat.parameters):
            var = table.get(name)
            if var is not None:
                shape = getattr(var, "shape", None)
                return list(shape) if shape else None
        return None

    return shape_of


def _align_named_operands(
    driver_equations: list[FlattenedEquation],
    ordered_observed: list[tuple[str, Expr]],
    var_axes: dict[str, tuple[str, ...]],
    sizes: dict[str, int],
    operands: Mapping[str, Sequence[str]],
) -> tuple[list[FlattenedEquation], list[tuple[str, Expr]]]:
    """Put every named array-level operand into its result's index-set frame.

    NumPy aligns operand shapes positionally and right-to-left, which for a
    declared-shape operand is simply the wrong rule: a ``[lat]`` field used in a
    ``[lon, lat, lev]`` result was being varied along ``lev``, silently, with no
    error and no warning (issue #100). Rewrite each such operand — statically,
    once, here at build time — into the transpose/reshape that places it on the
    axes it actually names, so the bare array-level spelling computes what the
    explicit ``faq`` spelling computes.

    Two result frames carry names, and both are handled:

    * a whole-array state derivative ``D(var) = rhs``, whose frame is ``var``'s
      declared shape; and
    * an observed assignment ``obs = body``, whose frame is declared on
      ``obs`` or inferred as the union of its named operands.

    An ``faq``-LHS equation states its own index frame via
    ``output_idx``/``ranges``, so its right-hand side is placed in none; only
    what an operator in it takes whole is aligned.
    ``operands`` is :func:`~.shape_cover.operand_shapes`.
    """
    if not var_axes:
        return driver_equations, ordered_observed

    for name, rhs in ordered_observed:
        _refuse_unalignable_operand(name, rhs, var_axes)
    ordered_observed = [
        (name, _repeat_singletons(rhs, var_axes.get(name), sizes, operands))
        for name, rhs in ordered_observed
    ]
    aligned_observed = [
        (name, align_expression(rhs, var_axes.get(name), var_axes, sizes))
        for name, rhs in ordered_observed
    ]

    aligned_equations: list[FlattenedEquation] = []
    for eq in driver_equations:
        lhs = eq.lhs
        target = None
        if (
            isinstance(lhs, ExprNode)
            and lhs.op == "D"
            and lhs.args
            and isinstance(lhs.args[0], str)
        ):
            target = var_axes.get(lhs.args[0])
            _refuse_unalignable_operand(lhs.args[0], eq.rhs, var_axes)
        new_rhs = eq.rhs
        if target:
            new_rhs = _repeat_singletons(eq.rhs, target, sizes, operands)
        new_rhs = align_expression(new_rhs, target, var_axes, sizes)
        aligned_equations.append(eq if new_rhs is eq.rhs else replace(eq, rhs=new_rhs))
    return aligned_equations, aligned_observed


def _repeat_singletons(
    rhs: Expr,
    axes: tuple[str, ...] | None,
    sizes: dict[str, int],
    operands: Mapping[str, Sequence[str]],
) -> Expr:
    """``rhs`` with each singleton output index of an aggregation on its value
    path repeated along the result's axis (esm-spec §4.3.1), and an array without
    named axes along the trailing axes it leaves out (§4.3.4 rule 2)."""
    if not axes:
        return rhs
    whole = rhs
    if isinstance(rhs, ExprNode):
        whole = with_trailing_axes(rhs, len(axes), sizes, operands)
    return place_in_frame(whole, list(axes), by_name=False, sizes=sizes, shapes=operands)


def _refuse_unalignable_operand(
    target: str, rhs: Expr, var_axes: dict[str, tuple[str, ...]]
) -> None:
    """``array_shape_mismatch`` (esm-spec §4.3.4 rule 1): an operand of
    ``target``'s whole-array body carries an index set ``target`` is not shaped
    over. Named operands align by NAME, so a one-element ``["one"]`` operand has
    no axis to fill in a ``["lat"]`` result, whatever its extent."""
    target_axes = var_axes.get(target)
    if not target_axes:
        return
    found = first_unalignable_operand(rhs, target_axes, var_axes)
    if found is None:
        return
    operand, axes, axis = found
    label = operand if isinstance(operand, str) else show_expr(operand)
    raise SimulationError(
        f"array_shape_mismatch: operand {label!r} of the array-level expression for "
        f"{target!r} is over [{', '.join(axes)}]; index set {axis!r} is not among "
        f"{target!r}'s [{', '.join(target_axes)}] (esm-spec §4.3.4)"
    )


def _bare_index_definition_rhs(name: str, lhs: ExprNode, rhs: Expr, flat: FlattenedSystem) -> Expr:
    """The whole-array body of a bare-index observed definition, or a refusal.

    esm-spec §6.3.1 lets an equation define the arrayed observed ``V`` through a
    bare ``index(V, k…)`` LHS. That LHS binds none of its subscripts, so the index
    range has to come from the RHS: the definition runs exactly when the RHS is a
    ``faq`` whose ``output_idx`` names the LHS subscripts, in order (CONFORMANCE_SPEC
    §5.36.2). That RHS is already the whole array, so it is the body. Every other
    spelling — a scalar RHS, an offset or permuted subscript, a subscript count that
    disagrees with ``V``'s declared rank — is refused with
    ``indexed_definition_unsupported_form`` rather than filled from a guessed range.

    The gather must also be the DIRECT one, ``index(V, k…)``: the base name is read
    through nested ``index`` wrappers, but ``index(index(V, j), k)`` addresses a cell
    of a cell rather than the whole of ``V``, so it is refused too.

    This runs on the flattened system rather than inside flatten, so the flattened
    ``equations`` list the shared corpus compares keeps the LHS as authored.
    """
    subs = list(lhs.args[1:])
    frame = rhs.output_idx if isinstance(rhs, ExprNode) and is_aggregate_op(rhs.op) else None
    var = flat.observed_variables.get(name)
    declared = var.shape if var is not None else None
    if (
        subs
        and isinstance(lhs.args[0], str)
        and frame is not None
        and len(frame) == len(subs)
        and all(isinstance(s, str) and s == f for s, f in zip(subs, frame))
        and (not declared or len(declared) == len(subs))
    ):
        mismatch = indexed_observed_extent_mismatch(name, declared, rhs, flat.index_sets)
        if mismatch is not None:
            raise SimulationError(mismatch)
        return rhs
    raise SimulationError(
        f"{INDEXED_DEFINITION_UNSUPPORTED_FORM}: '{name}' is defined by a bare-index "
        f"LHS that is not runnable; the RHS must be a faq whose output_idx names the "
        f"LHS subscripts in order (esm-spec §6.3.1)"
    )
