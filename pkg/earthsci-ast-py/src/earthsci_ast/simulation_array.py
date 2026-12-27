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

from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any, Callable

import numpy as np

from . import compiler as _compiler
from ._show import show_equation, show_expr
from .classification import (
    faq_output_box,
    ic_as_values,
    is_implicit_lhs,
)
from .compiler import (
    CompilerPolicy,
    CompilerRefusedRuleError,
    phase_scope,
    resolve_compiler,
    use_policy,
)
from .errors import IcReadsStateError
from .esm_types import EsmFile, Expr, ExprNode, is_aggregate_op
from .expr_walk import iter_children, iter_free_names
from .expression import UnsupportedConstructError
from .flatten import (
    FlattenedEquation,
    FlattenedSystem,
    UnsupportedDimensionalityError,
    _expand_range,
    flatten,
    normalize_indexed_definitions,
)
from .index_alignment import (
    align_expression,
    axis_sizes,
)
from .numpy_interpreter import (
    EvalContext,
    NumpyInterpreterError,
    _RaggedRange,
    _resolve_range_spec,
    eval_expr,
)
from .piecewise_definitions import combine_piecewise_definitions, read_arrays_at_cells
from .precision import effective_element_types
from .prepared_system import prepare_system, refuse_unset_states
from .simulation_common import (
    DENSE_OUTPUT_MIN_POINTS,
    ReturnCode,
    Solution,
    _failure_result,
    _limit_iters,
    _retcode_for_error,
    _retcode_from_scipy,
    solve_ivp,
)
from .state_precision import round_states, storing_states
from .sympy_bridge import SimulationError
from .system_resolution import (  # noqa: F401
    _algebraically_defined_states,
    _align_named_operands,
    _aligned_ic_rhs,
    _assert_driver_equations_are_appliable,
    _assert_no_unsolved_algebraic_constraint,
    _bare_index_definition_rhs,
    _binning_coord_arrays,
    _collect_algebraic_substitutions,
    _const_factor_alias_names,
    _const_input_boundaries,
    _declared_shape_lookup,
    _detect_value_invention_states,
    _differentiated_lhs_target,
    _expr_referenced_names,
    _feed_back_vi_members,
    _fetch_gated_providers,
    _frontdoor_extents_and_members,
    _gated_alias_claims,
    _gated_const_keys,
    _gated_sample,
    _gated_supports_selection,
    _ic_observed_definitions,
    _initial_condition_bindings,
    _join_producer_nodes,
    _linear_pos,
    _log,
    _materialize_observeds,
    _materialize_one_observed,
    _neutral_selection_to_native,
    _order_observed_equations,
    _parse_element_key,
    _plan_initialization_system,
    _rebind_index_syms,
    _reconstruct_model_json,
    _refuse_unalignable_operand,
    _refuse_unsized_scalar_broadcast,
    _resolve_index_set_shape,
    _resolve_state_element,
    _state_field_value,
    _substitute_algebraic,
    _unbundle_gated_gate,
    _var_index_sets,
    classify_second_whole_definition,
    ic_start_reads,
    whole_definition_target,
)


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

    * A SELF-CONTAINED RHS, usually one aggregate (the discretized-stencil / sum-product form,
      possibly carrying a named ``semiring``, ``{"from": ...}`` index sets, a
      ``join`` / ``filter`` gate, or contracted reduction indices): the full NumPy
      interpreter materializes the whole output-box array in ONE pass — reductions
      and gates included — and each element is written to the matching flat-state
      slot. The LHS and RHS output boxes share index symbols, so element ``multi``
      of the result maps to ``var[idx_exprs(multi)]`` (a scalar result broadcasts
      to every cell).
    * An expression that references the LHS output-index symbols: it is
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
    # materializes the whole output box in one pass, as does arithmetic on such
    # aggregates (the terms `operator_compose` adds up). An expression that reads
    # the LHS output-index symbols is evaluated per cell with them bound.
    rhs_is_box = isinstance(rhs, ExprNode) and (
        is_aggregate_op(rhs.op) or set(syms).isdisjoint(iter_free_names(rhs))
    )
    result = np.asarray(eval_expr(rhs, ctx), dtype=float) if rhs_is_box else None
    box = tuple(len(r) for r in ranges)
    if rhs_is_box and not is_aggregate_op(rhs.op) and result.ndim and result.shape != box:
        raise SimulationError(
            f"D({head}): the right-hand side has shape {result.shape} for a left-hand "
            f"side over {box}"
        )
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
                elif arr.size == n and arr.shape == shape[: arr.ndim]:
                    # It leaves out trailing axes of one cell (esm-spec §4.3.4 rule 2).
                    dy[start : start + n] = arr.reshape(-1)
                else:
                    raise SimulationError(
                        f"array_shape_mismatch: D({inner}): the right-hand side has the shape "
                        f"{arr.shape} and the state has the shape {shape}"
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
    # Effective per-variable ``element_type`` (see
    # :func:`~earthsci_ast.precision.effective_element_types`).
    # Threaded into every EvalContext this build spawns. Empty for every document
    # that declares no per-variable precision.
    element_types: dict[str, str] = field(default_factory=dict)
    # The elements of the state that are stored in binary32. This interpreter
    # evaluates none: a document that has one is refused before it is built.
    narrow_states: np.ndarray | None = None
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
        observed_eqs, set(definitions), effective_element_types(flat), flat=flat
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
    policy = _compiler.active_policy()
    if policy is not None and policy.compiler == "jax":
        raise AssertionError("compiler='jax' reached the NumPy right-hand-side build")

    prepared = prepare_system(
        flat,
        parameters,
        initial_conditions,
        loader_arrays=loader_arrays,
        static_cache=static_cache,
        gated_providers=gated_providers,
        sample_time=sample_time,
        build_only=build_only,
        start_time=start_time,
        ic_start_samples=ic_start_samples,
        refreshable_inputs=refreshable_inputs,
        const_array_boundaries=const_array_boundaries,
    )
    flat = prepared.flat
    shapes = prepared.shapes
    state_names = prepared.state_names
    state_layout = prepared.state_layout
    total_size = prepared.total_size
    working_equations = prepared.driver_equations
    ordered_observed = prepared.ordered_observed
    param_values = prepared.param_values
    loader_arrays = prepared.input_arrays
    axis_valued_names = prepared.axis_valued_input_names
    const_array_boundaries = prepared.const_array_boundaries
    factor_scope = prepared.factor_scope
    var_index_sets = prepared.var_index_sets
    element_types = prepared.element_types
    derived_extents = prepared.derived_extents
    vi_members = prepared.vi_members
    field_ic_eqs = prepared.field_ics
    scalar_ic_eqs = prepared.scalar_ics
    init_planned = prepared.init_plan
    init_steps = init_planned[0].steps if init_planned else []
    ic_t0 = prepared.ic_time
    ic_data = prepared.ic_inputs
    ic_boundaries = prepared.ic_boundaries
    y0 = prepared.default_state.copy()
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
    for target, value in prepared.supplied_initial_values():
        y0[target] = value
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
        var_axes=prepared.var_axes,
        scope_arrays=ic_scope_arrays,
        param_values=param_values,
        observed_scalars=ic_observed_scalars,
        t0=ic_t0,
        const_array_boundaries=ic_boundaries,
    )
    refuse_unset_states(prepared, y0)

    # Const-geometry hoist + cadence split of the observeds: materialize the
    # STATE-FREE (loader-invariant, then loader-volatile) observeds ONCE here and
    # return the dependency-ordered TIME-VARYING subset the per-step RHS must
    # re-evaluate. See :func:`_partition_and_materialize_observeds`.
    const_array_names = _const_array_observed_names(ordered_observed) | prepared.const_input_names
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
        has_value_invention_states=bool(prepared.value_invention_names),
        factor_scope=factor_scope,
        var_index_sets=var_index_sets,
        element_types=element_types,
        derived_extents=derived_extents,
        vi_members=vi_members,
    )


def single_build(compiler: str) -> Callable[..., Any]:
    """The function that builds a right-hand side for a whole run under
    ``compiler``, with the arguments of :func:`_build_numpy_rhs`."""
    if compiler == "jax":
        from .jax_compiler.problem_build import build_array_problem

        return build_array_problem
    return _build_numpy_rhs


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
        return _evaluate_rhs_under(file_or_flat, state, t, parameters, single_build(chosen))


def _evaluate_rhs_under(
    file_or_flat: EsmFile | FlattenedSystem,
    state: dict[str, float],
    t: float,
    parameters: dict[str, float] | None,
    build_rhs: Callable[..., Any],
) -> dict[str, float]:
    """:func:`evaluate_rhs`'s body, with the compiler policy already installed."""
    flat = file_or_flat if isinstance(file_or_flat, FlattenedSystem) else flatten(file_or_flat)
    if len(flat.independent_variables) > 1:
        raise UnsupportedDimensionalityError(
            "unlowered_operator: evaluate_rhs supports only time-dependent "
            "(pre-discretized) systems; got independent variables "
            f"{sorted(flat.independent_variables)} — an unlowered spatial operator"
        )
    flat = combine_piecewise_definitions(normalize_indexed_definitions(flat))
    build = build_rhs(read_arrays_at_cells(flat), dict(parameters or {}), dict(state))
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
    if not isinstance(build, _NumpyRhsBuild):
        return build.observed_at(name, float(t), y)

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
    if not isinstance(build, _NumpyRhsBuild):
        return build.observed_trajectory(times, states)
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
                    f"array_shape_mismatch: observed '{name}' produces shape {array.shape}, expected {expected}"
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
        y0 = build.y0
        rhs_function = build.rhs_function

        sol = solve_ivp(
            fun=_limit_iters(rhs_function, maxiters),
            t_span=tspan,
            y0=y0,
            method=storing_states(method, build.narrow_states),
            rtol=rtol,
            atol=atol,
            dense_output=True,
        )

        t_out, y_out = _densify_solution(sol, tspan, saveat=saveat)
        y_out = round_states(y_out, build.narrow_states)

        out_vars = list(build.elem_names)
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
