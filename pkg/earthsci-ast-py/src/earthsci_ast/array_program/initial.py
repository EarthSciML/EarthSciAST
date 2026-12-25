"""Lowers the equations that set the state at the start of a run.

A starting value is computed in steps, because the caller's own values come after
the explicit initial conditions and before the initialization equations. Each step
is a program from the state vector so far to the new values of the states it sets.
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import replace
from typing import TYPE_CHECKING

from ..classification import faq_output_box, ic_as_values
from ..errors import SimulationError
from ..esm_types import Expr
from ..index_alignment import align_expression, axis_sizes
from ..simulation_array import _refuse_unalignable_operand
from .constants import ConstantEvaluator, evaluate_observeds, fixed_observeds
from .expressions import Lowering
from .names import order_live_observeds, state_blocks
from .nodes import (
    Affine,
    ArrayProgram,
    Assemble,
    AxisPosition,
    Box,
    Gather,
    InputSignature,
    Output,
    Shape,
    ValueId,
)
from .scope import Scope
from .targets import WholeDomain, plan_target
from .verify import verify

if TYPE_CHECKING:
    from ..prepared_system import PreparedSystem

#: States and the values they start from, in the order they are set.
Assignments = Sequence[tuple[str, Expr]]


def explicit_initial_conditions(prepared: PreparedSystem) -> Assignments:
    """The ``ic(u) ~ e`` equations. ``e`` reads no state."""
    return [*prepared.field_ics, *prepared.scalar_ics]


def initialization_steps(prepared: PreparedSystem) -> Assignments:
    """The initialization equations in the order that solves them by substitution,
    with ``ic(w)`` written as ``w``: a step reads the starting values so far."""
    if prepared.init_plan is None:
        return []
    sizes = axis_sizes(prepared.flat.index_sets or {})
    steps = []
    for target, value, _cells in prepared.init_plan[0].steps:
        body = ic_as_values(value)
        axes = prepared.var_axes.get(target)
        if axes and prepared.shapes.get(target) and _written_box(prepared, target, body) is None:
            _refuse_unalignable_operand(target, body, prepared.var_axes)
            body = align_expression(body, axes, prepared.var_axes, sizes)
        steps.append((target, body))
    return steps


def start_of_run(prepared: PreparedSystem) -> PreparedSystem:
    """``prepared`` with the data an initial condition reads, which is that of the
    start of the run. Data that differs from the run's own is an input of the
    program, like data that is replaced during the run."""
    data = prepared.ic_inputs
    sampled = {name for name, held in data.items() if held is not prepared.input_arrays.get(name)}
    return replace(
        prepared,
        input_arrays=data,
        axis_valued_input_names=frozenset(data),
        refreshable_inputs=prepared.refreshable_inputs | sampled,
    )


def lower_starting_values(
    prepared: PreparedSystem, assignments: Assignments, evaluate: ConstantEvaluator
) -> ArrayProgram:
    """The program of the states ``assignments`` set, one output for each, from
    the state vector before them, the parameters, the time and the forcing.
    ``prepared`` is that of :func:`start_of_run`."""
    lowering = Lowering(prepared, plan_target(WholeDomain(), prepared), evaluate)
    live, _ = order_live_observeds(prepared, lowering.names, [value for _, value in assignments])
    fixed = fixed_observeds(lowering)
    evaluate_observeds(lowering, [name for name in live if name in fixed])
    written: dict[str, ValueId] = {}
    for target, value in assignments:
        with lowering.rule_scope(f"ic({target})"):
            written[target] = _assign(lowering, target, value)
        # What a later step reads.
        lowering._variables[target] = written[target]
    outputs = [
        Output("observed", name, value, tuple((0, n) for n in lowering.builder.shape_of(value)))
        for name, value in written.items()
    ]
    program = lowering.builder.finish(
        WholeDomain(),
        InputSignature(
            state=state_blocks(prepared.state_names, prepared.shapes, "problem"),
            parameters=lowering.names.parameters,
            forcing=lowering.names.forcing,
            baked_parameters=tuple(sorted(lowering.baked_parameters)),
        ),
        outputs,
        rules=[f"ic({target})" for target, _ in assignments],
    )
    verify(program)
    return program


def _assign(lowering: Lowering, target: str, expression: Expr) -> ValueId:
    """The whole value of the state ``target`` after ``expression`` is written."""
    prepared = lowering.prepared
    if target not in prepared.state_layout:
        raise SimulationError(
            f"ic({target}): the target is not a state variable of the flattened system"
        )
    scope = Scope()
    value = lowering.materialize(lowering.expression(expression, scope), scope)
    shape = prepared.shapes.get(target, ())
    box = _written_box(prepared, target, expression) if shape else None
    whole = tuple((0, extent) for extent in shape)
    if box is None or box == whole:
        return _fit(lowering, target, value, shape)
    piece = lowering.fit(value, tuple(stop - start for start, stop in box))
    return lowering.builder.add(Assemble(shape, ((whole, lowering.variable(target)), (box, piece))))


def _written_box(prepared: PreparedSystem, target: str, expression: Expr) -> Box | None:
    """The zero-based cells a ``faq`` with output indices sets, which are those of
    its ranges; ``None`` for any other expression, which sets every cell."""
    try:
        ranges = faq_output_box(expression, prepared.flat.index_sets or {})
    except ValueError as error:
        raise SimulationError(f"ic({target}): {error}") from error
    if ranges is None:
        return None
    shape = prepared.shapes.get(target, ())
    if shape and len(ranges) != len(shape):
        raise SimulationError(
            f"ic({target}): {len(ranges)} output indices for a {len(shape)}-D unknown"
        )
    for (low, high), extent in zip(ranges, shape):
        if low < 1 or high > extent:
            raise SimulationError(
                f"ic({target}): the output range [{low}, {high}] is outside 1..{extent}"
            )
    return tuple((low - 1, high) for low, high in ranges)


def _fit(lowering: Lowering, target: str, value: ValueId, shape: Shape) -> ValueId:
    """``value`` over the whole state: a field at least as large as the state is
    read cell for cell from its first, one element fills every cell, and an axis
    of extent 1 repeats."""
    builder = lowering.builder
    found = builder.shape_of(value)
    same_rank = len(found) == len(shape)
    if found != shape and same_rank and all(have >= n for have, n in zip(found, shape)):
        cells = tuple(Affine.of(0, [(AxisPosition(axis), 1)]) for axis in range(len(shape)))
        return builder.add(Gather(value, cells, tuple("inside" for _ in shape), shape))
    if all(n == 1 for n in found) or (
        same_rank and all(have in (1, n) for have, n in zip(found, shape))
    ):
        return lowering.fit(value, shape)
    if not shape:
        raise SimulationError(
            f"ic({target}): RHS of a 0-D state must fold to a SCALAR (esm-spec §11.4), not a field"
        )
    raise SimulationError(
        f"ic({target}): its right-hand side has shape {found}, which does not cover the "
        f"target's grid {shape}"
    )
