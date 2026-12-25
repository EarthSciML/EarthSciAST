"""Lowers expressions to nodes: the dispatcher, names, and scalar operators.

Each operator has one function that lowers it, registered with :func:`lowers`
in this module or in one of the modules that import it. An operator without one
is refused by name, so nothing falls back to another evaluator.
"""

from __future__ import annotations

from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from typing import TYPE_CHECKING, NoReturn

import numpy as np

from ..compiler import CompilerRefusedRuleError
from ..esm_types import Expr, ExprNode
from .builder import Builder
from .names import NameTable, classify_names
from .nodes import (
    Affine,
    ReadForcing,
    ReadParameter,
    ReadState,
    ReadTime,
    Reshape,
    Shape,
    ValueId,
    ValueType,
)
from .result_types import common_shape
from .scope import Lowered, Scope, add_affine, as_affine, scale_affine
from .targets import TargetPlan

if TYPE_CHECKING:
    from ..prepared_system import PreparedSystem
    from .constants import ConstantEvaluator

#: The member of the compiler vocabulary these refusals name.
COMPILER = "jax"

Lowerer = Callable[["Lowering", ExprNode, Scope], Lowered]
LOWERERS: dict[str, Lowerer] = {}


def lowers(*ops: str) -> Callable[[Lowerer], Lowerer]:
    """Register the decorated function as the one that lowers ``ops``."""

    def register(function: Lowerer) -> Lowerer:
        for op in ops:
            if op in LOWERERS:
                raise ValueError(f"two functions lower {op!r}")
            LOWERERS[op] = function
        return function

    return register


class Lowering:
    """The state shared by one lowering run."""

    def __init__(
        self,
        prepared: PreparedSystem,
        target: TargetPlan,
        evaluate: ConstantEvaluator,
        names: NameTable | None = None,
    ) -> None:
        from .constants import ConstantStore

        self.prepared = prepared
        self.names: NameTable = names or classify_names(prepared)
        self.target = target
        self.evaluate = evaluate
        #: The block being built. A loop's lowering works in :meth:`subblock`.
        self.builder = Builder()
        self._outermost = self.builder
        #: The rule being lowered, as refusals name it.
        self.rule = "the document"
        #: Scalar parameters whose value shaped the program.
        self.baked_parameters: set[str] = set()
        #: What was computed while the program was being built.
        self.constants = ConstantStore()
        self._variables: dict[str, ValueId] = {}
        self._open: list[str] = []
        # The key's objects are kept so that their identities stay theirs.
        self._lowered: dict[tuple[int, int], tuple[ExprNode, Scope, Lowered]] = {}

    # -- where lowering is ---------------------------------------------------- #

    @contextmanager
    def rule_scope(self, rule: str) -> Iterator[None]:
        """Name ``rule`` in refusals and checks."""
        previous, self.rule = self.rule, rule
        try:
            yield
        finally:
            self.rule = previous

    @contextmanager
    def subblock(self, own: Sequence[ValueType]) -> Iterator[Builder]:
        """Build a loop body with its own parameters ``own``. Lower its
        expressions under a new scope."""
        outer = self.builder
        with outer.subblock(own) as body:
            self.builder = body
            try:
                yield body
            finally:
                self.builder = outer

    def refuse(self, reason: str) -> NoReturn:
        """Refuse the document with ``compiler_refused_rule``."""
        raise CompilerRefusedRuleError(COMPILER, self.rule, reason)

    # -- expressions ----------------------------------------------------------- #

    def expression(self, e: Expr, scope: Scope) -> Lowered:
        """Lower ``e``, leaving a literal or an index form as it is."""
        if isinstance(e, ExprNode):
            key = (id(e), id(scope))
            if key not in self._lowered:
                lowerer = LOWERERS.get(e.op)
                if lowerer is None:
                    self.refuse(f"the operator '{e.op}' cannot be lowered")
                self._lowered[key] = (e, scope, lowerer(self, e, scope))
            return self._lowered[key][2]
        if isinstance(e, str):
            if e in scope.symbols:
                return Lowered(scope.symbols[e])
            value = self.variable(e)
            return Lowered(value, self._axes(e) if self.builder.shape_of(value) else None)
        if isinstance(e, (bool, int, float)):
            return Lowered(float(e))
        self.refuse(f"an operand of type {type(e).__name__} cannot be lowered")

    def materialize(self, lowered: Lowered, scope: Scope) -> ValueId:
        """The value of ``lowered``, in the shape it has: a literal is rank 0."""
        value = lowered.value
        if isinstance(value, Affine):
            if not value.terms:
                return self.builder.constant(value.constant, scope.element_type)
            return self.builder.position(value, scope.box, scope.element_type)
        if isinstance(value, float):
            return self.builder.constant(value, scope.element_type)
        return value

    def value(self, e: Expr, scope: Scope) -> ValueId:
        """The value of ``e`` at every position of the scope's box."""
        return self.fit(self.materialize(self.expression(e, scope), scope), scope.box)

    def fit(self, value: ValueId, shape: Shape) -> ValueId:
        """``value`` as an array of ``shape``: a rank 0 value repeats, and so does
        an axis of extent 1 of a value with the rank of ``shape``."""
        found = self.builder.shape_of(value)
        if not found:
            return self.builder.broadcast(value, shape)
        if len(found) == len(shape) and all(n in (1, m) for n, m in zip(found, shape)):
            return self.builder.broadcast(value, shape, range(len(shape)))
        self.refuse(f"a value of shape {found} cannot fill an array of shape {shape}")

    def constant_value(self, e: Expr, scope: Scope) -> np.ndarray:
        """The value of ``e`` as an array, now. Refuses an expression that reads
        anything but build-time data."""
        from .constants import evaluate_constant

        return evaluate_constant(self, e, scope)

    # -- names ------------------------------------------------------------------- #

    def _axes(self, name: str) -> tuple[str, ...] | None:
        return self.prepared.var_axes.get(name)

    def variable(self, name: str) -> ValueId:
        """The whole value of a variable: an input, or an observed, which is
        lowered once, outside every loop."""
        entry = self.names.resolve(name)
        if entry is None:
            self.refuse(f"nothing defines the name '{name}'")
        if entry.name not in self._variables:
            outer, self.builder = self.builder, self._outermost
            try:
                self._variables[entry.name] = self._variable(entry.kind, entry.name, entry.slot)
            finally:
                self.builder = outer
        return self._variables[entry.name]

    def _variable(self, kind: str, name: str, slot: int) -> ValueId:
        builder, prepared = self.builder, self.prepared
        if kind == "time":
            return builder.add(ReadTime(), ValueType(()))
        if kind == "parameter":
            return builder.add(ReadParameter(slot))
        if kind == "state":
            return builder.add(ReadState("u", name), ValueType(prepared.shapes.get(name, ())))
        if kind in ("array", "forcing"):
            array = prepared.input_arrays[name]
            if kind == "forcing":
                value = builder.add(ReadForcing(slot), ValueType(np.shape(array)))
            else:
                value = builder.constant(array)
            if np.size(array) == 1 and name not in prepared.axis_valued_input_names:
                # One element without a declared axis is a scalar.
                return builder.add(Reshape(value, ())) if np.shape(array) else value
            return value
        if name in self.constants.observeds:
            held = self.constants.observeds[name]
            self.target.computed(name, held.shape)
            return builder.constant(held)
        return self._observed(kind, name)

    def _observed(self, kind: str, name: str) -> ValueId:
        if name in self._open:
            self.refuse(f"'{name}' is defined in terms of itself")
        definition = self.names.definitions[name]
        self._open.append(name)
        try:
            with self.rule_scope(f"observed {name}"):
                if kind == "recurrence":
                    from .recurrences import lower_recurrence

                    return lower_recurrence(self, name, definition)
                scope = Scope()
                value = self.materialize(self.expression(definition, scope), scope)
                shape = self.prepared.shapes.get(name, ())
                return self.fit(value, shape) if shape else value
        finally:
            self._open.pop()


# --------------------------------------------------------------------------- #
# Scalar operators
# --------------------------------------------------------------------------- #

_CHAINS: Mapping[str, str] = {"+": "add", "-": "subtract", "*": "multiply"}


def _apply(lowering: Lowering, op: str, operands: Sequence[Lowered], scope: Scope) -> Lowered:
    """One elementwise operation on one or two operands."""
    builder = lowering.builder
    values = [lowering.materialize(x, scope) for x in operands]
    if common_shape(builder.shape_of(v) for v in values) is None:
        shapes = " and ".join(str(builder.shape_of(v)) for v in values)
        lowering.refuse(f"operands of shapes {shapes} cannot be combined element by element")
    values = [builder.convert(v, scope.element_type) for v in values]
    if len(values) == 1:
        result = builder.unary(op, values[0])
    else:
        result = builder.binary(op, values[0], values[1], scope.element_type)
    return Lowered(result, next((x.axes for x in operands if x.axes), None))


def _fold_literals(op: str, a: float, b: float, scope: Scope) -> float:
    kind = np.dtype(scope.element_type).type
    x, y = kind(a), kind(b)
    with np.errstate(all="ignore"):
        return float(x + y if op == "add" else x - y if op == "subtract" else x * y)


def _index_arithmetic(op: str, a: Lowered, b: Lowered) -> Affine | None:
    """The result as an index form, when both operands are index forms or literal
    integers and a product has a nonzero constant factor."""
    x, y = as_affine(a.value), as_affine(b.value)
    if x is None or y is None:
        return None
    if op == "add":
        return add_affine(x, y)
    if op == "subtract":
        return add_affine(x, scale_affine(y, -1))
    if not x.terms and x.constant:
        return scale_affine(y, x.constant)
    if not y.terms and y.constant:
        return scale_affine(x, y.constant)
    return None


@lowers("+", "-", "*")
def _lower_chain(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """A left fold in the order of the operands. Only a leading run of literals
    is folded here, so the rounding is that of the expression as written."""
    if not e.args:
        lowering.refuse(f"the operator '{e.op}' has no operands")
    op = _CHAINS[e.op]
    result = lowering.expression(e.args[0], scope)
    if len(e.args) == 1:
        return _negate(lowering, result, scope) if e.op == "-" else result
    for arg in e.args[1:]:
        operand = lowering.expression(arg, scope)
        if isinstance(result.value, float) and isinstance(operand.value, float):
            result = Lowered(_fold_literals(op, result.value, operand.value, scope))
            continue
        form = _index_arithmetic(op, result, operand)
        result = Lowered(form) if form else _apply(lowering, op, (result, operand), scope)
    return result


def _negate(lowering: Lowering, x: Lowered, scope: Scope) -> Lowered:
    if isinstance(x.value, float):
        return Lowered(-x.value)
    if isinstance(x.value, Affine):
        return Lowered(scale_affine(x.value, -1))
    return _apply(lowering, "negate", (x,), scope)


#: The operators that are one node.
_ELEMENTWISE: Mapping[str, tuple[str, int]] = {
    "/": ("divide", 2),
    "atan2": ("atan2", 2),
    "sqrt": ("sqrt", 1),
    "neg": ("negate", 1),
}


@lowers(*_ELEMENTWISE)
def _lower_elementwise(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    op, arity = _ELEMENTWISE[e.op]
    if len(e.args) != arity:
        lowering.refuse(f"the operator '{e.op}' takes {arity} operand(s), not {len(e.args)}")
    return _apply(lowering, op, [lowering.expression(a, scope) for a in e.args], scope)
