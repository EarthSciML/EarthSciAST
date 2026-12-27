"""Lowers expressions of a document on their own, as the outputs of a kernel.

A kernel reads what the right-hand side reads, with two differences: the states
that a caller solves for itself are a vector of their own, and chosen scalar
parameters read the step size.
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING

from ..esm_types import Expr
from ..index_alignment import align_expression, axis_sizes
from ..simulation_array import rule_label
from .constants import ConstantEvaluator, begin_observeds
from .equations import lower_derivatives
from .expressions import Lowering
from .names import as_element_type, blocks_of, element_type_of
from .nodes import (
    ArrayProgram,
    Assemble,
    ElementType,
    Output,
    ReadState,
    ReadStepSize,
    Shape,
    ValueId,
    ValueType,
)
from .scope import Scope
from .targets import WholeDomain, plan_target
from .verify import verify

if TYPE_CHECKING:
    from ..prepared_system import PreparedSystem


@dataclass(frozen=True)
class KernelExpression:
    """One output: an expression over flattened names."""

    #: What the program calls the output. No other output has the same name.
    name: str
    #: What a refusal calls it.
    label: str
    value: Expr
    #: The index sets of its axes. An array that ``value`` reads whole is aligned
    #: with them by name.
    axes: tuple[str, ...] = ()
    #: The extents the value fills; ``None`` for its own.
    shape: Shape | None = None
    #: The precision it is computed in when nothing it reads has one.
    element_type: ElementType = "float64"


@dataclass(frozen=True)
class KernelInputs:
    """How the inputs of a kernel differ from those of the right-hand side."""

    #: The states that are read from ``z`` and not from ``u``.
    unknowns: frozenset[str] = frozenset()
    #: The scalar parameters that read the step size.
    step_sizes: frozenset[str] = frozenset()


class _KernelLowering(Lowering):
    def __init__(
        self, prepared: PreparedSystem, inputs: KernelInputs, evaluate: ConstantEvaluator
    ) -> None:
        super().__init__(prepared, plan_target(WholeDomain(), prepared), evaluate)
        self._inputs = inputs
        names = prepared.state_names
        #: The blocks of ``u`` and of ``z``.
        self.state = blocks_of(prepared, [n for n in names if n not in inputs.unknowns], "public")
        self.unknowns = blocks_of(prepared, [n for n in names if n in inputs.unknowns], "public")

    def _variable(self, kind: str, name: str, slot: int) -> ValueId:
        if name in self._inputs.step_sizes:
            return self.builder.add(ReadStepSize())
        if kind == "state" and name in self._inputs.unknowns:
            shape = self.prepared.shapes.get(name, ())
            element_type = element_type_of(self.prepared, name)
            return self.builder.add(ReadState("z", name), ValueType(shape, element_type))
        return super()._variable(kind, name, slot)

    def finish(self, values: Sequence[tuple[str, ValueId]], rules: Sequence[str]) -> ArrayProgram:
        """The program that returns ``values``. Refuses one whose form depends on
        the step size."""
        for name in sorted(self._inputs.step_sizes & self.baked_parameters):
            self.refuse(
                f"a table made at construction depends on '{name}', which reads the step size"
            )
        builder = self.builder
        program = builder.finish(
            WholeDomain(),
            self.signature(self.state, self.unknowns, step_size=True),
            [
                Output("kernel", name, value, tuple((0, n) for n in builder.shape_of(value)))
                for name, value in values
            ],
            rules=rules,
        )
        verify(program)
        return program


def lower_kernel(
    prepared: PreparedSystem,
    outputs: Sequence[KernelExpression],
    inputs: KernelInputs,
    evaluate: ConstantEvaluator,
) -> ArrayProgram:
    """The program that computes ``outputs``, in order."""
    lowering = _KernelLowering(prepared, inputs, evaluate)
    sizes = axis_sizes(prepared.flat.index_sets or {})
    expressions = [
        align_expression(o.value, o.axes, prepared.var_axes, sizes) if o.axes else o.value
        for o in outputs
    ]
    live = begin_observeds(lowering, expressions)
    values = []
    for output, expression in zip(outputs, expressions):
        found = lowering.precisions.of(expression)
        element_type = output.element_type if found is None else as_element_type(found)
        scope = Scope(element_type=element_type)
        with lowering.rule_scope(output.label):
            value = lowering.materialize(lowering.expression(expression, scope), scope)
            if output.shape is not None:
                value = lowering.fit(value, output.shape)
        values.append((output.name, value))
    rules = [*(f"observed {name}" for name in live), *(output.label for output in outputs)]
    return lowering.finish(values, rules)


def lower_derivative_kernel(
    prepared: PreparedSystem, inputs: KernelInputs, evaluate: ConstantEvaluator
) -> ArrayProgram:
    """The program of the derivative of every state in ``u``, one output for each
    in the order of their blocks. It is zero where no equation gives it."""
    lowering = _KernelLowering(prepared, inputs, evaluate)
    equations = prepared.driver_equations
    live = begin_observeds(lowering, [e for eq in equations for e in (eq.lhs, eq.rhs)])
    written = lower_derivatives(lowering, equations)
    values = []
    for block in lowering.state:
        pieces = tuple((o.box, o.value) for o in written if o.name == block.name)
        whole = tuple((0, extent) for extent in block.shape)
        if pieces and pieces[-1][0] == whole:
            value = pieces[-1][1]
        elif pieces:
            value = lowering.builder.add(Assemble(block.shape, pieces))
        else:
            zero = lowering.builder.constant(0.0, block.element_type)
            value = lowering.builder.broadcast(zero, block.shape)
        values.append((block.name, value))
    rules = [*(f"observed {name}" for name in live), *(rule_label(eq) for eq in equations)]
    return lowering.finish(values, rules)
