"""NumPy array simulation path (NumPy AST interpreter).

Implements the array-op / discretized-PDE simulation pathway — the Python
analogue of the Rust binding's ``simulate_array.rs``: state layout and
initial-condition folding, per-equation RHS evaluation through the NumPy AST
interpreter, observed ordering / materialization, value-invention detection
and join-key buffers, the :class:`BuildInspection` observability sink,
:func:`_build_numpy_rhs`, :func:`evaluate_rhs`, and
:func:`_simulate_with_numpy`.
``earthsci_ast.simulation`` re-exports this module's API.
"""

from __future__ import annotations

import logging as _logging
import math
import time as _time
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from typing import Any, Callable

import numpy as np

from . import compiler as _compiler
from ._show import show_equation, show_expr
from .classification import (
    _derivative_targets,
    faq_output_box,
    ic_as_values,
    indexed_observed_extent_mismatch,
    is_implicit_lhs,
    walk,
)
from .compiler import (
    CompilerPolicy,
    CompilerRefusedRuleError,
    phase_scope,
    resolve_compiler,
    use_policy,
)
from .error_handling import INDEXED_DEFINITION_UNSUPPORTED_FORM, ErrorCode
from .errors import IcReadsStateError, MissingDataError, MissingInitialValueError
from .esm_types import EsmFile, Expr, ExprNode, is_aggregate_op
from .expr_walk import iter_children, map_children
from .expression import UnsupportedConstructError
from .flatten import (
    FlattenedEquation,
    FlattenedSystem,
    UnsupportedDimensionalityError,
    _expand_range,
    _integrated_state_names,
    flatten,
    infer_variable_shapes,
)
from .index_alignment import (
    align_expression,
    axis_sizes,
    first_unalignable_operand,
    promoted_axes,
)
from .numpy_interpreter import (
    DocumentFaultError,
    EvalContext,
    NumpyInterpreterError,
    _RaggedRange,
    _require_real,
    _resolve_range_spec,
    eval_expr,
    ragged_factor_scope,
    sweep_recurrence,
)
from .recurrence import RecurrenceError
from .recurrence_group import stack_recurrence_groups, stacked_element_types
from .reference_resolution import E_REF_UNDECLARED_INDEX_SET
from .serialize import _serialize_expression
from .simulation_common import (
    DENSE_OUTPUT_MIN_POINTS,
    ReturnCode,
    Solution,
    _failure_result,
    _limit_iters,
    _resolve_override,
    _retcode_for_error,
    _retcode_from_scipy,
    check_inline_array_shape,
    coerce_inline_array,
    dotted_suffixes,
    flat_namespace_scope,
    is_inline_array_value,
    resolve_override_raw,
    solve_ivp,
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


def _saveat_times(saveat: Any, t0: float, t1: float) -> np.ndarray | None:
    """The output grid ``saveat`` names (API_SPEC §4), or ``None`` when the
    caller named none.

    A sequence supplies explicit times, clipped to ``[t0, t1]``, sorted and
    de-duplicated. A scalar supplies a positive output step measured from
    ``t0`` and includes both endpoints, even when the step does not divide the
    span evenly.
    """
    if saveat is None:
        return None
    arr = np.asarray(saveat, dtype=float)
    if arr.ndim == 0:
        step = float(arr)
        if not np.isfinite(step) or step <= 0.0:
            raise ValueError("saveat step must be finite and positive")
        # Only generate step indices strictly below the end of the span. The
        # explicit endpoint supplies the final sample on an even step grid.
        end_step = int(np.ceil((t1 - t0) / step))
        interior = t0 + step * np.arange(1, end_step, dtype=float)
        arr = np.concatenate(([t0], interior, [t1]))
    return np.unique(arr[(arr >= t0) & (arr <= t1)])


def _densify_solution(
    sol: Any,
    tspan: tuple[float, float],
    min_points: int = DENSE_OUTPUT_MIN_POINTS,
    saveat: Any = None,
    *,
    densify_partial: bool = False,
) -> tuple[np.ndarray, np.ndarray]:
    """Resample a ``solve_ivp`` result onto a dense uniform grid.

    The fixture runners consume ``Solution`` via linear
    interpolation (``np.interp``) while the Julia reference uses the
    solver's continuous interpolant. SciPy's native step points are too
    sparse for ``np.interp`` to hit fixture tolerances on smooth curves,
    so we lean on ``dense_output=True`` and sample a uniform grid of at
    least ``min_points`` nodes (plus the solver's native step points so
    event-driven kinks are preserved).

    A segmented caller can request the same dense grid on a failed segment
    so interpolation of its stitched trajectory uses the accepted prefix.
    """
    t0, t1 = float(tspan[0]), float(tspan[1])
    if saveat is not None:
        # ``saveat`` names the output times: the caller asked for these nodes,
        # so the dense-grid heuristic below is bypassed entirely rather than
        # unioned with them.
        arr = _saveat_times(saveat, t0, t1)
        # The interpolant only covers accepted steps, including on failure or
        # early termination. Keep the original grid within the solved span.
        if getattr(sol, "sol", None) is None:
            keep = np.isin(sol.t, arr)
            return sol.t[keep], sol.y[:, keep]
        arr = arr[arr <= sol.t[-1]]
        if arr.size == 0:
            return np.asarray([], dtype=float), np.empty((sol.y.shape[0], 0), dtype=float)
        return arr, sol.sol(arr)
    if getattr(sol, "sol", None) is None or (not sol.success and not densify_partial):
        return sol.t, sol.y
    if not sol.success:
        t1 = float(sol.t[-1])
    # Resample onto at least ``min_points`` nodes, but scale to 4× the solver's own
    # step count so a stiff / eventful run (many native steps) gets proportionally
    # denser output than the flat ``min_points`` floor would give — enough
    # inter-step nodes for the fixture runners' linear interp to track the curve.
    n = max(min_points, int(len(sol.t)) * 4)
    grid = np.linspace(t0, t1, n)
    t_out = np.unique(np.concatenate([grid, np.asarray(sol.t, dtype=float)]))
    t_out = t_out[(t_out >= t0) & (t_out <= t1)]
    y_out = sol.sol(t_out)
    return t_out, y_out


def _element_names(state_names: list[str], shapes: dict[str, tuple[int, ...]]) -> list[str]:
    """Return a flat list of namespaced element names in layout order.

    Scalar variables appear as the namespaced name. Array variables are
    unpacked into ``name[i]``, ``name[i,j]``, … in row-major order.
    """
    elem_names: list[str] = []
    for name in state_names:
        shape = shapes.get(name, ())
        if not shape:
            elem_names.append(name)
            continue
        for multi in np.ndindex(*shape):
            one_based = ",".join(str(i + 1) for i in multi)
            elem_names.append(f"{name}[{one_based}]")
    return elem_names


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


def _grid_coords_from_spatial(spatial: dict[str, Any]) -> dict[str, np.ndarray]:
    """Build a 1-D coordinate array for each spatial dimension.

    The point count matches the method-of-lines discretization
    (``spatial_discretize._grid_sizes``): ``round((max - min)/grid_spacing) + 1``
    nodes from ``min`` to ``max`` inclusive. Returns an insertion-ordered map
    ``dim_name -> coordinate ndarray`` (dict preserves order on py>=3.7).
    """
    coords: dict[str, np.ndarray] = {}
    for dim_name, spec in spatial.items():
        lo = float(spec.min)
        hi = float(spec.max)
        spacing = getattr(spec, "grid_spacing", None)
        if spacing is None or float(spacing) <= 0:
            raise NumpyInterpreterError(
                f"expression initial condition needs a positive grid_spacing on "
                f"spatial dimension {dim_name!r} to build grid coordinates"
            )
        n_points = int(round((hi - lo) / float(spacing))) + 1
        coords[dim_name] = np.linspace(lo, hi, n_points)
    return coords


def _write_state_field(
    y0: np.ndarray,
    name: str,
    sl: slice,
    shape: tuple[int, ...],
    value: Any,
    *,
    origin: str,
) -> None:
    """Write one whole-state value into its ``y0`` block: a scalar broadcasts to
    every element, INLINE ARRAY DATA (a row-major nested JSON array, esm-spec
    §6.3 / §6.6.2) is validated against the state's grid ``shape`` and written
    element-by-element.

    The flat state vector enumerates this binding's array cells ROW-major
    (:func:`_linear_pos`: last index fastest), which is the order the authored
    nested array already reads in, so the validated array flattens straight into
    the block. (Julia and Rust lay their state vectors out column-major and
    transpose at the same seam; the per-cell VALUES are identical, which is all
    the cross-binding assertions compare.)
    """
    if not is_inline_array_value(value):
        y0[sl] = float(value)
        return
    arr = coerce_inline_array(name, value, tuple(shape) if shape else None, origin=origin)
    if not shape:
        raise SimulationError(
            f"{origin}[{name}]: inline array data was supplied for a 0-D state; only a "
            f"SHAPED unknown takes a nested array (esm-spec §6.6.2)"
        )
    y0[sl] = np.asarray(arr, dtype=float).reshape(-1)


def _apply_initial_conditions(
    y0: np.ndarray,
    state_layout: dict[str, slice],
    shapes: dict[str, tuple[int, ...]],
    state_names: list[str],
    initial_conditions: dict[str, Any],
) -> set[int]:
    """Write initial-value overrides into ``y0``, returning the flat positions
    they wrote.

    Keys may be bare (``"u[1]"``) or namespaced (``"Chem.u[1]"``); scalar state
    variables use a bare name without brackets. A whole-state key may carry a
    scalar (broadcast to every element, as before) or INLINE ARRAY DATA — a
    row-major nested JSON array matching the state's declared shape (esm-spec
    §6.6.2), which is what lets a column test supply a whole profile.
    """
    written: set[int] = set()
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
                    _write_state_field(
                        y0,
                        name,
                        state_layout[name],
                        shapes.get(name, ()),
                        value,
                        origin="initial_conditions",
                    )
                    sl = state_layout[name]
                    written.update(range(sl.start, sl.stop))
                    continue
            if is_inline_array_value(value):
                raise SimulationError(
                    f"initial_conditions[{key}]: inline array data names no state "
                    f"variable of the flattened system (esm-spec §6.6.2)"
                )
            continue
        _, flat_pos = resolved
        y0[flat_pos] = float(value)
        written.add(flat_pos)
    return written


def _aligned_ic_rhs(
    target: str, rhs: Expr, var_axes: dict[str, tuple[str, ...]], index_sets: Any
) -> Expr:
    """An array target's whole-array initialization right-hand side put in the
    target's index-set frame (esm-spec §4.3.4 rule 1, §11.4.3 "Arrays"): a
    lower-rank operand repeats along the axes it does not carry, aligned by
    NAME, so ``ic(aw) ~ aw0`` with ``aw`` over ``[lev, bin]`` and ``aw0`` over
    ``[lev]`` gives ``aw[k, b] = aw0[k]``. A ``faq`` with output indices states
    its own frame and is left alone."""
    axes = var_axes.get(target)
    if not axes or (isinstance(rhs, ExprNode) and is_aggregate_op(rhs.op) and rhs.output_idx):
        return rhs
    _refuse_unalignable_operand(target, rhs, var_axes)
    return align_expression(rhs, axes, var_axes, axis_sizes(index_sets or {}))


def _write_cells(y0: np.ndarray, cells: list[int], value: Any, rule: str) -> None:
    """Write ``value`` over the state positions ``cells`` (in the row-major
    order of the value): one number for every cell, or one per cell."""
    v = np.asarray(value, dtype=float).reshape(-1)
    if v.size == 1:
        y0[cells] = float(v[0])
    elif v.size == len(cells):
        y0[cells] = v
    else:
        raise SimulationError(
            f"{rule}: the value has {v.size} element(s) and the cells it sets are "
            f"{len(cells)} (esm-spec §11.4.3)"
        )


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


def _apply_initialization_system(
    flat: FlattenedSystem,
    y0: np.ndarray,
    planned: tuple[Any, set[int]] | None,
    *,
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    var_axes: dict[str, tuple[str, ...]],
    scope_arrays: dict[str, np.ndarray],
    param_values: dict[str, float],
    observed_scalars: dict[str, float],
    t0: float,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> dict[str, Any] | None:
    """Apply the initialization system ``planned`` by
    :func:`_plan_initialization_system` on the initial state ``y0``, which
    already holds the defaults, the explicit initial conditions and the
    supplied values. Each triangular step is evaluated in the start-of-run
    scope with every state's name bound to its starting value so far
    (``ic(w)`` read as ``w``) and written over the cells it sets. Returns the
    stripped ``initialization`` member when ``strip`` took the implicit part,
    else ``None``. Both the array and the scalar pathway run it."""
    from . import init_system as _init

    if planned is None:
        return None
    plan, supplied_algebraic = planned
    index_sets = flat.index_sets or {}

    def evaluate(expr: Expr, frame: tuple[str, ...] | None = None) -> np.ndarray:
        params = dict(param_values)
        arrays = dict(scope_arrays)
        for name, sl in state_layout.items():
            shape = shapes.get(name, ())
            if shape:
                arrays[name] = y0[sl].reshape(shape).copy()
            else:
                params[name] = float(y0[sl.start])
        body = ic_as_values(expr)
        if frame:
            body = align_expression(body, frame, var_axes, axis_sizes(index_sets))
        return np.asarray(
            _eval_buildtime_field(
                body,
                index_sets=index_sets,
                param_values=params,
                input_arrays=arrays,
                t=t0,
                observed_values=observed_scalars,
                const_array_boundaries=const_array_boundaries,
            ),
            dtype=float,
        )

    for target, value, cells in plan.steps:
        shape = tuple(shapes.get(target, ()))
        if shape and faq_output_box(value, index_sets) is None:
            # A whole-array value, aligned with the target by index-set name
            # (esm-spec §4.3.4, §11.4.3 "Arrays").
            _refuse_unalignable_operand(target, ic_as_values(value), var_axes)
            v = evaluate(value, var_axes.get(target) or None)
            try:
                v = np.broadcast_to(v, shape)
            except ValueError as err:
                raise SimulationError(
                    f"ic({target}): the right-hand side has shape {v.shape}, which does not "
                    f"broadcast over the target's {shape}"
                ) from err
        else:
            v = evaluate(value)
        _write_cells(y0, cells, v, f"ic({target})")
    if not plan.removed:
        return None
    _init.starting_points(
        plan,
        flat=flat,
        shapes=shapes,
        state_layout=state_layout,
        y0=y0,
        supplied_algebraic=supplied_algebraic,
        evaluate=evaluate,
    )
    return _init.initialization_member(
        plan, flat=flat, shapes=shapes, state_layout=state_layout, y0=y0
    )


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


def _iter_faq_points(lhs: ExprNode, ctx: EvalContext) -> tuple[list[str], list[list[int]]]:
    """Return ``(output_idx_symbols, expanded_ranges)`` for an aggregate LHS.

    Output ranges may be dense ``[lo, hi]`` tuples or ``{"from": <name>}``
    index-set references (RFC §5.2), resolved against ``ctx.index_sets``.
    """
    if lhs.ranges is None or lhs.output_idx is None:
        raise SimulationError("faq LHS missing output_idx/ranges")
    syms = [s for s in lhs.output_idx if isinstance(s, str)]
    ranges: list[list[int]] = []
    for s in syms:
        resolved = _resolve_range_spec(lhs.ranges[s], ctx)
        if isinstance(resolved, _RaggedRange):
            raise SimulationError(
                f"faq output index {s!r} cannot reference a ragged index set (RFC §5.2)"
            )
        ranges.append(_expand_range(resolved))
    return syms, ranges


def _scatter_faq_rhs(
    lhs: ExprNode,
    rhs: Expr,
    idx_exprs: list[Expr],
    head: str,
    ctx: EvalContext,
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    dy: np.ndarray,
) -> None:
    """Evaluate a faq ODE RHS through the interpreter and scatter
    it into ``dy`` — the single evaluation path for the
    ``aggregate(D(index(var, i…)), ranges) = <rhs>`` array-state derivative form.

    Two RHS shapes are supported:

    * A SELF-CONTAINED aggregate RHS (the discretized-stencil / sum-product form,
      possibly carrying a named ``semiring``, ``{"from": ...}`` index sets, a
      ``join`` / ``filter`` gate, or contracted reduction indices): the full NumPy
      interpreter materializes the whole output-box array in ONE pass — reductions
      and gates included — and each element is written to the matching flat-state
      slot. The LHS and RHS output boxes share index symbols, so element ``multi``
      of the result maps to ``var[idx_exprs(multi)]`` (a scalar result broadcasts
      to every cell).
    * A BARE-expression RHS that references the LHS output-index symbols: it is
      evaluated PER output cell with those symbols bound to the cell's index
      values, yielding one scalar per cell.

    Evaluating the RHS through the interpreter (rather than a hand-rolled unroll)
    keeps the reduction / semiring / index-set / join / filter semantics in ONE
    place — the interpreter's vectorized materialization is contractually
    byte-for-byte identical to its scalar fallback.
    """
    syms, ranges = _iter_faq_points(lhs, ctx)
    shape = shapes[head]
    layout_start = state_layout[head].start
    it = np.ndindex(*(len(r) for r in ranges)) if ranges else [()]
    # A self-contained aggregate binds its own output_idx internally and
    # materializes the whole output box in one pass; a bare expression references
    # the LHS output-index symbols and must be evaluated per cell with them bound.
    rhs_is_box = isinstance(rhs, ExprNode) and is_aggregate_op(rhs.op)
    result = np.asarray(eval_expr(rhs, ctx), dtype=float) if rhs_is_box else None
    prev_locals = dict(ctx.locals)
    try:
        for multi in it:
            for s, pos in zip(syms, multi):
                ctx.locals[s] = ranges[syms.index(s)][pos]
            idx_vals = [int(round(float(eval_expr(e, ctx)))) for e in idx_exprs]
            flat_pos = layout_start + _linear_pos(shape, idx_vals)
            if rhs_is_box:
                dy[flat_pos] = float(result[multi]) if result.ndim else float(result)
            else:
                dy[flat_pos] = float(eval_expr(rhs, ctx))
    finally:
        ctx.locals = prev_locals


def _apply_aggregate_ode_to_dy(
    lhs: ExprNode,
    rhs: Expr,
    ctx: EvalContext,
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    dy: np.ndarray,
) -> bool:
    """Evaluate the faq ODE form and scatter it into ``dy``.

    Handles ``faq(D(index(var, i, ...), t), ranges=...) = <rhs>`` — an array
    state derivative written over a range box. Returns ``True`` if ``lhs`` matched
    this shape (and its contribution was written into ``dy``), ``False`` otherwise
    so :func:`_apply_equation_to_dy` can fall through to its remaining cases.

    Every matching node is evaluated through the full NumPy interpreter via
    :func:`_scatter_faq_rhs` — the interpreter carries the reduction /
    semiring / index-set / join / filter semantics (and its vectorized
    materialization is contractually byte-for-byte identical to its scalar
    fallback), so there is no hand-rolled unroll to keep in sync.
    """
    if isinstance(lhs, ExprNode) and is_aggregate_op(lhs.op) and lhs.expr is not None:
        body = lhs.expr
        if isinstance(body, ExprNode) and body.op == "D" and body.args:
            inner = body.args[0]
            if isinstance(inner, ExprNode) and inner.op == "index" and inner.args:
                head = inner.args[0]
                if isinstance(head, str) and head in state_layout:
                    _scatter_faq_rhs(
                        lhs,
                        rhs,
                        inner.args[1:],
                        head,
                        ctx,
                        shapes,
                        state_layout,
                        dy,
                    )
                    return True
    return False


def _apply_equation_to_dy(
    eq: FlattenedEquation,
    ctx: EvalContext,
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    dy: np.ndarray,
) -> None:
    """Evaluate one equation and write its contribution into ``dy``.

    Handles three shapes:

    * ``D(scalar_state, t) = rhs`` — scalar state derivative.
    * ``D(index(var, k1, ...), t) = rhs`` — single element of an array state.
    * ``faq(D(index(var, i, ...), t), ranges=...) = <rhs>`` — array state
      derivative over a range box.
    """
    lhs = eq.lhs
    rhs = eq.rhs

    # Case A: bare-name state LHS — D(var, t) with var a bare string.
    if isinstance(lhs, ExprNode) and lhs.op == "D" and lhs.args:
        inner = lhs.args[0]
        if isinstance(inner, str):
            if inner not in state_layout:
                return
            shape = shapes.get(inner, ())
            if shape:
                # Whole-array derivative ``D(SST) = <array rhs>`` (esm-spec §11):
                # the declared-shape array state is integrated per cell. Evaluate
                # the array-valued RHS and scatter it element-wise across the
                # state's flat slots (a scalar RHS broadcasts to every cell).
                n = int(np.prod(shape))
                start = state_layout[inner].start
                arr = np.asarray(eval_expr(rhs, ctx), dtype=float)
                if arr.size == 1:
                    dy[start : start + n] = float(arr.reshape(-1)[0])
                elif arr.ndim == len(shape) and all(a in (1, s) for a, s in zip(arr.shape, shape)):
                    # RANK-MATCHED broadcast. A whole-array RHS already carries
                    # the state's rank, with extent 1 on any axis it does not
                    # vary over — the frame `index_alignment` puts a declared
                    # operand into (a `[lat]` field in a `[lon,lat,lev]` state
                    # arrives as `(1,2,1)`). Replicating it here is what makes
                    # the bare array-level spelling agree with the explicit
                    # `aggregate` spelling. The rank test is what keeps this from
                    # swallowing the ANONYMOUS mismatches below: a bare `(2,)`
                    # result for a 3-D state has the wrong rank and still errors
                    # rather than being right-aligned onto the last axis.
                    dy[start : start + n] = np.broadcast_to(arr, shape).reshape(-1)
                elif arr.size == n:
                    dy[start : start + n] = arr.reshape(-1)
                else:
                    raise SimulationError(
                        f"D({inner}): RHS produced {arr.size} elements for a "
                        f"state of shape {shape} ({n} cells)"
                    )
                return
            val = float(eval_expr(rhs, ctx))
            dy[state_layout[inner].start] = val
            return
        if isinstance(inner, ExprNode) and inner.op == "index" and inner.args:
            head = inner.args[0]
            if isinstance(head, str) and head in state_layout:
                idx_vals = [int(round(float(eval_expr(e, ctx)))) for e in inner.args[1:]]
                shape = shapes[head]
                flat_pos = state_layout[head].start + _linear_pos(shape, idx_vals)
                val = float(eval_expr(rhs, ctx))
                dy[flat_pos] = val
                return

    # Case B: faq LHS wrapping D(index(var, ...)).
    if _apply_aggregate_ode_to_dy(lhs, rhs, ctx, shapes, state_layout, dy):
        return

    # Case C: an equation left over after elimination whose LHS matched neither a
    # scalar/element state derivative (Case A) nor an aggregate ODE (Case B), so
    # nothing is written to ``dy``. Every such shape leaves the state the equation
    # was meant to constrain frozen at its initial value while the run reports
    # that as its trajectory, which esm-spec §9.6.6 makes a refusal rather than a
    # number. ``_build_numpy_rhs`` refuses these at the build, so the raises below
    # are the backstop for a hand-built FlattenedSystem that reaches the RHS
    # directly.
    #
    # The ``ic`` guard is defensive only: flatten classifies ``ic`` equations out
    # of ``equations`` into ``field_ics`` (esm-libraries-spec §4.7.5 step 4), so
    # none reaches here from a flattened system. It is kept for a hand-built
    # FlattenedSystem, where an ``ic`` LHS is an intentional no-op on the RHS (its
    # value is folded into u0 at build time) and must not be refused.
    if isinstance(lhs, ExprNode) and lhs.op == "ic":
        return
    # An IMPLICIT equation is refused at `esm_problem`'s front door; this is the
    # same refusal for a hand-built FlattenedSystem that reaches the RHS
    # directly, where warning and carrying on would report the initial value.
    if is_implicit_lhs(lhs):
        raise UnsupportedConstructError(
            "implicit equation",
            f"with LHS {eq.lhs!r}",
            "Python array interpreter",
        )
    raise UnsupportedConstructError(
        "algebraic equation",
        f"`{show_equation(eq.lhs, eq.rhs)}`, whose left-hand "
        f"side is neither a state derivative nor a name this build resolved to an "
        f"observed definition,",
        "Python array interpreter",
    )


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
    shapes: dict[str, tuple[int, ...]],
    index_sets: dict[str, Any],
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
            shape = shapes.get(target)
            if shape and whole_definition_target(lhs) == target:
                _check_whole_faq_shape(target, eq.rhs, shape, index_sets)
            continue
        raise UnsupportedConstructError(
            "algebraic equation",
            f"`{show_equation(lhs, eq.rhs)}`, whose left-hand "
            f"side is neither a derivative of an integrated state nor a definition "
            f"this build resolved to an observed,",
            "Python array interpreter",
        )


def _check_whole_faq_shape(
    target: str, rhs: Expr, shape: tuple[int, ...], index_sets: dict[str, Any]
) -> None:
    """Check the same shape and broadcast cases as the driver for a static FAQ box."""
    try:
        box = faq_output_box(rhs, index_sets)
    except ValueError:
        return  # The extents must be resolved at evaluation time.
    if box is None:
        return
    rhs_shape = tuple(max(0, hi - lo + 1) for lo, hi in box)
    rhs_size = math.prod(rhs_shape)
    if rhs_size in (1, math.prod(shape)) or (
        len(rhs_shape) == len(shape) and all(a in (1, b) for a, b in zip(rhs_shape, shape))
    ):
        return
    raise SimulationError(
        f"D({target}): RHS produces {rhs_size} elements for a state of shape {shape} "
        f"({math.prod(shape)} cells)"
    )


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
    stack: list[Any] = [expr]
    while stack:
        e = stack.pop()
        if isinstance(e, str):
            refs.add(e)
        elif isinstance(e, ExprNode):
            stack.extend(iter_children(e))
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


def _time_varying_observeds(
    ordered_observed: list[tuple[str, Expr]],
    state_names: set[str],
) -> set[str]:
    """Names of observeds that change in time (transitively reference a state or ``t``).

    ``ordered_observed`` is already dependency-sorted, so a single forward pass
    propagates time-variance: an observed is time-varying if it references a
    state variable, ``t``, or another already-seen time-varying observed.
    The complement is constant along the trajectory and can be evaluated once
    and broadcast instead of re-sampled at every output node (the common case
    for a fixed-geometry area whose inputs are constants/parameters).
    """
    state_and_t = set(state_names) | {"t"}
    varying: set[str] = set()
    for name, rhs in ordered_observed:
        refs = _expr_referenced_names(rhs)
        if (refs & state_and_t) or (refs & varying):
            varying.add(name)
    return varying


def _loader_volatile_observeds(
    ordered_observed: list[tuple[str, Expr]],
    volatile_loader_names: set[str],
) -> set[str]:
    """Names of observeds that change between cadence SEGMENTS (transitively
    reference a ``discrete``-cadence loader field).

    The loader analog of :func:`_time_varying_observeds`: the same single forward
    pass over the dependency-ordered observeds, but propagating loader-volatility
    instead of state/``t``-variance. An observed is volatile if it references a
    discrete loader field (whose slice the segment driver refreshes at each
    cadence boundary — :func:`simulation_loaders._run_cadence_segmented_solve`) or
    another already-seen volatile observed.

    Its complement — the loader-INVARIANT observeds — depends only on constant
    geometry, parameters, and ``const``-cadence loaders (all fixed for the whole
    run), so it evaluates to the SAME arrays every segment. That is precisely the
    conservative-regrid GEOMETRY (the ``A_ij`` overlap-area clip, its row-sums
    ``A_j``, the normalized weights ``W_ij``) — the expensive half — which the
    build can materialize ONCE and reuse across every segment instead of
    rebuilding per hour. ``volatile_loader_names`` is
    ``{lf.name for lf in flat.loader_fields if lf.cadence == "discrete"}``; empty
    (every loader const, or no loaders) ⇒ every static observed is invariant.
    """
    volatile: set[str] = set()
    for name, rhs in ordered_observed:
        refs = _expr_referenced_names(rhs)
        if (refs & volatile_loader_names) or (refs & volatile):
            volatile.add(name)
    return volatile


def rule_label(eq: FlattenedEquation) -> str:
    """The name a compiler refusal or a report entry gives one driver equation.

    Component-qualified, because that is what the caller reads the document in:
    ``equation D(Chem.O3)`` for a derivative, and the equation as written for
    anything else. Observeds are labelled ``observed <flattened name>`` where
    they are materialized (:func:`_materialize_one_observed`).
    """
    target = _differentiated_lhs_target(eq.lhs)
    if target is not None:
        return f"equation D({target})"
    return f"equation {show_expr(eq.lhs)}"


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


def _const_array_observed_names(ordered_observed: list[tuple[str, Expr]]) -> frozenset[str]:
    """The observeds defined by a ``const`` array: an ``index`` on one is a
    const-array gather (esm-spec §4.3.3, ``EvalContext.const_array_names``)."""
    return frozenset(
        name
        for name, rhs in ordered_observed
        if isinstance(rhs, ExprNode) and rhs.op == "const" and isinstance(rhs.value, (list, tuple))
    )


@dataclass
class BuildInspection:
    """Observability record for :func:`simulate` — the Python mirror of the
    Julia binding's ``BuildInspection`` (``build_evaluator(...; inspect=…)``).

    Pass one via the ``inspect`` keyword
    (``esm_problem(file, tspan, inspect=BuildInspection())``) and the NumPy
    array/PDE pathway fills it with named BUILD-TIME products that are
    otherwise internal to the evaluator:

    * ``setup_arrays`` — the materialized build-time geometry arrays, keyed by
      (flattened) observed name: the per-pair overlap-area matrix ``A_ij``,
      its row-sums ``A_j``, the normalized weights ``W_ij``, and every other
      STATE-FREE array-valued observed (no transitive state / ``t``
      reference), evaluated once at build. This is the official inspection
      surface for conformance runners that gate per-pair regridding values
      (CONFORMANCE_SPEC §5.8).
    * ``const_arrays`` — the build-time array registry: the provider-/
      loader-injected input arrays.
    * ``observed_exprs`` — the dependency-ordered observed substitution map
      (flattened name → RHS expression), exactly as the RHS driver
      materializes it each step.
    * ``params`` — the resolved SCALAR parameter values (model defaults with
      any ``parameter_overrides`` applied), keyed by (flattened) parameter
      name. These are load-time CONSTANTS, so a build-time cellwise evaluation
      (``evaluate_cellwise``, a §6.6.5 analytic ``reference``, coordinate-
      expression ``ic`` seeding) may bind them into scope — while STATE stays
      out of scope. The observed-assertion form already binds them (a state-
      free observed is materialized into ``setup_arrays`` with these values);
      ``params`` exposes the same map for the reference / ``ic`` positions.

    Filling the record never changes the simulation: the returned
    :class:`Solution` is identical with or without ``inspect``
    (nothing downstream consults the record). Only the NumPy array-op pathway
    fills it; the scalar SymPy pathway accepts and ignores it.
    """

    setup_arrays: dict[str, np.ndarray] = field(default_factory=dict)
    const_arrays: dict[str, Any] = field(default_factory=dict)
    observed_exprs: dict[str, Expr] = field(default_factory=dict)
    params: dict[str, float] = field(default_factory=dict)
    # Array-only parameters contribute to alias ambiguity even without a
    # scalar value in params.
    _parameter_names: frozenset[str] | None = field(default=None, init=False, repr=False)


@dataclass
class _NumpyRhsBuild:
    """Everything needed to evaluate (and integrate) a discretized array/PDE
    RHS: the ``rhs_function(t, y)`` closure plus the layout metadata its callers
    need after the fact (state names, shapes, layout, params, observeds)."""

    rhs_function: Callable[[float, Any], Any]
    y0: Any
    total_size: int
    state_names: list[str]
    shapes: dict[str, tuple[int, ...]]
    state_layout: dict[str, slice]
    param_values: dict[str, float]
    ordered_observed: list[tuple[str, Expr]]
    elem_names: list[str]
    # The same bound input arrays the RHS uses, including shaped parameters
    # and setup factors. Output-time reads must preserve one-element axes too.
    input_arrays: dict[str, np.ndarray] = field(default_factory=dict)
    axis_valued_input_names: frozenset[str] = frozenset()
    # The const-array registry (CONFORMANCE_SPEC §5.5.5): the observeds defined
    # by a ``const`` array and the shaped parameters whose document-supplied
    # value is bound as an array. An ``index`` on one fails closed out of range.
    const_array_names: frozenset[str] = frozenset()
    const_array_boundaries: Mapping[str, Sequence[str]] = field(default_factory=dict)
    # State-free observeds materialized ONCE at build (the const-geometry hoist):
    # ``static_observed`` scalars land in ``static_observed_values``, arrays in
    # ``static_derived_rings``; ``varying_observed`` is the (dependency-ordered)
    # subset that transitively references state / ``t`` and so must be re-evaluated
    # each step. Both the per-step RHS and the output-time observed reconstruction
    # seed a context with the static products and evaluate only ``varying_observed``
    # — identical numerics (a state-free body is constant along the trajectory),
    # but the expensive const geometry (e.g. a conservative-regrid ``A_ij`` clip)
    # runs once instead of per step. Empty when every observed is time-varying.
    varying_observed: list[tuple[str, Expr]] = field(default_factory=list)
    static_observed_values: dict[str, float] = field(default_factory=dict)
    static_derived_rings: dict[str, np.ndarray] = field(default_factory=dict)
    # Why each static observed the tolerant hoist DROPPED failed to evaluate
    # (``{name: first evaluation error}``): a skip cascades through everything
    # downstream, so a reader of a missing name (prepare.observed_field) uses
    # this to report the ROOT cause instead of the far-downstream symptom.
    static_skip_reasons: dict[str, str] = field(default_factory=dict)
    # Keyed-factor scope map (bare ragged offsets/values factor → in-scope
    # variable; see numpy_interpreter.ragged_factor_scope). Threaded into every
    # EvalContext this build spawns. Empty without ragged index sets.
    factor_scope: dict[str, str] = field(default_factory=dict)
    # Declared 1-D shape index set per flattened variable (see
    # :func:`_var_index_sets`): what a §5.5.6 ``join.overlap`` gate resolves its
    # envelope factors through. Threaded into every EvalContext this build spawns.
    var_index_sets: dict[str, str] = field(default_factory=dict)
    # Declared per-variable ``element_type`` (see :func:`_element_types`).
    # Threaded into every EvalContext this build spawns. Empty for every document
    # that declares no per-variable precision.
    element_types: dict[str, str] = field(default_factory=dict)
    # Value-invention derived-index-set extents (RFC §6.1), keyed by the producing
    # Did this system declare value-invention producer states (candidate-set
    # membership)? Such a system legitimately has an EMPTY ODE state
    # vector — the producers are materialized at setup and dropped from the ODE —
    # so `solve` must not read `total_size == 0` as "nothing to integrate".
    has_value_invention_states: bool = False
    # aggregate's `id` (the `from_faq` target): the build-time `distinct`
    # front-door's distinct-set cardinality, materialized ONCE at setup by
    # :func:`value_invention.materialize_value_invention` and threaded into every
    # EvalContext as :attr:`EvalContext.derived_extents` so a `kind:"derived"` set
    # resolves through the DESIGNED relational path. Empty when the system has no
    # value-invention producer (byte-identical to before).
    derived_extents: dict[str, int] = field(default_factory=dict)
    # Value-invention derived-set MEMBERS keyed by producing faq id (Phase 3
    # pushdown hooks: the member_factor feedback source and the contract-record
    # support set a `prepare` caller reports). Empty without a producer.
    vi_members: dict[str, list] = field(default_factory=dict)
    # The stripped object's `initialization` member (API_SPEC §5.8): the truly
    # implicit part of the initialization system this build handed to the
    # caller under `strip` class `initialization`, or ``None``.
    init_stripped: dict[str, Any] | None = None


def _resolve_field_ic(
    target: str,
    rhs: Expr,
    shape: tuple[int, ...],
    loader_arrays: dict[str, np.ndarray],
    index_sets: dict[str, Any] | None = None,
    param_values: dict[str, float] | None = None,
    t0: float = 0.0,
    observed_values: dict[str, float] | None = None,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> np.ndarray:
    """Resolve a scoped-reference / array ``ic`` equation's whole initial field
    (esm-spec §11.4.1), shaped ``shape``. The right-hand side is evaluated ONCE,
    as a whole field, in the start-of-run scope of esm-spec §11.4.2: parameters
    bind via ``param_values``, data and the materialized observeds via
    ``loader_arrays`` (0-D observeds via ``observed_values``), and ``t`` is the
    run's start ``t0``. STATE is not in scope.

    Supported RHS forms, in order:

    1. A LOADED FIELD — a bare reference to a ``loader_arrays`` entry supplying
       the initial field over the lifted grid, read directly when its rank
       matches the target grid; a single-element field is broadcast. The
       registry also carries the start-of-run array scope: a shaped parameter's
       inline column, data-fed fields at ``t0``, and every state-free array
       observed the ic reads (:func:`_buildtime_observed_arrays`), so
       ``ic(u) ~ theta0`` over a ``const`` gather resolves here.
    2. A BROADCAST CONSTANT — a numeric RHS applied to every cell.
    3. AN EXPRESSION — an elementwise expression over array-producing
       ``faq``/``makearray`` nodes, coordinates, parameters, data and observeds
       (e.g. ``cos(pi * x_coord)`` where ``x_coord`` is a grid-geometry
       aggregate expanded from a §9.7 template import), evaluated through the
       official NumPy interpreter; a scalar result is broadcast.

    Anything else is a hard error, so a scoped-reference ic that cannot be
    resolved is never silently dropped. Mirrors tree_walk.jl ``_resolve_field_ic``.
    """
    if isinstance(rhs, str) and rhs in loader_arrays:
        return _fit_ic_field(target, np.asarray(loader_arrays[rhs], dtype=float), shape, rhs)
    if isinstance(rhs, (int, float)) and not isinstance(rhs, bool):
        return np.full(shape, float(rhs), dtype=float)
    if isinstance(rhs, str) and observed_values and rhs in observed_values:
        return np.full(shape, float(observed_values[rhs]), dtype=float)
    # Any other bare name — the independent variable (bound to ``t0``), a
    # scalar parameter — is an expression of one leaf, evaluated as one.
    if isinstance(rhs, (ExprNode, str)):
        try:
            value = _eval_buildtime_field(
                rhs,
                index_sets=index_sets,
                param_values=param_values,
                input_arrays=loader_arrays,
                t=t0,
                observed_values=observed_values,
                const_array_boundaries=const_array_boundaries,
            )
        except (NumpyInterpreterError, SimulationError, ValueError):
            # An expression the build-time interpreter cannot resolve (unresolved
            # symbol / bad shape) falls through to the hard error below; other
            # exception types are genuine bugs and must surface.
            value = None
        if value is not None:
            arr = np.asarray(value, dtype=float)
            if arr.ndim == 0:
                return np.full(shape, float(arr), dtype=float)  # scalar, broadcast
            if arr.ndim == len(shape):
                return _fit_ic_field(target, arr, shape, None)
            raise SimulationError(
                f"ic({target}): coordinate expression evaluates to ndim="
                f"{arr.ndim}, which does not match the {len(shape)}-D lifted "
                f"target grid"
            )
    detail = f" (no loader_arrays entry named {rhs!r})" if isinstance(rhs, str) else ""
    raise SimulationError(
        f"ic({target}): RHS is neither a loaded const-array field, a constant, "
        f"nor a per-cell coordinate expression{detail}; supply the initial "
        f"field via the data-Provider seam or a grid-geometry expression"
    )


def _fit_ic_field(
    target: str, arr: np.ndarray, shape: tuple[int, ...], name: str | None
) -> np.ndarray:
    """``arr`` laid over the target grid ``shape``: read cell for cell when the
    ranks match (a field at least as large as the grid, as the per-cell read
    always allowed), broadcast when it holds a single element."""
    if arr.ndim == len(shape) and all(a >= n for a, n in zip(arr.shape, shape)):
        return arr[tuple(slice(0, n) for n in shape)]
    if arr.ndim == len(shape) and all(a == 1 or a == n for a, n in zip(arr.shape, shape)):
        # A lower-rank operand aligned by index-set name (esm-spec §4.3.4) has
        # a unit axis where it repeats.
        return np.broadcast_to(arr, shape).copy()
    if arr.size == 1:
        return np.full(shape, float(arr.reshape(-1)[0]), dtype=float)
    what = f"loaded field {name!r}" if name is not None else "its right-hand side"
    raise SimulationError(
        f"ic({target}): {what} has shape {arr.shape}, which does not cover the "
        f"{len(shape)}-D lifted target grid {tuple(shape)}"
    )


def _eval_buildtime_field(
    expr: Expr,
    index_sets: dict[str, Any] | None = None,
    param_values: dict[str, float] | None = None,
    input_arrays: dict[str, np.ndarray] | None = None,
    t: float = 0.0,
    observed_values: dict[str, float] | None = None,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> float | np.ndarray:
    """Evaluate a state-free build-time expression (grid geometry, §6.6.5
    analytic references) through the official NumPy interpreter. Array-
    producing ``faq``/``makearray`` nodes yield ndarrays; elementwise
    ops broadcast over them.

    STATE references are not in scope — the context carries no states, so any
    state reference raises. Model PARAMETERS (load-time constants) ARE in scope
    when supplied via ``param_values`` (name → value): a parameter-dependent
    coordinate expression / reference then resolves (esm-spec §6.6.5).
    ``input_arrays`` binds the build-time ARRAY scope — a shaped parameter's
    inline column, a provider-seeded field, and the STATE-FREE array observeds
    :func:`_buildtime_observed_arrays` materialized — under their own names.

    ``t`` binds the independent variable and ``observed_values`` the 0-D
    observeds already evaluated. Both matter only to an ``ic`` right-hand side,
    whose start-of-run scope binds ``t`` to the run's start ``t0`` and admits
    observeds over it (esm-spec §11.4.2); every other build-time caller leaves
    them at their defaults."""
    from .numpy_interpreter import EvalContext as _EvalCtx
    from .numpy_interpreter import eval_expr as _eval_expr

    ctx = _EvalCtx(
        state_layout={},
        state_shapes={},
        param_values=dict(param_values or {}),
        observed_values=dict(observed_values or {}),
        y=np.empty((0,), dtype=float),
        t=float(t),
        index_sets=dict(index_sets or {}),
        input_arrays=dict(input_arrays or {}),
        axis_valued_input_names=frozenset(input_arrays or {}),
        const_array_names=frozenset(const_array_boundaries or {}),
        const_array_boundaries=const_array_boundaries or {},
    )
    return _eval_expr(expr, ctx)


def _ic_state_read(
    rhs: Expr,
    definitions: dict[str, list[Expr]],
    states: set[str],
    bound: Callable[[str], bool] = lambda _name: False,
) -> tuple[list[str], str] | None:
    """The first state an ``ic`` right-hand side reads, and the chain of
    observeds that reaches it: ``(chain, state)``, or ``None`` when it reads none
    (esm-spec §11.4.2).

    ``definitions`` maps each observed to its defining right-hand side(s);
    ``states`` is every unknown that is not an observed. A name ``bound`` says is
    supplied as data (a provider, a caller array) is a value, not a definition to
    follow: loaded data beats a document-side definition of the same name.
    Names are visited in sorted order so the diagnostic is deterministic.
    """
    clean: set[str] = set()

    def walk(exprs: list[Expr], path: list[str]) -> tuple[list[str], str] | None:
        refs: set[str] = set()
        for e in exprs:
            refs |= {e} if isinstance(e, str) else _expr_referenced_names(e)
        for ref in sorted(refs):
            if ref in states and not bound(ref):
                return path, ref
        for ref in sorted(refs):
            if ref in clean or ref in path or ref not in definitions or bound(ref):
                continue
            hit = walk(definitions[ref], [*path, ref])
            if hit is not None:
                return hit
            clean.add(ref)
        return None

    return walk([rhs], [])


def _refuse_ic_state_reads(
    ic_eqs: Iterable[tuple[str, Expr]],
    definitions: dict[str, list[Expr]],
    states: set[str],
    bound: Callable[[str], bool] = lambda _name: False,
) -> None:
    """Raise :class:`IcReadsStateError` for the first ``ic`` whose right-hand
    side reads a state (esm-spec §11.4.2)."""
    for target, rhs in ic_eqs:
        hit = _ic_state_read(rhs, definitions, states, bound)
        if hit is not None:
            chain, state = hit
            raise IcReadsStateError(target, state, chain)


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


def refuse_ic_reads_state(
    flat: FlattenedSystem, bound: Callable[[str], bool] = lambda _name: False
) -> None:
    """Refuse, at construction, an ``ic`` right-hand side that reads a state
    directly or through observeds (esm-spec §11.4.2, ``ic_reads_state``).

    Run on the flattened system, ahead of any build, so the refusal is the same
    whichever engine then builds the Problem. ``bound`` says which names data
    supplies (see :func:`_ic_state_read`).
    """
    if not flat.field_ics and not flat.initialization_equations:
        return
    definitions, states = _ic_observed_definitions(flat)
    _refuse_ic_state_reads(flat.field_ics, definitions, states, bound)
    # Every other initialization equation holds at `t0` only too: one that
    # reads a state's trajectory value outside `ic` — `D(x) ~ -(x - ic(x))/tau`
    # — is refused the same way (esm-spec §11.4.2). A state here is every
    # unknown that is not an observed, an ODE state or not.
    from .init_system import refuse_trajectory_reads

    unknowns = (set(flat.state_variables) | states) - set(definitions)
    refuse_trajectory_reads(flat.initialization_equations, definitions, unknowns, bound)


def initialization_reads(
    flat: FlattenedSystem, steps: Sequence[tuple[str, Expr, Any]] | None = None
) -> list[tuple[str, Expr]]:
    """What the equations of the initialization system read outside ``ic``,
    as ``(label, expression)`` pairs: each side with its ``ic`` subtrees
    zeroed (esm-spec §11.4.2). A bare observed, a parameter, data or ``t`` an
    equation reads there is evaluated in the start-of-run scope, exactly as
    for an explicit initial condition's right-hand side. Given the ``steps``
    of a plan, only the values those steps evaluate."""
    from .init_system import outside_ic

    sides = (
        [side for eq in flat.initialization_equations or [] for side in (eq.lhs, eq.rhs)]
        if steps is None
        else [value for _target, value, _cells in steps]
    )
    out: list[tuple[str, Expr]] = []
    for side in sides:
        body = outside_ic(side)
        if isinstance(body, (str, ExprNode)):
            out.append(("the initialization system", body))
    return out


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


def start_of_run_observeds(
    flat: FlattenedSystem,
    ic_eqs: list[tuple[str, Expr]],
    param_values: dict[str, float],
    t0: float,
) -> tuple[dict[str, np.ndarray], dict[str, float]]:
    """The observeds the explicit initial conditions ``ic_eqs`` and the
    equations of the initialization system read, evaluated once in the
    start-of-run scope (esm-spec §11.4.2) with no data bound: ``(arrays,
    scalars)``. For the scalar (SymPy) pathway."""
    pairs = [*ic_eqs, *initialization_reads(flat)]
    if not pairs:
        return {}, {}
    definitions, states = _ic_observed_definitions(flat)
    observed_eqs = [(n, rhs) for n, rhss in definitions.items() if len(rhss) == 1 for rhs in rhss]
    ordered = _order_observed_equations(
        observed_eqs, set(definitions), _element_types(flat), flat=flat
    )
    return _buildtime_observed_arrays(
        pairs, ordered, states, param_values, {}, index_sets=flat.index_sets, t0=t0
    )


def start_of_run_scalar_ics(
    flat: FlattenedSystem,
    ic_eqs: list[tuple[str, Expr]],
    param_values: dict[str, float],
    t0: float,
) -> dict[str, float]:
    """Each 0-D ``ic`` of ``ic_eqs`` evaluated in the start-of-run scope
    (esm-spec §11.4.2): parameters, ``t`` bound to ``t0``, and the observeds
    over them, each evaluated once. For the scalar (SymPy) pathway, which binds
    no data and has no observed machinery of its own; an ``ic`` that reads a
    state is refused with :class:`IcReadsStateError`."""
    if not ic_eqs:
        return {}
    arrays, scalars = start_of_run_observeds(flat, ic_eqs, param_values, t0)
    return {
        target: resolve_scalar_ic(
            target,
            rhs,
            param_values=param_values,
            index_sets=flat.index_sets,
            t0=t0,
            input_arrays=arrays,
            observed_values=scalars,
        )
        for target, rhs in ic_eqs
    }


def _buildtime_observed_arrays(
    ic_eqs: list[tuple[str, Expr]],
    ordered_observed: list[tuple[str, Expr]],
    state_names: Iterable[str],
    param_values: dict[str, float],
    loader_arrays: dict[str, np.ndarray],
    index_sets: dict[str, Any] | None = None,
    t0: float = 0.0,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> tuple[dict[str, np.ndarray], dict[str, float]]:
    """Materialize the observeds an ``ic`` right-hand side reads, in the
    start-of-run scope (esm-spec §11.4.2; §6.6.5 "Build-time evaluation scope").

    Returns ``(arrays, scalars)``: the array-valued observeds and the 0-D ones,
    each evaluated ONCE, as a whole, at the run's start. An observed is in the
    scope when it reads only parameters (scalar or shaped), inline ``const``
    data, data (``loader_arrays``, which the caller holds at their ``t0``
    values), coordinates, ``t`` (bound to ``t0``) and other such observeds. An
    ``ic`` that reads a state, directly or through observeds, is refused with
    :class:`IcReadsStateError` before anything is evaluated: it is never
    evaluated with the state at a placeholder value.

    Only the observeds an ``ic`` actually reads (transitively) are evaluated, in
    the caller's dependency order. One that does not evaluate is SKIPPED rather
    than raised on: it is then not in scope, and the resolver's own diagnostic
    reports the unusable RHS.
    """
    if not ic_eqs:
        return {}, {}
    defs: dict[str, Expr] = dict(ordered_observed)
    states = set(state_names)
    _refuse_ic_state_reads(
        ic_eqs, {n: [r] for n, r in defs.items()}, states, lambda n: n in loader_arrays
    )
    if not defs:
        return {}, {}

    wanted: set[str] = set()
    stack: list[Expr] = [rhs for _target, rhs in ic_eqs]
    while stack:
        e = stack.pop()
        for ref in {e} if isinstance(e, str) else _expr_referenced_names(e):
            if ref in defs and ref not in loader_arrays and ref not in wanted:
                wanted.add(ref)
                stack.append(defs[ref])
    if not wanted:
        return {}, {}

    arrays: dict[str, np.ndarray] = {}
    scalars: dict[str, float] = {}
    scope: dict[str, np.ndarray] = dict(loader_arrays)
    for name, body in ordered_observed:
        if name not in wanted:
            continue
        try:
            value = _eval_buildtime_field(
                body,
                index_sets=index_sets,
                param_values=param_values,
                input_arrays=scope,
                t=t0,
                observed_values=scalars,
                const_array_boundaries=const_array_boundaries,
            )
        except (NumpyInterpreterError, SimulationError, ValueError, TypeError, KeyError):
            continue
        if value is None:
            continue
        if np.ndim(value) == 0:
            scalars[name] = float(value)
            continue
        arr = np.asarray(value, dtype=float)
        arrays[name] = arr
        scope[name] = arr
    return arrays, scalars


def _fold_field_ics(
    y0: np.ndarray,
    field_ic_eqs: list[tuple[str, Expr]],
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    loader_arrays: dict[str, np.ndarray],
    index_sets: dict[str, Any] | None = None,
    param_values: dict[str, float] | None = None,
    t0: float = 0.0,
    observed_values: dict[str, float] | None = None,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> None:
    """Fold every scoped-reference / array ``ic`` equation into ``y0``
    (esm-spec §11.4.1), evaluating each right-hand side once as a whole field in
    the start-of-run scope (§11.4.2). Each target must name a lifted/array state
    of the flattened system; an unresolved target or RHS is a hard error. Model
    PARAMETERS (load-time constants) bind via ``param_values``; STATE is not in
    scope."""
    for target, rhs in field_ic_eqs:
        if target not in state_layout:
            raise SimulationError(
                f"ic({target}): scoped-reference target is not a state variable "
                f"of the flattened system"
            )
        shape = tuple(shapes.get(target, ()))
        if not shape:
            raise SimulationError(
                f"ic({target}): scoped-reference target resolves to no array cells; "
                f"the target must name a lifted/array state variable"
            )
        # A `faq` with output indices sets the cells of its ranges only
        # (esm-spec §11.4.3, "Explicit initial conditions"); a pointwise
        # filter's excluded cell takes the semiring's 0. The other cells keep
        # what the defaults gave them.
        try:
            ranges = faq_output_box(rhs, index_sets or {})
        except ValueError as err:
            raise SimulationError(f"ic({target}): {err}") from err
        if ranges is not None:
            if len(ranges) == len(shape) and any(
                (lo, hi) != (1, n) for (lo, hi), n in zip(ranges, shape)
            ):
                from .init_system import target_cells

                box = _eval_buildtime_field(
                    rhs,
                    index_sets=index_sets,
                    param_values=param_values,
                    input_arrays=loader_arrays,
                    t=t0,
                    observed_values=observed_values,
                    const_array_boundaries=const_array_boundaries,
                )
                cells = target_cells(target, rhs, shapes, state_layout, index_sets)
                _write_cells(y0, cells, box, f"ic({target})")
                continue
        field_value = _resolve_field_ic(
            target,
            rhs,
            shape,
            loader_arrays,
            index_sets=index_sets,
            param_values=param_values,
            t0=t0,
            observed_values=observed_values,
            const_array_boundaries=const_array_boundaries,
        )
        # The state vector is laid out row-major (`_linear_pos`: last index
        # fastest), which is NumPy's C order.
        y0[state_layout[target]] = np.ascontiguousarray(field_value, dtype=float).reshape(-1)


def resolve_scalar_ic(
    target: str,
    rhs: Expr,
    param_values: dict[str, float] | None = None,
    index_sets: dict[str, Any] | None = None,
    t0: float = 0.0,
    input_arrays: dict[str, np.ndarray] | None = None,
    observed_values: dict[str, float] | None = None,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> float:
    """Evaluate one 0-D ``ic`` equation's RHS to its scalar initial value.

    esm-spec §11.4: "A 0-D component's `ic` RHS is a scalar". It is evaluated
    once, at the run's start, in the start-of-run scope of §11.4.2: literals,
    every parameter (``param_values``, ``parameter_overrides``-or-default), data
    at its ``t0`` value and the array observeds over it (``input_arrays``), the
    0-D observeds (``observed_values``), and ``t`` bound to ``t0``. Model STATE
    is not in scope (there is no trajectory value at build time).

    An RHS that does not fold to a scalar is a hard error, so a declared
    initial condition is never silently dropped — the failure mode this
    function exists to end. Mirrors the Julia tree-walk `_fold_ic_equations`
    scalar branch.
    """
    if isinstance(rhs, (int, float)) and not isinstance(rhs, bool):
        return float(rhs)
    try:
        value = _eval_buildtime_field(
            rhs,
            index_sets=index_sets,
            param_values=param_values,
            input_arrays=input_arrays,
            t=t0,
            observed_values=observed_values,
            const_array_boundaries=const_array_boundaries,
        )
    except (NumpyInterpreterError, SimulationError, ValueError) as err:
        raise SimulationError(
            f"ic({target}): RHS must evaluate to a scalar for a 0-D state "
            f"(esm-spec §11.4); parameters, data, observeds over them and `t` are in "
            f"scope, state is not ({err})"
        ) from err
    if value is None or np.size(value) != 1:
        raise SimulationError(
            f"ic({target}): RHS of a 0-D state must fold to a SCALAR (esm-spec §11.4), not a field"
        )
    return float(np.asarray(value, dtype=float).reshape(-1)[0])


def _fold_scalar_ics(
    y0: np.ndarray,
    scalar_ic_eqs: list[tuple[str, Expr]],
    state_layout: dict[str, slice],
    index_sets: dict[str, Any] | None = None,
    param_values: dict[str, float] | None = None,
    t0: float = 0.0,
    input_arrays: dict[str, np.ndarray] | None = None,
    observed_values: dict[str, float] | None = None,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> None:
    """Fold every 0-D ``ic`` equation into its ``y0`` slot (esm-spec §11.4),
    evaluated in the start-of-run scope (§11.4.2). A target that is not a state
    of this system is refused: ``ic`` of a parameter is refused at load
    (esm-spec §4.2), or migrated into its ``default`` for a document below esm
    2.5.0 (§11.4.4), so nothing legitimate reaches here without a slot."""
    for target, rhs in scalar_ic_eqs:
        if target not in state_layout:
            raise SimulationError(
                f"ic({target}): the target is not a state variable of the flattened system"
            )
        y0[state_layout[target]] = resolve_scalar_ic(
            target,
            rhs,
            param_values=param_values,
            index_sets=index_sets,
            t0=t0,
            input_arrays=input_arrays,
            observed_values=observed_values,
            const_array_boundaries=const_array_boundaries,
        )


def scalar_ic_equations(flat: FlattenedSystem) -> list[tuple[str, Expr]]:
    """Every ``ic(<0-D state>) ~ <scalar>`` equation of a flattened system
    (esm-spec §11.4), as ``(target_state_name, rhs)`` pairs in document order.

    Array-shaped / lifted targets (§11.4.1) are excluded — their per-cell field
    RHS is folded by :func:`_fold_field_ics` once the grid shape is known, and so
    is a target that is not a 0-D state variable of this system (refused by
    :func:`_fold_scalar_ics` and :func:`_fold_field_ics`). Used by the
    scalar-SymPy pathway, which has no array machinery of its own.

    Reads ``flat.field_ics``, not ``flat.equations``: flatten classifies the
    ``ic`` equations OUT of the equation list (esm-libraries-spec §4.7.5 step 4)
    because an initial condition is a datum rather than an equation of motion.
    """
    out: list[tuple[str, Expr]] = []
    for target, rhs in flat.field_ics:
        var = flat.state_variables.get(target)
        if var is not None and getattr(var, "shape", None):
            continue
        out.append((target, rhs))
    return out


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


# ``_vi_lhs_base`` — the base variable name written by an equation LHS — is the
# SINGLE definition in :mod:`earthsci_ast.value_invention` (it handles the typed
# ``ExprNode`` LHS this module passes AND the raw-JSON Mapping the front-door
# detector walks). Imported at module top; re-exported here for the
# :mod:`earthsci_ast.simulation` facade.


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


def _fill_build_inspection(
    sink: BuildInspection,
    flat: FlattenedSystem,
    build: _NumpyRhsBuild,
    t0: float,
    loader_arrays: dict[str, np.ndarray] | None = None,
) -> None:
    """Copy the named build-time products of a NumPy RHS build into the
    caller's :class:`BuildInspection` sink (the ``inspect`` kwarg of
    :func:`simulate`). Read-only with respect to the build — nothing
    downstream consults the sink, so the simulation is identical with or
    without it.

    The STATE-FREE observeds (no transitive state / ``t`` reference — the
    complement of :func:`_time_varying_observeds`, a dependency-closed set)
    are materialized once into a fresh context; each array-valued one is
    recorded in ``setup_arrays`` under its flattened name (the per-pair regrid
    geometry ``A_ij`` / ``A_j`` / ``W_ij``, a mesh subsystem's connectivity
    factors, …). A DEAD state-free observed whose body cannot be evaluated (a
    passive-axis ``dy = 1/NY`` with ``NY`` closed at an import edge) is skipped
    — the sink is read-only and records only array observeds, so an
    unevaluable scalar nothing consumes contributes nothing to it (the RHS
    driver already prunes such observeds from its dependency cone)."""
    for name, rhs in build.ordered_observed:
        sink.observed_exprs[name] = rhs
    for k, arr in (loader_arrays or {}).items():
        sink.const_arrays[k] = arr
    # Resolved scalar parameters (load-time constants) so the reference / ic
    # positions can bind them into a build-time cellwise evaluation, matching
    # the observed-assertion form (materialized below with these values).
    sink._parameter_names = frozenset(flat.parameters)
    for k, v in build.param_values.items():
        sink.params[str(k)] = float(v)
    # The state-free array observeds were already materialized once by the build
    # (the const-geometry hoist), so read them straight from the build rather than
    # re-running the expensive geometry a second time here. Each is recorded in
    # ``setup_arrays`` under its flattened name (``A_ij`` / ``A_j`` / ``W_ij``,
    # regridded fields, per-cell slopes, a mesh subsystem's connectivity, …).
    # ``t0`` is irrelevant to a state-free body, so the values match regardless of
    # the ``t`` the hoist used.
    for name, arr in build.static_derived_rings.items():
        sink.setup_arrays[name] = np.array(arr, dtype=float)


def _partition_and_materialize_observeds(
    ordered_observed: list[tuple[str, Expr]],
    state_names: list[str],
    flat: FlattenedSystem,
    shapes: dict[str, tuple[int, ...]],
    state_layout: dict[str, slice],
    param_values: dict[str, float],
    y0: np.ndarray,
    loader_arrays: dict[str, np.ndarray],
    factor_scope: dict[str, str],
    static_cache: dict[str, Any] | None,
    derived_extents: dict[str, int] | None = None,
    axis_valued_input_names: frozenset[str] = frozenset(),
    var_index_sets: dict[str, str] | None = None,
    element_types: dict[str, str] | None = None,
    const_array_names: frozenset[str] = frozenset(),
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> tuple[list[tuple[str, Expr]], dict[str, float], dict[str, np.ndarray], dict[str, str]]:
    """Split the dependency-ordered observeds and materialize the static ones ONCE.

    Performs the const-geometry hoist for :func:`_build_numpy_rhs`: a first split
    into TIME-VARYING (transitively references a state or ``t``) vs STATE-FREE
    observeds, then a cadence split of the state-free half into loader-INVARIANT
    (materialized once and cached in ``static_cache``) vs loader-VOLATILE
    (re-materialized per cadence segment, seeded with the invariant products).

    Returns ``(varying_observed, static_observed_values, static_derived_rings,
    static_skip_reasons)``: the dependency-ordered time-varying subset the
    per-step RHS must re-evaluate, the once-materialized static scalars /
    arrays every context is seeded with, and — for each static observed the
    tolerant hoist DROPPED — the evaluation error that dropped it (so a later
    reader can report the root cause). Behaviour is identical to a single combined pass — a state-free body is
    constant along the trajectory, and a const observed can never reference a
    loader-dependent one — but the expensive const geometry runs once instead of
    per step / per segment.
    """
    # Const-geometry hoist: split observeds into STATE-FREE (constant along the
    # trajectory) and TIME-VARYING, and materialize the static ones ONCE here.
    # An observed that transitively references neither a state nor `t` evaluates
    # to the same value every RHS call, so re-running it per step is pure waste —
    # and for a conservative-regrid model the static half (the overlap-area
    # `A_ij`, its row-sums, the regridded elevation, the per-cell
    # slopes) dominates a single evaluation. Materializing it once and seeding
    # every per-step / per-output context with the result leaves only the cheap
    # ∇ψ-dependent front stencils on the hot path, without changing any value
    # (`_time_varying_observeds` is the same forward propagation the output
    # reconstruction uses). `skip_unresolved` mirrors the per-step driver: a dead
    # static observed nothing consumes is dropped, not fatal.
    _varying_names = _time_varying_observeds(ordered_observed, set(state_names))
    static_observed = [(n, r) for n, r in ordered_observed if n not in _varying_names]
    varying_observed = [(n, r) for n, r in ordered_observed if n in _varying_names]

    # Cadence split of the STATE-FREE static observeds (esm-spec §5.7 / cadence.py):
    # loader-INVARIANT geometry (no loader dependence at all — the regrid weights
    # A_ij, their row-sums A_j, the normalized W_ij, from grid coords + params) vs
    # loader-DEPENDENT (transitively reads a bound loader array — the regrid APPLY
    # W·field, the fire-behaviour stack it feeds). Only the invariant half is
    # guaranteed identical across cadence segments, so it is materialized ONCE and
    # cached; the loader-dependent half is re-materialized per segment (seeded with
    # the invariant products it consumes). Any loader is treated as volatile — the
    # cadence-segmented driver refreshes discrete slices in place, and re-applying a
    # const loader is merely redundant, never wrong (whereas caching a discrete
    # apply would FREEZE its stale seed slice). Loader fields survive flatten only
    # for some pipelines (others strip the discrete decls, leaving `loader_fields`
    # empty), so key off the actually-bound `loader_arrays` — plus any surviving
    # `loader_fields` names — rather than a post-flatten cadence tag. A const
    # observed can never reference a loader-dependent one, so invariant-then-
    # loader-dependent reproduces the single combined pass value-for-value — the
    # split is transparent when `static_cache is None`.
    volatile_loader_names = set(loader_arrays) | {lf.name for lf in flat.loader_fields}
    _volatile_names = _loader_volatile_observeds(static_observed, volatile_loader_names)
    invariant_static = [(n, r) for n, r in static_observed if n not in _volatile_names]
    volatile_static = [(n, r) for n, r in static_observed if n in _volatile_names]

    static_skip_reasons: dict[str, str] = {}
    if static_cache is not None and "invariant_observed_values" in static_cache:
        invariant_observed_values = static_cache["invariant_observed_values"]
        invariant_derived_rings = static_cache["invariant_derived_rings"]
        static_skip_reasons.update(static_cache.get("invariant_skip_reasons", {}))
    else:
        invariant_observed_values = {}
        invariant_derived_rings = {}
        if invariant_static:
            _inv_ctx = EvalContext(
                const_array_names=const_array_names,
                const_array_boundaries=const_array_boundaries or {},
                state_layout=state_layout,
                state_shapes=shapes,
                param_values=param_values,
                observed_values=invariant_observed_values,
                y=y0,
                t=0.0,
                index_sets=flat.index_sets,
                derived_extents=dict(derived_extents or {}),
                input_arrays=loader_arrays if loader_arrays is not None else {},
                axis_valued_input_names=axis_valued_input_names,
                factor_scope=factor_scope,
                var_index_sets=dict(var_index_sets or {}),
                element_types=dict(element_types or {}),
            )
            _materialize_observeds(
                invariant_static,
                _inv_ctx,
                skip_unresolved=True,
                skip_reasons=static_skip_reasons,
            )
            invariant_derived_rings = _inv_ctx.derived_rings
        if static_cache is not None:
            static_cache["invariant_observed_values"] = invariant_observed_values
            static_cache["invariant_derived_rings"] = invariant_derived_rings
            static_cache["invariant_skip_reasons"] = dict(static_skip_reasons)

    # Reusable constant-geometry OPERATOR cache (#3): every name the invariant pass
    # materialized is loader-invariant, so a weight operator capturing only those
    # factors is safe to reuse across cadence segments. The op cache lives in the
    # caller's ``static_cache`` so it persists across rebuilds; a single-shot build
    # (no ``static_cache``) leaves it ``None`` — the node is materialized once, so
    # there is nothing to reuse and the dense #1 path handles it.
    invariant_names = frozenset(invariant_observed_values) | frozenset(invariant_derived_rings)
    op_cache = static_cache.setdefault("op_cache", {}) if static_cache is not None else None

    static_observed_values: dict[str, float] = dict(invariant_observed_values)
    static_derived_rings: dict[str, np.ndarray] = dict(invariant_derived_rings)
    if volatile_static:
        _vol_ctx = EvalContext(
            const_array_names=const_array_names,
            const_array_boundaries=const_array_boundaries or {},
            state_layout=state_layout,
            state_shapes=shapes,
            param_values=param_values,
            observed_values=static_observed_values,
            y=y0,
            t=0.0,
            index_sets=flat.index_sets,
            derived_extents=dict(derived_extents or {}),
            derived_rings=static_derived_rings,
            input_arrays=loader_arrays if loader_arrays is not None else {},
            axis_valued_input_names=axis_valued_input_names,
            factor_scope=factor_scope,
            var_index_sets=dict(var_index_sets or {}),
            element_types=dict(element_types or {}),
            op_cache=op_cache,
            invariant_names=invariant_names,
        )
        _materialize_observeds(
            volatile_static,
            _vol_ctx,
            skip_unresolved=True,
            skip_reasons=static_skip_reasons,
        )
        static_observed_values = _vol_ctx.observed_values
        static_derived_rings = _vol_ctx.derived_rings

    return varying_observed, static_observed_values, static_derived_rings, static_skip_reasons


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


def _element_types(flat: FlattenedSystem) -> dict[str, str]:
    """``flattened variable name`` -> its declared ``element_type``.

    esm-spec §11.3.1 lets a VARIABLE override the document-wide
    ``domain.element_type``; a variable that declares none is absent here and
    follows the document. Threaded into every EvalContext the build spawns
    because the recurrence sweep needs it per cell: the value a later cell reads
    at a lag is a cell of the variable being defined, so it carries that
    variable's precision at every step of the fold, not only when the finished
    array is handed back (CONFORMANCE_SPEC §5.19.3a). Empty for every document
    that declares no per-variable precision."""
    out: dict[str, str] = {}
    for table in (flat.state_variables, flat.observed_variables, flat.parameters):
        for name, var in table.items():
            declared = getattr(var, "element_type", None)
            if declared:
                out[name] = str(declared)
    return out


def _align_named_operands(
    driver_equations: list[FlattenedEquation],
    ordered_observed: list[tuple[str, Expr]],
    var_axes: dict[str, tuple[str, ...]],
    sizes: dict[str, int],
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

    An ``faq``-LHS equation is deliberately NOT rewritten: it already
    states its own index frame explicitly via ``output_idx``/``ranges``.
    """
    if not var_axes:
        return driver_equations, ordered_observed

    for name, rhs in ordered_observed:
        _refuse_unalignable_operand(name, rhs, var_axes)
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
        new_rhs = align_expression(eq.rhs, target, var_axes, sizes) if target else eq.rhs
        aligned_equations.append(eq if new_rhs is eq.rhs else replace(eq, rhs=new_rhs))
    return aligned_equations, aligned_observed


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

    Flatten namespaces a free LHS subscript (``k`` becomes ``Model.k``) but not a
    ``faq`` binder, so a subscript matches its binder in either spelling.

    This runs on the flattened system rather than inside flatten, so the flattened
    ``equations`` list the shared corpus compares keeps the LHS as authored.
    """
    subs = list(lhs.args[1:])
    frame = rhs.output_idx if isinstance(rhs, ExprNode) and is_aggregate_op(rhs.op) else None
    prefix = name.rsplit(".", 1)[0] + "." if "." in name else ""
    var = flat.observed_variables.get(name)
    declared = var.shape if var is not None else None
    if (
        subs
        and isinstance(lhs.args[0], str)
        and frame is not None
        and len(frame) == len(subs)
        and all(
            isinstance(s, str) and isinstance(f, str) and s in (f, prefix + f)
            for s, f in zip(subs, frame)
        )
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


def _build_numpy_rhs(
    flat: FlattenedSystem,
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    loader_arrays: dict[str, np.ndarray] | None = None,
    static_cache: dict[str, Any] | None = None,
    gated_providers: dict[str, Any] | None = None,
    sample_time: float = 0.0,
    build_only: bool = False,
    start_time: float | None = None,
    ic_start_samples: Callable[[set[str]], dict[str, np.ndarray]] | None = None,
    refreshable_inputs: frozenset[str] = frozenset(),
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> _NumpyRhsBuild:
    """Assemble the NumPy-interpreter RHS closure + state layout for a flattened
    array/PDE system. Shared by :func:`_simulate_with_numpy` (which integrates
    it) and :func:`evaluate_rhs` (which evaluates it once at a probe state); the
    cross-language PDE-simulation conformance tier drives the latter so a binding
    can report f(u, t) at a fixed state, mirroring the Rust ``debug_eval_rhs``.

    ``static_cache``: an OPT-IN, caller-owned dict that persists the loader-
    INVARIANT build products (the value-invention join-key buffers and the
    materialized conservative-regrid GEOMETRY — the ``A_ij``/``A_j``/``W_ij``
    weights) across repeated builds of the SAME flattened system. The cadence-
    segmented loader driver (:func:`simulation_loaders._run_cadence_segmented_solve`)
    rebuilds the RHS once per segment so a discrete loader's refreshed slice is
    picked up; only the loader-VOLATILE observeds (the regrid APPLY ``W·field``)
    actually change between segments, so this reuses the const geometry instead of
    re-clipping it every hour. ``None`` (every non-segmented caller) recomputes
    everything, exactly as before — the split is otherwise value-transparent.

    ``start_time`` is the run's start ``t0`` (``tspan[0]``), the instant every
    ``ic`` right-hand side is evaluated at (esm-spec §11.4.2): ``t`` is bound to
    it and data is read at it. ``None`` takes ``sample_time``. A caller whose
    ``loader_arrays`` hold data sampled at some other instant (construction's
    ``sample_time``) passes ``ic_start_samples``, which samples the names it is
    given at ``t0``; the build asks it for what the explicit initial conditions
    and the initialization steps it evaluates read (:func:`ic_start_reads`),
    and those samples overlay ``loader_arrays`` for the ``ic`` evaluation only.

    ``refreshable_inputs`` names the loader arrays which can be replaced at a
    cadence boundary. They use ordinary array gathers even within a segment.
    Other supplied arrays are fixed inputs and use the const-array boundary
    policy."""
    shapes = infer_variable_shapes(flat)
    # Prefer the concrete grid shapes assigned by the pointwise lift (esm-spec
    # §10.5). A lifted species' own operator makearray reads offset cells
    # (``index(sp, i+1, j)``) that would otherwise widen the index-use-inferred
    # extent past the true grid; the lift's recorded extent is authoritative.
    if flat.lifted_shapes:
        shapes.update(flat.lifted_shapes)
    # Declared-shape resolution (esm-spec §11): a variable's declared ``shape``
    # (index-set names) is authoritative over usage inference — a whole-array
    # ``D(SST)`` never index-uses SST, so inference alone collapses it to a
    # scalar. Resolve each declared shape against the index-set registry so the
    # array variable gets its true per-cell extent (ocean_cells → 3).
    #
    # STATES **and** OBSERVEDS: §6.3 gives every variable role the same `shape`
    # field and says nothing that makes it authoritative for one role only, and
    # a whole-array observed body (``flux = k * theta``, no ``index`` anywhere)
    # under-reports through usage inference exactly the way a whole-array state
    # does. This is also the authority ``problem._declares_resolvable_shape``
    # routes on, so routing and layout now read the SAME resolver over the SAME
    # roles — a declared shape that sends a document to this pathway is a
    # declared shape this pathway then honours. Parameters are excluded: a
    # shaped parameter is bound from its inline array data / loader slice
    # below, not laid out from `shapes`.
    var_axes = promoted_axes(flat)
    for _varmap in (flat.state_variables, flat.observed_variables):
        for _name, _var in _varmap.items():
            _decl = getattr(_var, "shape", None)
            if _decl is None and _name in flat.observed_variables:
                _decl = var_axes.get(_name)
            if _decl:
                _res = _resolve_index_set_shape(_decl, flat.index_sets)
                if _res is not None:
                    shapes[_name] = _res
    # Value-invention states (candidate-set membership) are materialized at setup
    # and DROPPED from the ODE (RFC §5.3 / §6.1).
    vi_var_names = _detect_value_invention_states(flat)
    # An unknown filed as a state but DEFINED by a bare-LHS equation (`x ~ body`,
    # no derivative anywhere) is algebraic, not integrated: esm-spec §6.3.1 makes
    # the bare-variable-LHS equation the thing that defines an observed. Left in
    # `state_names` such a name holds an ODE slot nothing writes — the per-step
    # driver has no case for a bare LHS — so it would sit at its declared default
    # for the whole run while its defining equation reached nothing (issue #425).
    # Reclassifying it as an observed is the normalization Julia's tree-walk makes
    # before it builds (`algebraic_states_to_observeds`): the definition is
    # materialized in dependency order each step and reported under its own name,
    # which is also how the SymPy pathway recovers it, so the three bindings
    # answer alike.
    alg_state_names = _algebraically_defined_states(flat, vi_var_names)
    # A second whole definition that determines an otherwise-undefined unknown is
    # an algebraic constraint, and this interpreter has no elimination pass to
    # solve one. Checked after the reclassification above, because that is what
    # settles which unknowns have a definition at all.
    _assert_no_unsolved_algebraic_constraint(flat, vi_var_names)
    state_names = [
        n
        for n in _integrated_state_names(flat)
        if n not in vi_var_names and n not in alg_state_names
    ]
    observed_names: set[str] = set(flat.observed_variables.keys()) | alg_state_names
    # Keep the CALLER's dict identity (when given): the pushdown hooks below
    # merge derived member-factor / gated-fetch arrays into this registry, and
    # `prepare` reads them back through the same object for its inspection fill.
    loader_arrays = {} if loader_arrays is None else loader_arrays
    # Refresh mutates the provider registry between builds. Keep generated
    # aliases in this segment's own scope so the next build sees fresh data
    # and never mistakes an old alias for an independent fixed array.
    if refreshable_inputs:
        loader_arrays = dict(loader_arrays)

    # Layout: concatenate every state variable's flattened payload.
    state_layout: dict[str, slice] = {}
    offset = 0
    for name in state_names:
        shape = shapes.get(name, ())
        size = int(np.prod(shape)) if shape else 1
        state_layout[name] = slice(offset, offset + size)
        offset += size
    total_size = offset

    if total_size == 0 and not vi_var_names and not build_only:
        # A model whose ONLY states are value-invention producers (the pushdown
        # rewrite's generated member set) is a legitimate pure build-time
        # relational model: the build proceeds with an empty state vector so
        # `prepare` can evaluate its observed graph (integrating it is
        # meaningless and `simulate` still has nothing to integrate).
        #
        # `build_only` extends that to a model with NO states at all — a static
        # evaluation whose whole content is its observed graph over loaded
        # parameters (`system_kind: "nonlinear"`, `equations: []`). `prepare`
        # sets it, because evaluating such a graph is exactly what `prepare` is
        # for; `simulate` leaves it false, because it really does have nothing
        # to integrate.
        raise SimulationError("Flattened system has no state variables to integrate")

    # Partition equations: an observed assignment is ``name = <body>`` whose
    # LHS is an observed variable name (flatten lowers each observed's
    # `expression` to such an equation). These are materialized into the eval
    # context in dependency order BEFORE the state derivatives each RHS call,
    # so an observed `area = sum_product FAQ(...)` and the observeds it reads
    # are available when `D(tracer) = -area·tracer` evaluates. Everything else (state ODEs,
    # algebraic constraints) flows through the existing driver path.
    observed_eqs: list[tuple[str, Expr]] = []
    driver_equations: list[FlattenedEquation] = []
    # ``ic`` equations (esm-spec §11.4): the LHS is an ``ic`` op naming a state
    # and the RHS is its initial value. These are NOT ODE drivers — they fold
    # into u0 at build time (below), so route them out by the TARGET's rank:
    #   * an ARRAY / lifted target (§11.4.1) carries a per-cell FIELD RHS and is
    #     folded once the grid shape is known (``_fold_field_ics``);
    #   * a 0-D target carries a SCALAR RHS (§11.4 "A 0-D component's `ic` RHS
    #     is a scalar") and is const-folded in the parameter scope.
    # The 0-D branch used to be missing entirely: a scalar ``ic`` fell through
    # to the driver path, where ``_apply_equation_to_dy`` recognizes an ``ic``
    # LHS as an intentional no-op, so the equation was dropped and the state
    # silently started at its declared ``default``. Nothing warned, because the
    # no-op is deliberate for the ARRAY case whose value has already been
    # folded.
    # The initial conditions arrive on `flat.field_ics`, not in `flat.equations`:
    # flatten classifies them out (esm-libraries-spec §4.7.5 step 4) so the
    # equation list is a right-hand side and nothing else. Split by TARGET SHAPE,
    # which is what decides whether the value is folded per grid cell or as a
    # scalar; the resolved `shapes` map is only available here, which is why the
    # split is not done in flatten.
    field_ic_eqs: list[tuple[str, Expr]] = []
    scalar_ic_eqs: list[tuple[str, Expr]] = []
    for _target, _rhs in flat.field_ics:
        if shapes.get(_target):
            field_ic_eqs.append(
                (_target, _aligned_ic_rhs(_target, _rhs, var_axes, flat.index_sets))
            )
        else:
            scalar_ic_eqs.append((_target, _rhs))
    for eq in flat.equations:
        # Value-invention state assignments (distinct candidate-set
        # membership) are materialized at setup, not integrated.
        _base = _vi_lhs_base(eq.lhs)
        if _base is not None and _base in vi_var_names:
            continue
        if isinstance(eq.lhs, str) and eq.lhs in observed_names:
            observed_eqs.append((eq.lhs, eq.rhs))
        elif (
            isinstance(eq.lhs, ExprNode)
            and eq.lhs.op == "index"
            and _base is not None
            and _base in observed_names
        ):
            observed_eqs.append((_base, _bare_index_definition_rhs(_base, eq.lhs, eq.rhs, flat)))
        else:
            driver_equations.append(eq)
    ordered_observed = _order_observed_equations(
        observed_eqs, observed_names, _element_types(flat), flat=flat
    )
    for name, rhs in ordered_observed:
        var = flat.observed_variables.get(name)
        value = rhs.value if isinstance(rhs, ExprNode) and rhs.op == "const" else rhs
        boolean_literal = isinstance(rhs, ExprNode) and rhs.op in ("true", "false")
        if var is not None and (isinstance(value, (int, float)) or boolean_literal):
            _refuse_unsized_scalar_broadcast(name, var.shape, flat.index_sets)

    # Index-set NAME alignment (esm-spec §4.3; issue #100). Runs BEFORE the
    # algebraic elimination and the compile below so the substituted/compiled
    # trees already carry the aligned operands.
    driver_equations, ordered_observed = _align_named_operands(
        driver_equations, ordered_observed, var_axes, axis_sizes(flat.index_sets)
    )

    # Algebraic elimination: eliminate simple ``v[i] = <body>`` equations.
    working_equations, _eliminated = _collect_algebraic_substitutions(driver_equations)
    if _eliminated:
        working_equations = [
            FlattenedEquation(
                lhs=_substitute_algebraic(eq.lhs, _eliminated),
                rhs=_substitute_algebraic(eq.rhs, _eliminated),
                source_system=eq.source_system,
            )
            for eq in working_equations
        ]

    # Every equation that survives to the per-step driver must actually reach a
    # slot of ``dy``; one that does not leaves its target frozen and the run
    # reports the initial value as the trajectory (esm-spec §9.6.6).
    _assert_driver_equations_are_appliable(working_equations, state_layout, shapes, flat.index_sets)

    # Parameter resolution: overrides win over defaults.
    #
    # A SHAPED parameter may carry its value as INLINE ARRAY DATA — a row-major
    # nested JSON array on its `default` or in a test's `parameter_overrides`
    # (esm-spec §6.3 / §6.6.2). That value is a whole column, not a float, so it
    # is bound on the ARRAY channel (`loader_arrays`, which reaches the
    # interpreter as `input_arrays`) rather than in the scalar `param_values`
    # map: `_resolve_symbol` consults `input_arrays` BEFORE `param_values`, so a
    # bare read of the name yields the column and `index(p, k)` gathers a cell.
    # `setdefault` keeps a provider-fed array of the same name authoritative —
    # loaded data beats a document default, matching the caller-wins direction
    # the Rust `vi_factor_arrays` overlay takes.
    #
    # A SCALAR on a shaped parameter takes the SAME channel, BROADCAST over the
    # declared grid: esm-spec §6.3 gives it the same meaning ("the one value
    # applies to every element"), and only the array channel can express that.
    # Left in `param_values` alone the name resolves to a float, so `index(p, k)`
    # raises "index applied to scalar value" and a whole-array read has the wrong
    # rank — which is the shaped-UNKNOWN rule (one scalar `default` seeds every
    # cell of the state vector) simply not applied to the parameter side
    # (EarthSciML/EarthSciAST#219). It stays in `param_values` too, so the
    # §6.6.5 build-time SCALAR scope keeps resolving it.
    #
    # Register bare aliases only when they are unambiguous and do not collide
    # with an existing name. Both scalar and array aliases can escape the build
    # into the scope of §6.6.5 references.
    _all_names = set(flat.state_variables) | set(flat.observed_variables) | set(flat.parameters)
    gated_claims = _gated_alias_claims(gated_providers or {}, _all_names)
    # Match the names the deferred fetch will actually publish. A shared
    # alias is usable only if a provider owns that exact key.
    gated_array_names = {
        name for name, providers in gated_claims.items() if len(providers) == 1 or name in providers
    }
    _bare_owners: dict[str, list[str]] = {}
    for _n in flat.parameters:
        _bare_owners.setdefault(_n.rsplit(".", 1)[-1], []).append(_n)
    param_values: dict[str, float] = {}
    param_array_names: set[str] = set()
    # Inline arrays over an axis whose extent the build materializes (a
    # `derived` set): checked against the shape once that extent is known.
    unsized_inline_arrays: list[tuple[str, np.ndarray, Any, str]] = []
    # §5.5.5 binds supplied snapshots and authored shaped defaults as const
    # arrays. A cadence-driven field stays refreshable even with a default.
    const_param_names = {
        name for name, arr in loader_arrays.items() if arr.ndim and name not in refreshable_inputs
    }

    def _bind_param_array(name: str, arr: np.ndarray, alias: str | None) -> None:
        if name not in loader_arrays and name not in refreshable_inputs:
            const_param_names.add(name)
        bound = loader_arrays.setdefault(name, arr)
        param_array_names.add(name)
        if alias is not None:
            if alias not in loader_arrays and name in const_param_names:
                const_param_names.add(alias)
            loader_arrays.setdefault(alias, bound)
            param_array_names.add(alias)

    # The whole flattened parameter set: §6.6.2 rule 2 resolves a key FORWARD to
    # the single name it designates, so a key that exactly names one parameter is
    # never also read as a more-qualified spelling of another.
    known_params = set(flat.parameters)
    # esm-spec §6.6.2 rule 2 validates a key's LEADING segments against the
    # document's component / subsystem scope, so a typo'd qualifier is reported
    # rather than silently discarded down to a suffix match.
    param_namespaces = flat_namespace_scope(flat)
    for pname, pvar in flat.parameters.items():
        bare = pname.rsplit(".", 1)[-1]
        alias = (
            bare
            if bare != pname and bare not in _all_names and len(_bare_owners[bare]) == 1
            else None
        )
        raw = resolve_override_raw(
            pname, parameters, pvar.default, known=known_params, namespaces=param_namespaces
        )
        if is_inline_array_value(raw):
            decl = getattr(pvar, "shape", None)
            want = (
                _resolve_index_set_shape(decl, flat.index_sets, derived_extents=None)
                if decl
                else None
            )
            # esm-spec §6.6.2 rule 3 admits EVERY dotted suffix of the
            # flattened name, not just its trailing segment, so `sub.g` names
            # `P.sub.g` as surely as `g` does.
            origin = (
                "parameter_overrides"
                if (pname in parameters or any(s in parameters for s in dotted_suffixes(pname)))
                else "default"
            )
            arr = coerce_inline_array(pname, raw, want, origin=origin)
            if decl and want is None:
                unsized_inline_arrays.append((pname, arr, decl, origin))
            _bind_param_array(pname, arr, alias)
            continue
        val = _resolve_override(
            pname, parameters, pvar.default, known=known_params, namespaces=param_namespaces
        )
        param_values[pname] = val
        if alias is not None:
            param_values[alias] = val
        decl = getattr(pvar, "shape", None)
        want = (
            _resolve_index_set_shape(decl, flat.index_sets, derived_extents=None) if decl else None
        )
        # Only a value the document or the caller actually SUPPLIED is broadcast.
        # ``_resolve_override`` substitutes 0.0 for a missing or non-numeric
        # ``default`` (the same substitution the scalar ``param_values`` binding
        # has always made), and filling the whole grid with that stand-in would
        # turn "this shaped parameter has no value yet" — a name a forcing buffer
        # or an `update` is meant to fill — into a silent column of zeros. Rust
        # (`lower_inline_array_parameters` skips a `None` default) and Julia
        # (`scalar === nothing` skips) both leave such a name alone.
        supplied = isinstance(raw, (int, float)) and not isinstance(raw, bool)
        if supplied and not want:
            array_bound = pname in loader_arrays and np.ndim(loader_arrays[pname]) > 0
            if not array_bound and pname not in gated_array_names:
                _refuse_unsized_scalar_broadcast(pname, decl, flat.index_sets)
        if want and supplied:
            # esm-spec §6.3 broadcast. A shape that does not resolve (an
            # unmaterialized derived set) has no extent to fill, so the name
            # keeps its scalar binding and the build's own extent checks report
            # any real disagreement.
            arr = np.full(tuple(want), float(val), dtype=float)
            _bind_param_array(pname, arr, alias)

    # Keyed-factor scope (esm-spec §5.4 / RFC §5.2): a RAGGED index set's
    # `offsets`/`values` keyed factors bind by BARE name in the model scope, but
    # flattening prefixes every variable with its owning component path while
    # the document-scoped registry keeps the authored bare name. Resolve each
    # bare factor name against the flattened variable scope ONCE at build —
    # exact name wins, else the unique dot-suffix match at the shallowest
    # namespace depth (the model's own re-exposed alias, not the mounted
    # subsystem's original); genuine ambiguity keeps the bare name so the
    # existing unresolved-symbol error surfaces. Mirrors the Julia tree-walk
    # `_factor_scope`. Empty (byte-identical) without ragged index sets.
    factor_scope = ragged_factor_scope(
        flat.index_sets,
        list(flat.state_variables) + list(flat.observed_variables) + list(flat.parameters),
    )
    # Declared 1-D index-set axis per variable — the table a §5.5.6 overlap gate
    # resolves its envelope factors through (numpy_interpreter._overlap_env_sym).
    var_index_sets = _var_index_sets(flat)
    # Declared per-variable working precision (esm-spec §11.3.1): what a
    # recurrence rounds its carried cell to at every step of the fold.
    element_types = _element_types(flat)

    # Value-invention front-door (RFC §5.3 / §6.1): materialize the
    # derived-index-set extents ONCE here through the relational engine, so a
    # ``kind:"derived"`` set resolves to its dense extent ``[1, n]``. Runs BEFORE
    # the observed hoist so the observeds that range over a derived set (which
    # ride it) can resolve it. These inputs (index sets, params, shapes, layout)
    # are fixed for the run, so a cadence-segmented rebuild reuses them from
    # ``static_cache`` rather than re-running the producers every segment.
    if static_cache is not None and "derived_extents" in static_cache:
        derived_extents = static_cache["derived_extents"]
        vi_members = static_cache.get("vi_members", {})
    else:
        derived_extents, vi_members = _frontdoor_extents_and_members(
            flat,
            ordered_observed,
            param_values,
            shapes,
            state_layout,
            total_size,
            factor_scope,
            loader_arrays,
            const_array_boundaries,
        )
        if static_cache is not None:
            static_cache["derived_extents"] = derived_extents
            static_cache["vi_members"] = vi_members
    # esm-spec §6.3: an inline array over an axis known only at build is
    # refused here, with the code validate() gives a load-time mismatch, before
    # any evaluator gathers from it.
    for pname, arr, decl, origin in unsized_inline_arrays:
        want = _resolve_index_set_shape(decl, flat.index_sets, derived_extents)
        if want is not None:
            check_inline_array_shape(pname, arr, want, origin=origin)

    # ---- Phase 3 pushdown hook 1: value-invention MEMBERS fed back as const
    # factors. A `kind:"derived"` index set naming a `member_factor` gets that
    # model parameter filled with the set's materialised member ids, so the
    # generated `cell_*[c] = index(F, index(member_factor, c))` gathers resolve
    # in the observed hoist below. No-op without such a set.
    _all_var_names = (
        list(flat.state_variables) + list(flat.parameters) + list(flat.observed_variables)
    )
    # Names both hooks bind are DECLARED axis-valued (a member-factor feedback
    # vector spans its derived set; a gated slab spans the gate's axes), so the
    # bare-reference scalarisation in ``_resolve_symbol`` must not collapse
    # them when a derived set materialises exactly ONE member (size-1 array).
    # A SHAPED parameter's inline column (above) is DECLARED axis-valued: its
    # extent is an index set by declaration, so a one-element column must stay an
    # ndarray rather than being scalarised by the bare-reference rule.
    axis_valued_input_names = param_array_names | {
        name for name in loader_arrays if shapes.get(name)
    }
    if vi_members:
        for _k, _v in _feed_back_vi_members(flat.index_sets, vi_members, _all_var_names).items():
            loader_arrays[_k] = _v  # engine-derived: overwrites, like Julia merge!
            axis_valued_input_names.add(_k)

    # ---- Phase 3 pushdown hook 2: gated-provider deferral → post-VI selective
    # fetch. Providers stashed by `prepare` (skipped by its eager const loop)
    # are fetched HERE, pre-sliced to the gating derived set's members, and the
    # compact slabs merged into the const registry under the model-variable
    # aliases their gates name. This is the const-tier dependency edge:
    # value-invention (above) → gated provider sample(selection) → const merge.
    if gated_providers:
        for _k, _v in _fetch_gated_providers(
            gated_providers,
            flat.index_sets,
            vi_members,
            derived_extents,
            float(sample_time),
            _all_var_names,
        ).items():
            loader_arrays[_k] = _v
            axis_valued_input_names.add(_k)
            if _v.ndim and _k not in refreshable_inputs:
                const_param_names.add(_k)
    axis_valued_names = frozenset(axis_valued_input_names)

    # esm-spec §10.10: a parameter with neither a default nor a supplied value
    # is an error when a problem is built. One no channel above filled would
    # otherwise keep the 0.0 stand-in ``_resolve_override`` binds.
    for pname, pvar in flat.parameters.items():
        if pname in loader_arrays:
            continue
        if getattr(pvar, "distribution", None) is not None:
            continue
        raw = resolve_override_raw(
            pname, parameters, pvar.default, known=known_params, namespaces=param_namespaces
        )
        if raw is None:
            raise MissingDataError(pname, pvar)

    # Initial conditions. A state with no declared default starts as NaN, a
    # marker the checks after the folds and overrides below read: a slot
    # nothing then set is refused (esm-spec §11.4), not run from 0.0.
    y0 = np.zeros(total_size, dtype=float)
    no_default: list[str] = []
    for name in state_names:
        default = flat.state_variables[name].default
        if is_inline_array_value(default):
            # A SHAPED unknown's declared `default` may be a row-major nested JSON
            # array (esm-spec §6.3) — the whole initial profile, not a broadcast.
            _write_state_field(
                y0, name, state_layout[name], shapes.get(name, ()), default, origin="default"
            )
        elif isinstance(default, (int, float)) and not isinstance(default, bool):
            sl = state_layout[name]
            y0[sl] = float(default)
        else:
            y0[state_layout[name]] = np.nan
            no_default.append(name)
    # The supplied values, staged apart: they are written over the folds below,
    # and their positions are knowns of the initialization system's plan.
    supplied_y0 = np.full(total_size, np.nan)
    overridden = _apply_initial_conditions(
        supplied_y0, state_layout, shapes, state_names, initial_conditions
    )
    # The initialization system (esm-spec §11.4.3), planned over positions
    # only, so the start of the run reads the data of the steps it evaluates
    # and of nothing the implicit part handed to the caller reads.
    init_planned = _plan_initialization_system(
        flat,
        shapes=shapes,
        state_layout=state_layout,
        field_ic_eqs=[*field_ic_eqs, *scalar_ic_eqs],
        overridden=overridden,
        defaulted={
            p
            for n in state_names
            if n not in no_default
            for p in range(state_layout[n].start, state_layout[n].stop)
        },
        var_axes=var_axes,
    )
    init_steps = init_planned[0].steps if init_planned else []
    # Scoped-reference / array ``ic`` fold (esm-spec §11.4.1): now that each array
    # state's grid shape is known, fold every deferred field-ic into per-element
    # initial values. The RHS may be a LOADED FIELD (a ``loader_arrays`` entry —
    # provider-seeded at build time, DESIGN §2 R2) supplying the initial field
    # over the lifted grid, or a broadcast constant. Runs before the explicit
    # per-element overrides so those still win.
    # esm-spec §6.6.5 build-time scope: a STATE-FREE array observed an `ic` RHS
    # names (a `const` gather, a parameter-only expression) is resolvable before
    # the run, so materialize the cone the ic equations read and overlay it on
    # the loaded-field registry. A provider-seeded field of the same name still
    # wins — loaded data beats a document-side definition.
    # esm-spec §11.4.2 widens that scope for an `ic` to the START-OF-RUN scope:
    # `t` bound to the run's start t0, data at its t0 value, and every observed
    # over those, scalar or array, each evaluated once as a whole. An `ic` that
    # reads a state is refused there (`ic_reads_state`).
    ic_t0 = float(sample_time if start_time is None else start_time)
    const_array_boundaries = _const_input_boundaries(const_array_boundaries, loader_arrays)
    ic_boundaries = {
        name: const_array_boundaries[name]
        for name in const_param_names
        if name in const_array_boundaries
    }
    ic_data = dict(loader_arrays)
    if ic_start_samples is not None:
        ic_data.update(ic_start_samples(ic_start_reads(flat, init_steps)))
    ic_observed_arrays, ic_observed_scalars = _buildtime_observed_arrays(
        [*field_ic_eqs, *scalar_ic_eqs, *initialization_reads(flat, init_steps)],
        ordered_observed,
        state_names,
        param_values,
        ic_data,
        index_sets=flat.index_sets,
        t0=ic_t0,
        const_array_boundaries=ic_boundaries,
    )
    ic_scope_arrays = dict(ic_observed_arrays)
    ic_scope_arrays.update(ic_data)
    _fold_field_ics(
        y0,
        field_ic_eqs,
        shapes,
        state_layout,
        ic_scope_arrays,
        index_sets=flat.index_sets,
        param_values=param_values,
        t0=ic_t0,
        const_array_boundaries=ic_boundaries,
        observed_values=ic_observed_scalars,
    )
    # 0-D ``ic`` fold (esm-spec §11.4): a scalar state living in this array
    # model gets its initial value from its own ``ic`` equation, const-folded in
    # the parameter scope, in the same slot in the precedence order as the array
    # fold above — after the declared defaults, before the explicit overrides.
    _fold_scalar_ics(
        y0,
        scalar_ic_eqs,
        state_layout,
        index_sets=flat.index_sets,
        param_values=param_values,
        t0=ic_t0,
        const_array_boundaries=ic_boundaries,
        input_arrays=ic_scope_arrays,
        observed_values=ic_observed_scalars,
    )
    supplied_at = sorted(overridden)
    y0[supplied_at] = supplied_y0[supplied_at]
    # The initialization system (esm-spec §11.4.3): after the explicit initial
    # conditions, the defaults and the supplied values, its triangular part by
    # substitution in dependency order; its truly implicit part refused, or
    # handed to the caller under `strip` class `initialization`.
    init_stripped = _apply_initialization_system(
        flat,
        y0,
        init_planned,
        shapes=shapes,
        state_layout=state_layout,
        var_axes=var_axes,
        scope_arrays=ic_scope_arrays,
        param_values=param_values,
        observed_scalars=ic_observed_scalars,
        t0=ic_t0,
        const_array_boundaries=ic_boundaries,
    )
    # Only an ODE state needs a starting value; an unknown the build solves for
    # or eliminates takes it from its definition.
    # A state some of whose cells were set is not refused: the cells left over
    # are layout (a grid widened past the cells the document names), and keep
    # the 0.0 they always had.
    ode = set().union(*(_derivative_targets(eq.lhs) for eq in flat.equations))
    unset = [n for n in no_default if n in ode and np.isnan(y0[state_layout[n]]).all()]
    if unset:
        raise MissingInitialValueError(unset)
    for n in no_default:
        seg = y0[state_layout[n]]
        seg[np.isnan(seg)] = 0.0

    # Const-geometry hoist + cadence split of the observeds: materialize the
    # STATE-FREE (loader-invariant, then loader-volatile) observeds ONCE here and
    # return the dependency-ordered TIME-VARYING subset the per-step RHS must
    # re-evaluate. See :func:`_partition_and_materialize_observeds`.
    const_array_names = _const_array_observed_names(ordered_observed) | frozenset(const_param_names)
    varying_observed, static_observed_values, static_derived_rings, static_skip_reasons = (
        _partition_and_materialize_observeds(
            ordered_observed,
            state_names,
            flat,
            shapes,
            state_layout,
            param_values,
            y0,
            loader_arrays,
            factor_scope,
            static_cache,
            derived_extents,
            axis_valued_input_names=axis_valued_names,
            var_index_sets=var_index_sets,
            element_types=element_types,
            const_array_names=const_array_names,
            const_array_boundaries=const_array_boundaries or {},
        )
    )

    # ``derived_extents`` was materialized by the value-invention front-door above
    # (:func:`_frontdoor_extents_and_members`) — the resolution for a ``kind:
    # "derived"`` set whose ``from_faq`` names a ``distinct`` producer. Threaded
    # into every EvalContext below via ``derived_extents``.

    # The finite-value mask is internal scratch and can be reused across calls.
    _finite_mask = np.empty(total_size, dtype=bool)

    def rhs_function(t: float, y: np.ndarray) -> np.ndarray:
        ctx = EvalContext(
            const_array_names=const_array_names,
            const_array_boundaries=const_array_boundaries or {},
            state_layout=state_layout,
            state_shapes=shapes,
            param_values=param_values,
            # Seed the fresh context with the const-geometry hoist (materialized
            # once at build): scalars into observed_values, arrays into
            # derived_rings. Copies so the per-step varying observeds append into
            # a private context without mutating the shared static products.
            observed_values=dict(static_observed_values),
            y=y,
            t=t,
            index_sets=flat.index_sets,
            derived_rings=dict(static_derived_rings),
            # Value-invention derived-index-set extents, materialized once at
            # setup by the relational front-door (above): the DESIGNED resolution
            # for a `kind:"derived"` set whose `from_faq` names a `distinct`
            # producer. Constant for the run, so bound by reference.
            derived_extents=derived_extents,
            # Bind the SHARED loader-array registry by reference. Within a cadence
            # segment its contents are fixed, so the RHS is pure; the segmenting
            # driver mutates it in place between segments to advance the cadence.
            input_arrays=loader_arrays if loader_arrays is not None else {},
            axis_valued_input_names=axis_valued_names,
            factor_scope=factor_scope,
            var_index_sets=dict(var_index_sets or {}),
            element_types=element_types,
        )
        # Materialize array-valued observeds + derived rings and scalar
        # observeds into the context (dependency-ordered) so the state
        # derivatives below can reference them. Re-run each call because an
        # observed may depend on the current state y (and the derived_rings /
        # observed_values registries are fresh per EvalContext).
        #
        # `skip_unresolved`: a DEAD observed nothing in the ODE reads — e.g. a
        # passive-axis `dy = 1/NY` whose count NY was closed at an import edge
        # and so stays a bare symbol after §9.7 resolution in BOTH the Julia and
        # Python resolvers (esm-spec §9.7.6) — is skipped rather than aborting
        # the integration, matching the Julia reference (its tree-walk only
        # evaluates observeds in the state-derivative dependency cone, so it
        # never touches a dead one). This can only DROP an observed nothing
        # consumes: a live observed a driver equation actually reads still
        # surfaces a clear unresolved-symbol error when that equation evaluates
        # below (the numpy interpreter never defaults an unbound name), so no
        # real defect is masked and the state trajectory is unchanged. CPython's
        # zero-cost exceptions make the guard free on the common (no-dead) path.
        try:
            _materialize_observeds(varying_observed, ctx, skip_unresolved=True)
        except NumpyInterpreterError as exc:
            raise SimulationError(str(exc)) from exc
        # SciPy retains previous derivative vectors for finite differences and
        # step updates, so each evaluation must return its own array.
        dy = np.zeros(total_size, dtype=float)
        for eq in working_equations:
            try:
                with _compiler.rule_scope(rule_label(eq)):
                    _apply_equation_to_dy(eq, ctx, shapes, state_layout, dy)
            except NumpyInterpreterError as exc:
                raise SimulationError(str(exc)) from exc
        np.isfinite(dy, out=_finite_mask)
        if not _finite_mask.all():
            raise SimulationError("Non-finite derivatives encountered")
        return dy

    elem_names = _element_names(state_names, shapes)
    return _NumpyRhsBuild(
        init_stripped=init_stripped,
        rhs_function=rhs_function,
        y0=y0,
        total_size=total_size,
        state_names=state_names,
        shapes=shapes,
        state_layout=state_layout,
        param_values=param_values,
        ordered_observed=ordered_observed,
        elem_names=elem_names,
        input_arrays=loader_arrays,
        axis_valued_input_names=axis_valued_names,
        const_array_names=const_array_names,
        const_array_boundaries=const_array_boundaries or {},
        varying_observed=varying_observed,
        static_observed_values=static_observed_values,
        static_derived_rings=static_derived_rings,
        static_skip_reasons=static_skip_reasons,
        has_value_invention_states=bool(vi_var_names),
        factor_scope=factor_scope,
        var_index_sets=var_index_sets,
        element_types=element_types,
        derived_extents=derived_extents,
        vi_members=vi_members,
    )


def evaluate_rhs(
    file_or_flat: EsmFile | FlattenedSystem,
    state: dict[str, float],
    t: float = 0.0,
    parameters: dict[str, float] | None = None,
    *,
    compiler: str | None = None,
) -> dict[str, float]:
    """Evaluate the discretized method-of-lines RHS f(state, t) of an
    array/PDE model, returning a ``{element_name: derivative}`` map keyed by the
    column-major element names (``u[1]``, ``u[2,3]``, ...).

    This is the single-shot RHS hook the cross-language PDE-simulation
    conformance tier uses to check that Julia, Python, and Rust
    agree on the *discretized RHS* independently of any integrator. ``state``
    supplies the value of every state element (same keying as
    ``initial_conditions`` in :func:`simulate`).

    ``compiler`` is the same closed vocabulary ``esm_problem`` takes, and for
    the same reason: this entry point builds and evaluates a right-hand side, so
    WHICH machinery does it is the caller's to name. ``None`` means ``native``,
    which is strict — a rule that would walk per cell is ``compiler_refused_rule``
    here too. ``sympy`` has no scalar-lambdified form to offer a single-shot RHS
    probe and is refused."""
    chosen = resolve_compiler(compiler)
    if chosen == "sympy":
        raise CompilerRefusedRuleError(
            "sympy",
            "the whole document",
            "evaluate_rhs answers from the NumPy interpreter's discretized "
            "right-hand side; the lambdified SymPy form is reached through "
            "esm_problem(..., compiler='sympy') and solve()",
            phase="construction",
        )
    policy = CompilerPolicy(
        compiler=chosen, strict=chosen == "native", every_tier_off=chosen == "interpreter"
    )
    with use_policy(policy), phase_scope("rhs"):
        return _evaluate_rhs_under(file_or_flat, state, t, parameters)


def _evaluate_rhs_under(
    file_or_flat: EsmFile | FlattenedSystem,
    state: dict[str, float],
    t: float,
    parameters: dict[str, float] | None,
) -> dict[str, float]:
    """:func:`evaluate_rhs`'s body, with the compiler policy already installed."""
    flat = file_or_flat if isinstance(file_or_flat, FlattenedSystem) else flatten(file_or_flat)
    if len(flat.independent_variables) > 1:
        raise UnsupportedDimensionalityError(
            "unlowered_operator: evaluate_rhs supports only time-dependent "
            "(pre-discretized) systems; got independent variables "
            f"{sorted(flat.independent_variables)} — an unlowered spatial operator"
        )
    build = _build_numpy_rhs(flat, dict(parameters or {}), dict(state))
    dy = build.rhs_function(float(t), build.y0)
    return {name: float(val) for name, val in zip(build.elem_names, dy)}


def observed_at_state(
    build: _NumpyRhsBuild,
    flat: FlattenedSystem,
    name: str,
    t: float,
    y: Any,
) -> Any:
    """The value of observed ``name`` at ONE trajectory sample ``(t, y)``.

    esm-spec §5.23 / §6.6.5: a reference denotes its expansion, so an observed
    is readable wherever its defining expression is — including an ARRAY-valued,
    STATE-DEPENDENT one, which no build-time product can carry (its value moves
    with the trajectory) and which the output-node reconstruction skips because
    it is not a scalar row. This is what a §6.6.5 ``coords`` / ``reduce``
    assertion on such an observed reads.

    The evaluation is the official one: a fresh :class:`EvalContext` seeded with
    the build's once-materialized STATE-FREE products, then
    :func:`_materialize_observeds` over the dependency-ordered time-varying
    observeds at this ``(t, y)`` — the same context shape and the same driver
    the per-step RHS and the output-node observed reconstruction use, so the
    number is the one the RHS saw at that state.

    Returns the observed's value (an ``ndarray`` for an array-valued one, a
    ``float`` for a 0-D one), or ``None`` when the build carries no observed of
    that name. ``name`` is matched flattened-first: exactly, then as a UNIQUE
    ``.<name>`` suffix.
    """

    def _ctx() -> EvalContext:
        return EvalContext(
            const_array_names=build.const_array_names,
            const_array_boundaries=build.const_array_boundaries,
            state_layout=build.state_layout,
            state_shapes=build.shapes,
            param_values=build.param_values,
            observed_values=dict(build.static_observed_values),
            y=np.asarray(y, dtype=float),
            t=float(t),
            index_sets=flat.index_sets,
            input_arrays=build.input_arrays,
            axis_valued_input_names=build.axis_valued_input_names,
            derived_rings=dict(build.static_derived_rings),
            derived_extents=build.derived_extents,
            factor_scope=build.factor_scope,
            var_index_sets=build.var_index_sets,
            element_types=build.element_types,
        )

    def _pick(ctx: EvalContext) -> Any:
        for source in (ctx.derived_rings, ctx.observed_values):
            if name in source:
                return source[name]
            hits = [k for k in source if str(k).endswith("." + name)]
            if len(hits) == 1:
                return source[hits[0]]
        return None

    # The state-free half is already materialized; only the time-varying half
    # has to be replayed at this sample.
    ctx = _ctx()
    if build.varying_observed:
        _materialize_observeds(build.varying_observed, ctx, skip_unresolved=True)
    got = _pick(ctx)
    if got is not None:
        return got
    # Fallback: an observed the const-geometry hoist DROPPED (a state-free one
    # outside the RHS dependency cone, which the tolerant hoist skips rather
    # than failing the build). It is still a legitimate assertion target, so
    # evaluate the whole dependency-ordered graph on demand — the same driver,
    # just not pre-materialized. Reached only when the cheap path found nothing.
    ctx = _ctx()
    _materialize_observeds(build.ordered_observed, ctx, skip_unresolved=True)
    return _pick(ctx)


def _body_has_aggregate(expr: Expr) -> bool:
    """Does ``expr`` contain an aggregate node anywhere?

    The ``faq`` ladder is the only thing the compiler report records and the only
    thing a per-cell refusal can come from, so a body with no aggregate has
    nothing to probe.
    """
    if isinstance(expr, ExprNode):
        if is_aggregate_op(expr.op):
            return True
        return any(_body_has_aggregate(child) for child in iter_children(expr))
    return False


def probe_output_time_observeds(
    flat: FlattenedSystem,
    build: _NumpyRhsBuild,
    t: float,
) -> None:
    """Exercise the OUTPUT-TIME observed pass, for the rules nothing else did.

    esm-libraries-spec §2.5.10 puts every evaluation a compiler performs for a
    Problem under the compiler, "not the right-hand side alone: the
    materialization of constants and static observeds at construction, the
    per-segment seed, the right-hand side, and the observeds reported at output
    times". The first three happen already — the hoist inside
    :func:`_build_numpy_rhs`, the per-segment seed IS a build, and
    ``esm_problem`` evaluates one right-hand side. This is the fourth.

    What it must NOT do is evaluate them twice. The pass
    :func:`_simulate_with_numpy` runs at an output node evaluates the whole
    observed graph when nothing varies along the trajectory, and only
    ``varying_observed`` when something does — and those are precisely the sets
    the hoist and the right-hand side have just evaluated, on the same bodies
    through the same ladder. Running the pass unconditionally therefore bought
    no diagnostic and doubled the cost of the const-geometry hoist, which for a
    conservative-regrid document is most of the build.

    So it probes the difference: an observed whose body holds an aggregate and
    which no earlier phase attributed a landing to. In every corpus document
    that set is empty and this costs one pass over the observed list. It is not
    assumed empty, because a future pass that evaluates something new should be
    covered by the compiler that ran it rather than silently exempt.

    Unresolved observeds are skipped exactly as the output-node pass skips them,
    so this cannot turn a document the run tolerates into a build failure — only
    a refusal the active compiler owes the caller travels out of it.
    """
    policy = _compiler.active_policy()
    already = set(policy.report.rules()) if policy is not None else set()
    pending = [
        (name, rhs)
        for name, rhs in build.varying_observed
        if f"observed {name}" not in already and _body_has_aggregate(rhs)
    ]
    if not pending:
        return
    ctx = EvalContext(
        const_array_names=build.const_array_names,
        const_array_boundaries=build.const_array_boundaries,
        state_layout=build.state_layout,
        state_shapes=build.shapes,
        param_values=build.param_values,
        observed_values=dict(build.static_observed_values),
        y=np.asarray(build.y0, dtype=float),
        t=float(t),
        index_sets=flat.index_sets,
        derived_rings=dict(build.static_derived_rings),
        # Bound exactly as `_simulate_with_numpy` binds it at an output node, so
        # the probe measures that pass rather than a differently-seeded twin.
        input_arrays=build.input_arrays,
        axis_valued_input_names=build.axis_valued_input_names,
        derived_extents=build.derived_extents,
        factor_scope=build.factor_scope,
        var_index_sets=build.var_index_sets,
        element_types=build.element_types,
    )
    with _compiler.phase_scope("observed-output"):
        _materialize_observeds(pending, ctx, skip_unresolved=True)


def _observed_trajectory(
    flat: FlattenedSystem,
    build: _NumpyRhsBuild,
    times: np.ndarray,
    states: np.ndarray,
) -> tuple[list[str], np.ndarray]:
    """Sample scalar and declared-shaped observeds on the solution's time grid."""
    ordered = build.ordered_observed
    shaped = {
        name
        for name, declaration in {**flat.state_variables, **flat.observed_variables}.items()
        if declaration.shape
    }

    def output(name: str, scalars: dict[str, float], arrays: dict[str, np.ndarray]):
        if name in shaped and name in arrays:
            array = np.asarray(arrays[name], dtype=float)
            expected = build.shapes.get(name)
            if expected and array.shape != expected:
                raise SimulationError(
                    f"observed '{name}' produces shape {array.shape}, expected {expected}"
                )
            return array
        if name in scalars:
            return np.asarray(scalars[name], dtype=float)
        return None

    # Const observeds were materialized at build. Reuse their results directly
    # and seed each replay with them so varying rules see the same scope as RHS.
    static_values = build.static_observed_values
    static_arrays = build.static_derived_rings
    series: dict[str, np.ndarray] = {}
    series_shapes: dict[str, tuple[int, ...]] = {}
    varying = build.varying_observed
    if varying:
        for j, t in enumerate(times):
            ctx = EvalContext(
                const_array_names=build.const_array_names,
                const_array_boundaries=build.const_array_boundaries or {},
                state_layout=build.state_layout,
                state_shapes=build.shapes,
                param_values=build.param_values,
                observed_values=dict(static_values),
                y=states[:, j],
                t=float(t),
                index_sets=flat.index_sets,
                input_arrays=build.input_arrays,
                axis_valued_input_names=build.axis_valued_input_names,
                derived_rings=dict(static_arrays),
                derived_extents=build.derived_extents,
                factor_scope=build.factor_scope,
                var_index_sets=build.var_index_sets,
                element_types=build.element_types,
            )
            _materialize_observeds(varying, ctx, skip_unresolved=True)
            for name, _ in varying:
                value = output(name, ctx.observed_values, ctx.derived_rings)
                if value is None:
                    # An unresolvable dead observed is omitted as on the RHS.
                    series.pop(name, None)
                elif j == 0:
                    series_shapes[name] = value.shape
                    series[name] = np.empty((value.size, times.size), dtype=float)
                elif name in series and value.shape != series_shapes[name]:
                    if name in shaped:
                        raise SimulationError(
                            f"observed '{name}' changes shape from {series_shapes[name]} to {value.shape}"
                        )
                    series.pop(name)
                if name in series:
                    series[name][:, j] = value.reshape(-1)

    names: list[str] = []
    blocks: list[np.ndarray] = []
    for name, _ in ordered:
        if name in series:
            shape = series_shapes[name]
            rows = series[name]
        else:
            value = output(name, static_values, static_arrays)
            if value is None:
                continue
            shape = value.shape
            rows = np.broadcast_to(value.reshape(-1, 1), (value.size, times.size))
        names.extend(_element_names([name], {name: shape}))
        blocks.append(rows)
    return names, np.vstack(blocks) if blocks else np.empty((0, times.size), dtype=float)


def _simulate_observeds_only(
    flat: FlattenedSystem,
    build: _NumpyRhsBuild,
    tspan: tuple[float, float],
    *,
    saveat: Any = None,
    callback: Any = None,
) -> Solution:
    """Sample a stateless document's observeds, with one row per field cell."""
    t0, t1 = float(tspan[0]), float(tspan[1])
    # ``saveat`` resolves through the SAME helper as every other pathway that
    # honours it: an algebraic body can be evaluated at any time, but its
    # trajectory is restricted to the requested span.
    requested = _saveat_times(saveat, t0, t1)
    if requested is not None:
        t_out = requested
    elif t0 == t1:
        t_out = np.asarray([t0], dtype=float)
    else:
        t_out = np.linspace(t0, t1, DENSE_OUTPUT_MIN_POINTS)

    if t_out.size:
        out_vars, y_out = _observed_trajectory(flat, build, t_out, np.empty((0, t_out.size)))
    else:
        out_vars, y_out = [], np.empty((0, 0), dtype=float)

    if callback is not None:
        callback(t_out, y_out)
    return Solution(
        t=t_out,
        y=y_out,
        vars=out_vars,
        retcode=ReturnCode.Success,
        message="The solver successfully reached the end of the integration interval.",
        nfev=0,
        njev=0,
        nlu=0,
    )


def _simulate_with_numpy(
    flat: FlattenedSystem,
    tspan: tuple[float, float],
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    method: str,
    rtol: float = 1e-10,
    atol: float = 1e-12,
    loader_arrays: dict[str, np.ndarray] | None = None,
    inspect: BuildInspection | None = None,
    prebuilt: _NumpyRhsBuild | None = None,
    maxiters: int | None = None,
    saveat: Any = None,
    callback: Any = None,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> Solution:
    """Integrate a flattened system containing array ops via the NumPy interpreter.

    ``loader_arrays`` maps each loaded field's flattened parameter name
    (``<ModelPath>.<param>``) to
    its provider-materialized array (DESIGN pde_simulation_pipeline §2): the
    RHS resolves those names through :class:`EvalContext.input_arrays`, and any
    scoped-reference ``ic`` folds them into u0 at build time (R2).

    ``inspect`` is the optional :class:`BuildInspection` observability sink,
    filled right after the RHS build (see :func:`_fill_build_inspection`);
    nothing downstream consults it, so results are identical either way.

    ``prebuilt`` is the :class:`_NumpyRhsBuild` a :class:`EsmProblem` already
    compiled at construction (esm-libraries-spec §2.5.2 puts the compile in
    construction, not in the run). When given, the build is REUSED verbatim —
    no second compile, and no second provider sample — and ``inspect`` was
    already filled by the constructor. ``None`` builds here, exactly as before.

    ``maxiters`` caps right-hand-side evaluations (``ReturnCode.MaxIters`` when
    spent); ``saveat`` names the output times; ``callback`` is the run's
    :class:`~earthsci_ast.problem.CallbackSet`, fired at every output node."""
    try:
        if prebuilt is not None:
            build = prebuilt
        else:
            build = _build_numpy_rhs(
                flat,
                parameters,
                initial_conditions,
                loader_arrays=loader_arrays,
                const_array_boundaries=const_array_boundaries,
                start_time=float(tspan[0]),
            )
            if inspect is not None:
                _fill_build_inspection(
                    inspect, flat, build, float(tspan[0]), loader_arrays=loader_arrays
                )
        if build.total_size == 0:
            # A system whose only states were value-invention producers (dropped
            # from the ODE at setup) is stateless in the same sense, so its
            # observed graph is answered the same way.
            # A CALCULATOR-shaped array document: no ODE state, but a real
            # observed graph — the shape a recurrence definition naturally has
            # (esm-spec §4.3.1.1), and the shape §6.6.5's observed-assertion
            # form is written against. There is nothing to integrate, so the run
            # returns the observed graph's values instead of a trajectory, which
            # is what the scalar engine's observed-only path has always done.
            #
            # An EMPTY document — neither states nor observeds — goes the same
            # way, and answers with a no-op success carrying no rows. That is
            # the contract `test_empty_system` pins, and it is the same answer
            # the `sympy` compiler's observed-only path gives. Refusing here
            # would make an empty document's verdict depend on which compiler
            # built it, which is exactly what naming a compiler is supposed to
            # stop.
            return _simulate_observeds_only(flat, build, tspan, saveat=saveat, callback=callback)
        shapes = build.shapes
        state_names = build.state_names
        y0 = build.y0
        rhs_function = build.rhs_function

        sol = solve_ivp(
            fun=_limit_iters(rhs_function, maxiters),
            t_span=tspan,
            y0=y0,
            method=method,
            rtol=rtol,
            atol=atol,
            dense_output=True,
        )

        elem_names = _element_names(state_names, shapes)
        t_out, y_out = _densify_solution(sol, tspan, saveat=saveat)

        out_vars = list(elem_names)
        if build.ordered_observed and y_out.size:
            observed_names, observed_rows = _observed_trajectory(flat, build, t_out, y_out)
            if observed_names:
                y_out = np.vstack([y_out, observed_rows])
                out_vars.extend(observed_names)

        retcode, message = _retcode_from_scipy(sol)
        if callback is not None:
            callback(t_out, y_out)
        return Solution(
            t=t_out,
            y=y_out,
            vars=out_vars,
            retcode=retcode,
            message=message,
            nfev=sol.nfev,
            njev=sol.njev,
            nlu=sol.nlu,
        )

    except UnsupportedDimensionalityError:
        raise
    except Exception as e:
        return _failure_result(f"Simulation failed: {e}", retcode=_retcode_for_error(e))
