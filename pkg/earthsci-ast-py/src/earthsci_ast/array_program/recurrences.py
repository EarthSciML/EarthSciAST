"""Lowers an observed that reads itself at earlier positions to an ordered
loop.

The loop runs along the one axis the reads go back on, from its first position
up. A pass computes every cell at one position of that axis at once: the cells
do not read each other, whatever their other indices. The members of a stacked
group are the exception, and are computed one after another within a pass.
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass, replace
from math import prod
from typing import Any

import numpy as np

from ..compiler import CompilerRefusedRuleError
from ..esm_types import Expr, ExprNode
from ..recurrence import (
    MEMBER_SYM,
    Recurrence,
    RecurrenceError,
    analyze_recurrence,
    cell_restricted_body,
)
from ..error_handling import RECURRENCE_NOT_WELLFOUNDED
from .builder import Builder
from .expressions import Lowering
from .names import row_major_strides
from .nodes import (
    MAX_CHECK_DETAILS,
    Affine,
    AxisPosition,
    Block,
    Check,
    ElementType,
    Fold,
    Gather,
    IntegerValue,
    Outside,
    OutsideRange,
    Reshape,
    Shape,
    Sweep,
    ValueId,
    ValueType,
    WriteBlock,
)
from .ranges import SteppedRange, resolve_range
from .scope import Scope, SweepScope, add_affine, affine_bounds, scale_affine, shift_affine

#: The code of a read of a cell that has no value yet.
UNAVAILABLE = "E_TREEWALK_RECUR_UNAVAILABLE"


@dataclass(frozen=True)
class RecurrencePlan:
    """How one self-reading observed is computed. Axes are those of the observed."""

    name: str
    #: The index symbol of each axis and the values it takes, one apart.
    symbols: tuple[str, ...]
    ranges: tuple[SteppedRange, ...]
    #: The axis the loop runs along.
    sweep_axis: int
    #: The axes computed all at once within a pass.
    independent_axes: tuple[int, ...]
    #: The value of a cell, for each member of a stacked group in the order they
    #: are computed. The members are the last axis. ``None`` stands for no group.
    member_axis: int | None
    bodies: tuple[Expr, ...]

    @property
    def shape(self) -> Shape:
        return tuple(found.count for found in self.ranges)


def _static_range(lowering: Lowering, spec: Any) -> SteppedRange | None:
    """The values of a range that has the same ones everywhere, if it has any."""
    if spec is None:
        return None
    try:
        found = resolve_range(lowering, spec)
    except (CompilerRefusedRuleError, ValueError):
        return None
    return found if isinstance(found, SteppedRange) and found.count else None


def plan_recurrence(lowering: Lowering, name: str, definition: Expr) -> RecurrencePlan:
    """Choose the axes. Refuses a self-read that is not well founded."""

    def bounds(spec: Any) -> tuple[int, int] | None:
        found = _static_range(lowering, spec)
        return None if found is None else (found.start, found.reversed().start)

    found = analyze_recurrence(
        name, name, definition, symbol_bounds=bounds, require_static_axis=True
    )
    if found is None:
        lowering.refuse(f"'{name}' is defined in terms of itself")
    frame = found.frame_node
    ranges = tuple(_axis_range(lowering, found, symbol) for symbol in found.idx_names)
    body = cell_restricted_body(frame, found.idx_names, lambda fields: replace(frame, **fields))
    grouped = found.idx_names[-1] == MEMBER_SYM
    member_axis = len(ranges) - 1 if grouped else None
    return RecurrencePlan(
        name=name,
        symbols=tuple(found.idx_names),
        ranges=ranges,
        sweep_axis=found.axis,
        independent_axes=tuple(
            axis for axis in range(len(ranges)) if axis not in (found.axis, member_axis)
        ),
        member_axis=member_axis,
        bodies=_member_bodies(body, ranges[-1].count) if grouped else (body,),
    )


def _axis_range(lowering: Lowering, found: Recurrence, symbol: str) -> SteppedRange:
    held = _static_range(lowering, found.frame_node.ranges.get(symbol))
    if held is None or (held.step != 1 and held.count > 1):
        raise RecurrenceError(
            RECURRENCE_NOT_WELLFOUNDED,
            f"axis '{symbol}' of the recurrence definition of '{found.var}' is not a static "
            f"unit-step ascending interval. A ragged, derived, strided or unresolved axis "
            f"carries no total order to fold along (esm-spec §4.3.1.1).",
        )
    return replace(held, step=1)


def _member_bodies(body: Expr, count: int) -> tuple[Expr, ...]:
    """The members of a stacked group, taken apart from the chain of ``ifelse``
    on the member's number that :mod:`~earthsci_ast.recurrence_group` made."""
    bodies = []
    for _ in range(count - 1):
        assert isinstance(body, ExprNode) and body.op == "ifelse"
        _, member, body = body.args
        bodies.append(member)
    return (*bodies, body)


# --------------------------------------------------------------------------- #
# Reads of the variable inside its own definition
# --------------------------------------------------------------------------- #


def read_swept(lowering: Lowering, forms: Sequence[Affine], scope: Scope) -> ValueId:
    """The variable being computed at one-based subscripts, over the scope's box.
    A read of a cell that has no value yet, or of one outside the variable, fails
    where the guard of the scope holds."""
    sweep = scope.sweep
    assert sweep is not None
    builder = lowering.builder
    shape = builder.shape_of(sweep.carried)
    if len(forms) != len(shape):
        lowering.refuse(
            f"'{sweep.name}' has {len(shape)} axes and is read at {len(forms)} subscripts"
        )
    positions = [shift_affine(form, -first) for form, first in zip(forms, sweep.origin)]
    # How far the read is behind the last position that has a value.
    behind = add_affine(
        Affine.of(-1, [(IntegerValue(sweep.counter), 1)]),
        scale_affine(positions[sweep.axis], -1),
    )
    if sweep.member is not None and not positions[-1].terms:
        behind = shift_affine(behind, int(positions[-1].constant < sweep.member))
    outside: list[Outside] = []
    unproved: list[tuple[Affine, int]] = []
    for position, extent in zip([*positions, behind], [*shape, shape[sweep.axis]]):
        limits = affine_bounds(position, scope.box)
        inside = limits is not None and 0 <= limits[0] and limits[1] < extent
        outside.append("inside" if inside else "error")
        if not inside:
            unproved.append((position, extent))
    if unproved:
        rests, extents = zip(*unproved)
        tripped = builder.add(OutsideRange(rests, extents, scope.box))
        if scope.guard is not None:
            tripped = builder.binary("and", tripped, scope.guard)
        # The cell as the author counts it; the member of a group is not theirs.
        shown = forms if sweep.member is None else forms[:-1]
        details = [builder.position(form, scope.box, "int64") for form in shown[:MAX_CHECK_DETAILS]]
        cell = ",".join(f"{{{k}}}" for k in range(len(details)))
        name = sweep.name.replace("{", "{{").replace("}", "}}")
        builder.check(
            UNAVAILABLE,
            lowering.rule,
            tripped,
            details,
            f"causal self-read of '{name}' at cell [{cell}] is not available: the position is "
            "outside the recurrence axis, or the sweep has not published that cell yet "
            "(esm-spec §4.3.1.1). Guard the base case inside the body, e.g. "
            "`ifelse(k <= 1, <base>, <recurrence>)`,",
        )
    return builder.add(Gather(sweep.carried, tuple(positions), tuple(outside[:-1]), scope.box))


# --------------------------------------------------------------------------- #
# The loop
# --------------------------------------------------------------------------- #


def lower_recurrence(lowering: Lowering, name: str, definition: Expr) -> ValueId:
    """The whole value of the observed ``name``, whose definition reads it."""
    plan = plan_recurrence(lowering, name, definition)
    builder = lowering.builder
    single = lowering.prepared.element_types.get(name) == "Float32"
    held: ElementType = "float32" if single else "float64"
    # A cell without a value is NaN, so that a caller who does not look at the
    # checks still sees that something was read too early.
    empty = builder.broadcast(builder.constant(np.nan, held), plan.shape)
    zero = builder.constant(0, "int64")
    initial = (empty, builder.constant(False, "bool"), zero, *([zero] * MAX_CHECK_DETAILS))
    with lowering.subblock(
        [ValueType((), "int64"), *(builder.type_of(value) for value in initial)]
    ) as body:
        counter, cells, *fault = body.own
        for member, expression in enumerate(plan.bodies):
            cells = _publish(lowering, plan, expression, member, counter, cells)
        # The checks of a pass are reported outside the loop.
        checks, body.checks = body.checks, []
        block = body.close([cells, *record_first_fault(body, checks, fault)])

    def carried(result: int) -> ValueId:
        return builder.add(Sweep(plan.ranges[plan.sweep_axis].count, initial, block, result))

    for number, check in enumerate(checks):
        this_one = builder.compare("equal", carried(2), builder.constant(number, "int64"))
        details = [carried(3 + k) for k in range(len(check.details))]
        builder.check(
            check.code,
            check.rule,
            builder.binary("and", carried(1), this_one),
            details,
            check.template,
        )
    return builder.convert(carried(0), "float64")


def _publish(
    lowering: Lowering,
    plan: RecurrencePlan,
    expression: Expr,
    member: int,
    counter: ValueId,
    cells: ValueId,
) -> ValueId:
    """``cells`` with those one member has at the counter's position computed."""
    builder = lowering.builder
    here = Affine.of(0, [(IntegerValue(counter), 1)])
    starts = [Affine(0)] * len(plan.ranges)
    starts[plan.sweep_axis] = here
    if plan.member_axis is not None:
        starts[plan.member_axis] = Affine(member)
    symbols = {
        symbol: shift_affine(start, found.start)
        for symbol, found, start in zip(plan.symbols, plan.ranges, starts)
    }
    for axis, position in enumerate(plan.independent_axes):
        symbols[plan.symbols[position]] = plan.ranges[position].along(axis)
    scope = Scope(
        tuple(plan.shape[axis] for axis in plan.independent_axes),
        symbols,
        sweep=SweepScope(
            plan.name,
            plan.sweep_axis,
            counter,
            cells,
            tuple(found.start for found in plan.ranges),
            None if plan.member_axis is None else member,
        ),
    )
    value = lowering.value(expression, scope)
    block = tuple(
        extent if axis in plan.independent_axes else 1 for axis, extent in enumerate(plan.shape)
    )
    # A binary32 variable is rounded here, before any later cell reads it.
    value = builder.convert(builder.reshape(value, block), builder.type_of(cells).element_type)
    return builder.add(WriteBlock(cells, value, tuple(starts)))


def record_first_fault(
    body: Builder, checks: Sequence[Check], fault: Sequence[ValueId]
) -> list[ValueId]:
    """The record of the first check that failed, carried from pass to pass: whether
    there is one, its number and its details."""
    failed, number, *details = fault
    for k, check in enumerate(checks):
        shape = body.shape_of(check.tripped)
        count = prod(shape)
        if not count:
            continue
        # The row-major position of the first element that failed, or their count.
        strides = row_major_strides(shape)
        ordinal = Affine.of(0, ((AxisPosition(axis), n) for axis, n in enumerate(strides)))
        none = body.constant(count, "int64")
        failing = body.select(check.tripped, body.position(ordinal, shape, "int64"), none)
        first = body.add(Fold("minimum", body.reshape(failing, (count,)), none))
        new = body.binary("and", body.compare("less", first, none), body.unary("not", failed))
        at = (Affine.of(0, [(IntegerValue(first), 1)]),)
        for d, value in enumerate(check.details):
            if body.shape_of(value):
                value = body.add(Gather(body.reshape(value, (count,)), at, ("clamp",), ()))
            details[d] = body.select(new, value, details[d])
        number = body.select(new, body.constant(k, "int64"), number)
        failed = body.binary("or", failed, new)
    return [failed, number, *details]


def checks_of_loop(body: Block) -> list[tuple[ValueId, tuple[ValueId, ...]]]:
    """What :func:`record_first_fault` recorded in ``body``, read back from its nodes: the
    condition of each check, in order, and the details it shows."""

    def node(value: ValueId) -> Any:
        """The node of ``value``, or ``None`` for a parameter."""
        number = value - len(body.parameters)
        return body.nodes[number] if number >= 0 else None

    def unflattened(value: ValueId, shape: Shape) -> ValueId:
        """The array of ``shape`` that was made one axis."""
        return value if body.type_of(value).shape == shape else node(value).x

    failed, _, *shown = body.results[1:]
    found = []
    while failed >= len(body.parameters):
        failed, new = node(failed).x, node(failed).y
        first = node(node(node(new).x).x).x
        flat = node(first).x
        failing = node(flat)
        if isinstance(failing, Reshape):
            failing = node(failing.x)
        tripped = failing.condition
        shape = body.type_of(tripped).shape
        details = []
        for k, value in enumerate(shown):
            chosen = node(value)
            if chosen is None or chosen.condition != new:
                continue
            shown[k] = chosen.on_false
            taken = node(chosen.on_true)
            at_first = Affine.of(0, [(IntegerValue(first), 1)])
            if isinstance(taken, Gather) and taken.subscripts == (at_first,):
                details.append(unflattened(taken.x, shape))
            else:
                details.append(chosen.on_true)
        found.append((tripped, tuple(details)))
    return found[::-1]
