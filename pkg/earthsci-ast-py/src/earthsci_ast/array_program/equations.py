"""Lowers a prepared system to one array program."""

from __future__ import annotations

from dataclasses import dataclass
from typing import TYPE_CHECKING

# Imported for the operators they register.
from . import arrays as _arrays  # noqa: F401
from . import reductions as _reductions  # noqa: F401
from ..classification import _derivative_targets
from ..esm_types import ExprNode, is_aggregate_op
from ..simulation_array import rule_label
from .constants import ConstantEvaluator, evaluate_observeds, fixed_observeds
from .expressions import Lowering
from .names import StateLayout, order_live_observeds, state_blocks
from .nodes import (
    Affine,
    ArrayProgram,
    AxisPosition,
    Box,
    InputSignature,
    Output,
    Reshape,
    Transpose,
    ValueId,
)
from .ranges import SteppedRange, resolve_range
from .scope import Scope, as_affine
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
    live, _ = order_live_observeds(prepared, lowering.names, [*roots, *options.observeds])
    fixed = fixed_observeds(lowering)
    evaluate_observeds(lowering, [name for name in live if name in fixed])
    for name in live:
        lowering.variable(name)
    outputs: list[Output] = []
    for eq in equations:
        with lowering.rule_scope(rule_label(eq)):
            outputs.append(_lower_derivative(lowering, eq))
    for name in options.observeds:
        value = lowering.variable(name)
        shape = lowering.builder.shape_of(value)
        outputs.append(Output("observed", name, value, tuple((0, n) for n in shape)))
    program = lowering.builder.finish(
        target,
        InputSignature(
            state=state_blocks(prepared.state_names, prepared.shapes, options.layout),
            parameters=lowering.names.parameters,
            forcing=lowering.names.forcing,
            baked_parameters=tuple(sorted(lowering.baked_parameters)),
        ),
        outputs,
        rules=[*(f"observed {name}" for name in live), *(rule_label(eq) for eq in equations)],
    )
    verify(program)
    return program


def _lower_derivative(lowering: Lowering, eq: FlattenedEquation) -> Output:
    """One derivative equation: ``D(u)``, ``D(u[i, ...])`` at constant positions,
    or a ``faq`` over the latter."""
    lhs = eq.lhs
    if not isinstance(lhs, ExprNode) or not _derivative_targets(lhs):
        lowering.refuse("its left-hand side is not a derivative")
    scope = Scope()
    body = lhs
    if is_aggregate_op(lhs.op):
        scope = _output_scope(lowering, lhs)
        body = lhs.expr if isinstance(lhs.expr, ExprNode) else lhs
    target = body.args[0] if body.op == "D" and body.args else None
    if isinstance(target, str) and not scope.symbols:
        shape = lowering.prepared.shapes.get(target, ())
        value = lowering.materialize(lowering.expression(eq.rhs, scope), scope)
        return Output(
            "derivative", target, lowering.fit(value, shape), tuple((0, n) for n in shape)
        )
    if not isinstance(target, ExprNode) or target.op != "index" or not target.args:
        lowering.refuse("its left-hand side is not a derivative of a state or of its elements")
    name = target.args[0]
    if not isinstance(name, str) or name not in lowering.prepared.state_layout:
        lowering.refuse("its left-hand side is not a derivative of a state")
    value = _cell_values(lowering, eq, scope)
    subscripts = [as_affine(lowering.expression(s, scope).value) for s in target.args[1:]]
    return _place(lowering, name, subscripts, value, scope)


def _output_scope(lowering: Lowering, lhs: ExprNode) -> Scope:
    """The box and symbols of a ``faq`` left-hand side."""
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
    return Scope(tuple(box), symbols)


def _cell_values(lowering: Lowering, eq: FlattenedEquation, scope: Scope) -> ValueId:
    """The right-hand side over the box of the left-hand side. A ``faq`` has its
    own output axes, which stand for those of the left-hand side in order."""
    if isinstance(eq.rhs, ExprNode) and is_aggregate_op(eq.rhs.op):
        whole = Scope()
        value = lowering.materialize(lowering.expression(eq.rhs, whole), whole)
        return lowering.fit(value, scope.box)
    return lowering.value(eq.rhs, scope)


def _place(
    lowering: Lowering, name: str, subscripts: list[Affine | None], value: ValueId, scope: Scope
) -> Output:
    """``value``, over the scope's box, as the box of ``name`` that
    ``subscripts`` address."""
    shape = lowering.prepared.shapes.get(name, ())
    if len(subscripts) != len(shape):
        lowering.refuse(f"'{name}' has {len(shape)} axes and is written at {len(subscripts)}")
    box: list[tuple[int, int]] = []
    source_axes: list[int] = []
    for axis, form in enumerate(subscripts):
        terms = form.terms if form is not None else ()
        if form is None or len(terms) > 1 or any(c != 1 for _, c in terms):
            lowering.refuse(f"it writes '{name}' at positions that are not one block")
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
