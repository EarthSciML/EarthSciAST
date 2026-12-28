"""Lowers a prepared system to one array program."""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass, replace
from functools import partial, reduce
from math import prod
from typing import TYPE_CHECKING, NoReturn

# Imported for the operators they register.
from . import arrays as _arrays  # noqa: F401
from . import reductions as _reductions  # noqa: F401
from ..classification import _derivative_targets
from ..esm_types import ExprNode, is_aggregate_op
from ..expr_walk import iter_free_names
from ..simulation_array import rule_label
from ..sympy_bridge import SimulationError
from .constants import ConstantEvaluator, begin_observeds
from .expressions import Lowering
from .names import StateLayout, blocks_of, element_type_of
from .nodes import (
    Affine,
    ArrayProgram,
    Assemble,
    AxisPosition,
    Box,
    Gather,
    IntegerValue,
    Output,
    OutsideRange,
    Reshape,
    RoundSubscript,
    Shape,
    Transpose,
    ValueId,
)
from .ranges import SteppedRange, resolve_range
from .scope import Scope, affine_bounds, as_affine, shift_affine
from .targets import Target, plan_target
from .verify import verify

if TYPE_CHECKING:
    from ..flatten import FlattenedEquation
    from ..prepared_system import PreparedSystem


@dataclass(frozen=True)
class LoweringOptions:
    """What a program computes, and the layout of its state."""

    derivatives: bool = True
    #: Observeds to return, by flattened name.
    observeds: tuple[str, ...] = ()
    layout: StateLayout = "problem"


def lower_system(
    prepared: PreparedSystem,
    target: Target,
    options: LoweringOptions,
    evaluate: ConstantEvaluator,
) -> ArrayProgram:
    """The program that computes what ``options`` asks for on ``target``.

    Raises ``compiler_refused_rule`` naming the rule for one that cannot be
    lowered, so a program that is returned computes every rule it lists.
    """
    lowering = Lowering(prepared, plan_target(target, prepared), evaluate)
    equations = prepared.driver_equations if options.derivatives else []
    roots = [e for eq in equations for e in (eq.lhs, eq.rhs)]
    live = begin_observeds(lowering, [*roots, *options.observeds])
    for name in live:
        lowering.variable(name)
    outputs = lower_derivatives(lowering, equations)
    for name in options.observeds:
        value = lowering.variable(name)
        shape = lowering.builder.shape_of(value)
        outputs.append(Output("observed", name, value, tuple((0, n) for n in shape)))
    program = lowering.builder.finish(
        target,
        lowering.signature(blocks_of(prepared, prepared.state_names, options.layout)),
        outputs,
        rules=[*(f"observed {name}" for name in live), *(rule_label(eq) for eq in equations)],
    )
    verify(program)
    return program


def lower_derivatives(lowering: Lowering, equations: Sequence[FlattenedEquation]) -> list[Output]:
    """The boxes of the derivatives that ``equations`` write."""
    written: list[Output | _Scattered] = []
    for eq in equations:
        with lowering.rule_scope(rule_label(eq)):
            written.append(_lower_derivative(lowering, eq))
    return _join_scattered(lowering, written)


@dataclass(frozen=True)
class _Scattered:
    """A derivative at cells that are not one block, in the state's whole shape."""

    name: str
    value: ValueId
    #: Which cells the equation writes.
    cells: ValueId


def _join_scattered(lowering: Lowering, written: Sequence[Output | _Scattered]) -> list[Output]:
    """One output per block. A state with cells written apart is written whole."""
    builder = lowering.builder
    scattered = {w.name for w in written if isinstance(w, _Scattered)}
    outputs = [w for w in written if isinstance(w, Output) and w.name not in scattered]
    for name in sorted(scattered):
        shape = lowering.prepared.shapes[name]
        blocks = tuple(
            (w.box, w.value) for w in written if isinstance(w, Output) and w.name == name
        )
        zero = builder.constant(0.0, element_type_of(lowering.prepared, name))
        value = builder.broadcast(zero, shape)
        if blocks:
            value = builder.add(Assemble(shape, blocks))
        for w in written:
            if isinstance(w, _Scattered) and w.name == name:
                value = builder.select(w.cells, w.value, value)
        outputs.append(Output("derivative", name, value, tuple((0, n) for n in shape)))
    return outputs


def _lower_derivative(lowering: Lowering, eq: FlattenedEquation) -> Output | _Scattered:
    """One derivative equation: ``D(u)``, ``D(u[i, ...])`` at constant positions,
    or a ``faq`` over the latter."""
    lhs = eq.lhs
    if not isinstance(lhs, ExprNode) or not _derivative_targets(lhs):
        lowering.refuse("its left-hand side is not a derivative")
    # The right-hand side is computed in the precision of the state.
    state = next(iter(_derivative_targets(lhs)), "")
    scope = Scope(element_type=element_type_of(lowering.prepared, state))
    body = lhs
    if is_aggregate_op(lhs.op):
        scope = _output_scope(lowering, lhs, scope)
        body = lhs.expr if isinstance(lhs.expr, ExprNode) else lhs
    target = body.args[0] if body.op == "D" and body.args else None
    if isinstance(target, str) and not scope.symbols:
        shape = lowering.prepared.shapes.get(target, ())
        value = lowering.materialize(lowering.expression(eq.rhs, scope), scope)
        value = _fit_derivative(lowering, target, value, shape)
        return Output("derivative", target, value, tuple((0, n) for n in shape))
    if not isinstance(target, ExprNode) or target.op != "index" or not target.args:
        lowering.refuse("its left-hand side is not a derivative of a state or of its elements")
    name = target.args[0]
    if not isinstance(name, str) or name not in lowering.prepared.state_layout:
        lowering.refuse("its left-hand side is not a derivative of a state")
    value = _cell_values(lowering, name, eq, scope)
    subscripts = [as_affine(lowering.expression(s, scope).value) for s in target.args[1:]]
    return _place(lowering, name, subscripts, value, scope)


def _output_scope(lowering: Lowering, lhs: ExprNode, scope: Scope) -> Scope:
    """``scope`` with the box and symbols of a ``faq`` left-hand side."""
    symbols = {}
    box = []
    for axis, symbol in enumerate(lhs.output_idx or []):
        if not isinstance(symbol, str) or symbol not in (lhs.ranges or {}):
            lowering.refuse("an output axis of its left-hand side has no range")
        found = resolve_range(lowering, (lhs.ranges or {})[symbol])
        if not isinstance(found, SteppedRange):
            lowering.refuse(f"the output axis '{symbol}' ranges over a ragged index set")
        box.append(found.count)
        symbols[symbol] = found.along(axis)
    return replace(scope, box=tuple(box), symbols=symbols)


def _cell_values(lowering: Lowering, name: str, eq: FlattenedEquation, scope: Scope) -> ValueId:
    """The right-hand side over the box of the left-hand side. A ``faq`` has its
    own output axes, which stand for those of the left-hand side in order. So does
    arithmetic on them that reads no symbol of the left-hand side."""
    if isinstance(eq.rhs, ExprNode) and (
        is_aggregate_op(eq.rhs.op)
        or set(scope.symbols).isdisjoint(iter_free_names(eq.rhs, seen=set()))
    ):
        whole = Scope(element_type=scope.element_type)
        value = lowering.materialize(lowering.expression(eq.rhs, whole), whole)
        if not is_aggregate_op(eq.rhs.op) and lowering.builder.shape_of(value) not in (
            (),
            scope.box,
        ):
            _refuse_extents(lowering, name, value, scope.box)
        return _fit_derivative(lowering, name, value, scope.box)
    return lowering.value(eq.rhs, scope)


def _fit_derivative(lowering: Lowering, name: str, value: ValueId, shape: Shape) -> ValueId:
    """``value`` over the cells ``shape`` of the derivative of ``name``. Extents
    that do not align with the cells are ``array_shape_mismatch``, even with as many
    elements as there are cells (esm-spec §4.3.4)."""
    found = lowering.builder.shape_of(value)
    if len(found) == len(shape):
        fits = all(n in (1, m) for n, m in zip(found, shape))
    else:
        fits = found == shape[: len(found)] and prod(found) == prod(shape)
    if not fits and prod(found) != 1:
        _refuse_extents(lowering, name, value, shape)
    return lowering.fit(value, shape)


def _refuse_extents(lowering: Lowering, name: str, value: ValueId, shape: Shape) -> NoReturn:
    raise SimulationError(
        f"array_shape_mismatch: D({name}): the right-hand side has the shape "
        f"{lowering.builder.shape_of(value)} and the cells it is written to have the shape {shape}"
    )


def _place(
    lowering: Lowering, name: str, subscripts: list[Affine | None], value: ValueId, scope: Scope
) -> Output | _Scattered:
    """``value``, over the scope's box, as the box of ``name`` that
    ``subscripts`` address."""
    shape = lowering.prepared.shapes.get(name, ())
    if len(subscripts) != len(shape):
        lowering.refuse(f"'{name}' has {len(shape)} axes and is written at {len(subscripts)}")
    if any(form is not None and [c for _, c in form.terms] not in ([], [1]) for form in subscripts):
        return _scatter(lowering, name, subscripts, value, scope)
    box: list[tuple[int, int]] = []
    source_axes: list[int] = []
    for axis, form in enumerate(subscripts):
        terms = form.terms if form is not None else ()
        if form is None:
            lowering.refuse(f"it writes '{name}' at positions known only at run time")
        start = form.constant - 1
        count = 1
        for term, _ in terms:
            assert isinstance(term, AxisPosition)
            source_axes.append(term.axis)
            count = scope.box[term.axis]
        if start < 0 or start + count > shape[axis]:
            lowering.refuse(f"it writes '{name}' outside axis {axis + 1}")
        box.append((start, start + count))
    if sorted(source_axes) != list(range(len(scope.box))):
        lowering.refuse(f"an axis of its left-hand side does not address '{name}' exactly once")
    if source_axes != sorted(source_axes):
        value = lowering.builder.add(Transpose(value, tuple(source_axes)))
    filled: Box = tuple(box)
    extents = tuple(stop - start for start, stop in filled)
    if lowering.builder.shape_of(value) != extents:
        value = lowering.builder.add(Reshape(value, extents))
    return Output("derivative", name, value, filled)


def _scatter(
    lowering: Lowering, name: str, subscripts: list[Affine | None], value: ValueId, scope: Scope
) -> _Scattered:
    """``value``, over the scope's box, at evenly spaced cells of ``name``: each
    cell of the state reads the position nearest to it, which writes the cell if
    it addresses exactly that one."""
    builder = lowering.builder
    shape = lowering.prepared.shapes[name]
    nearest: dict[int, Affine] = {}
    hits: list[ValueId] = []
    for axis, form in enumerate(subscripts):
        if form is None or len(form.terms) > 1:
            lowering.refuse(f"it writes '{name}' at positions that are not evenly spaced")
        bounds = affine_bounds(form, scope.box)
        if bounds is not None and (bounds[0] < 1 or bounds[1] > shape[axis]):
            lowering.refuse(f"it writes '{name}' outside axis {axis + 1}")
        cell = Affine.of(1, [(AxisPosition(axis), 1)])
        addressed = Affine(form.constant)
        for term, step in form.terms:
            assert isinstance(term, AxisPosition)
            distance = builder.position(shift_affine(cell, -form.constant), shape)
            quotient = builder.binary("divide", distance, builder.constant(float(step)))
            rounded = IntegerValue(builder.add(RoundSubscript(quotient)))
            nearest[term.axis] = Affine.of(1, [(rounded, 1)])
            addressed = Affine.of(form.constant + step, [(rounded, step)])
        hits.append(
            builder.compare(
                "equal",
                builder.position(addressed, shape, "int64"),
                builder.position(cell, shape, "int64"),
            )
        )
    axes = [
        term.axis
        for form in subscripts
        if form
        for term, _ in form.terms
        if isinstance(term, AxisPosition)
    ]
    if sorted(axes) != list(range(len(scope.box))):
        lowering.refuse(f"an axis of its left-hand side does not address '{name}' exactly once")
    forms = tuple(nearest[axis] for axis in range(len(scope.box)))
    inside = builder.unary("not", builder.add(OutsideRange(forms, scope.box, shape)))
    cells = reduce(partial(builder.binary, "and"), hits, inside)
    found = builder.add(Gather(value, forms, tuple("ghost" for _ in forms), shape))
    return _Scattered(name, found, cells)
