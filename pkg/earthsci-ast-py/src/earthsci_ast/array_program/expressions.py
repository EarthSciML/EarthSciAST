"""Lowers expressions to nodes: the dispatcher, names, and scalar operators.

Each operator has one function that lowers it, registered with :func:`lowers`
in this module or in one of the modules that import it. An operator without one
is refused by name, so nothing falls back to another evaluator.
"""

from __future__ import annotations

from collections.abc import Callable, Hashable, Iterable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import dataclass, replace
from functools import partial, reduce
from math import prod
from typing import TYPE_CHECKING, NoReturn

import numpy as np

from .. import op_registry
from ..compiler import CompilerRefusedRuleError
from ..errors import SimulationError
from ..esm_types import Expr, ExprNode
from ..expr_walk import iter_children, iter_free_names
from ..precision import FLOAT32_EXACT_INTEGERS, PREDICATES, PrecisionRules
from .builder import Builder
from .names import NameTable, as_element_type, classify_names, element_type_of
from .nodes import (
    Affine,
    AxisPosition,
    Fold,
    InputSignature,
    IntegerValue,
    ReadForcing,
    ReadParameter,
    ReadState,
    ReadTime,
    Reshape,
    RoundSubscript,
    Shape,
    StateBlock,
    ValueId,
    ValueType,
)
from .result_types import FLOAT_TYPES
from .scope import Lowered, Scope, add_affine, affine_bounds, as_affine, scale_affine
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


class ObservedExtentsError(SimulationError):
    """``array_shape_mismatch``: the value of an observed has other extents than its
    declaration. A document whose equations read no such observed still runs."""

    def __init__(self, observed: str, why: str) -> None:
        super().__init__(f"array_shape_mismatch: observed '{observed}': {why}")
        self.observed = observed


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
        self.precisions = PrecisionRules(prepared.element_types)
        self.target = target
        self.evaluate = evaluate
        #: The block being built. A loop's lowering works in :meth:`subblock`.
        self.builder = Builder()
        self._outermost = self.builder
        #: The rule being lowered, as refusals name it.
        self.rule = "the document"
        #: Scalar parameters whose value shaped the program.
        self.baked_parameters: set[str] = set()
        #: The same for array parameters.
        self.baked_forcing: set[str] = set()
        #: What was computed while the program was being built.
        self.constants = ConstantStore()
        self._variables: dict[str, ValueId] = {}
        self._open: list[str] = []
        # The key's objects are kept so that their identities stay theirs.
        self._lowered: dict[tuple[int, int], tuple[ExprNode, Scope, Lowered]] = {}
        self._scopes: dict[Hashable, tuple[Scope, Scope]] = {}
        self._free: dict[int, tuple[ExprNode, frozenset[str]]] = {}
        self._faulting: dict[int, tuple[ExprNode, bool]] = {}

    def signature(
        self,
        state: tuple[StateBlock, ...],
        unknowns: tuple[StateBlock, ...] = (),
        step_size: bool = False,
    ) -> InputSignature:
        """The inputs of the program, once everything has been lowered."""
        return InputSignature(
            state=state,
            unknowns=unknowns,
            parameters=self.names.parameters,
            forcing=self.names.forcing,
            step_size=step_size,
            baked_parameters=tuple(sorted(self.baked_parameters)),
            baked_forcing=tuple(sorted(self.baked_forcing)),
        )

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
            # An expression that is written out twice is lowered once.
            e = self.prepared.expressions.of(e)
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
            if scope.per_cell and self.builder.shape_of(value):
                self.refuse(f"the array '{e}' is read whole where one number is needed")
            return Lowered(value)
        if isinstance(e, (bool, int, float)):
            return Lowered(float(e))
        self.refuse(f"an operand of type {type(e).__name__} cannot be lowered")

    def _raw(self, lowered: Lowered, scope: Scope) -> ValueId:
        value = lowered.value
        if isinstance(value, Affine):
            if not value.terms:
                return self.builder.constant(value.constant, scope.element_type)
            return self.builder.position(value, scope.box, scope.element_type)
        if isinstance(value, float):
            return self.builder.constant(value, scope.element_type)
        return value

    def materialize(self, lowered: Lowered, scope: Scope) -> ValueId:
        """The number ``lowered`` is, in the shape it has: a literal is rank 0, and
        a truth value is 1 or 0."""
        return self.builder.convert(self._raw(lowered, scope), scope.element_type)

    def truth(self, lowered: Lowered, scope: Scope) -> ValueId:
        """Whether ``lowered`` is not zero, as a bool value. NaN is true."""
        return self.builder.convert(self._raw(lowered, scope), "bool")

    def value(self, e: Expr, scope: Scope) -> ValueId:
        """The value of ``e`` at every position of the scope's box."""
        return self.fit(self.materialize(self.expression(e, scope), scope), scope.box)

    def fit(self, value: ValueId, shape: Shape) -> ValueId:
        """``value`` as an array of ``shape``: one element repeats, so does an axis
        of extent 1 of a value with the rank of ``shape``, and any other value
        with as many elements gives them in row-major order."""
        builder = self.builder
        found = builder.shape_of(value)
        if found == shape:
            return value
        if len(found) == len(shape) and all(n in (1, m) for n, m in zip(found, shape)):
            return builder.broadcast(value, shape, range(len(shape)))
        if prod(found) == 1:
            return builder.broadcast(builder.reshape(value, ()), shape)
        if prod(found) == prod(shape):
            return builder.reshape(value, shape)
        self.refuse(f"a value of shape {found} cannot fill an array of shape {shape}")

    def subscript(self, e: Expr, scope: Scope) -> Affine:
        """``e`` as a one-based subscript. One that is computed at run time is
        rounded to an integer, half away from zero."""
        lowered = self.expression(e, scope)
        form = as_affine(lowered.value)
        if form is None:
            value = self._raw(lowered, scope)
            if self.builder.type_of(value).element_type not in FLOAT_TYPES:
                value = self.materialize(lowered, scope)
            position = self.builder.add(RoundSubscript(value))
            form = Affine.of(1, [(IntegerValue(position), 1)])
        return form

    # -- scopes made from a scope ------------------------------------------------ #
    #
    # Lowering remembers its results by the identity of the scope, so the same
    # request gives the same scope back.

    def _derived(self, scope: Scope, kind: Hashable, make: Callable[[], Scope]) -> Scope:
        key = (id(scope), self.builder, kind)
        if key not in self._scopes:
            self._scopes[key] = (scope, make())
        return self._scopes[key][1]

    def guarded(self, scope: Scope, condition: ValueId) -> Scope:
        """``scope`` where the bool value ``condition`` holds as well."""

        def make() -> Scope:
            guard = scope.guard
            if guard is not None:
                guard = self.builder.binary("and", guard, condition)
            return replace(scope, guard=condition if guard is None else guard)

        return self._derived(scope, ("guarded", condition), make)

    def operand_scope(self, e: ExprNode, scope: Scope) -> Scope:
        """The scope of the operands of ``e``. Those of a comparison or a logical
        operator have a precision of their own, because its result is exact in any."""
        found = self.precisions.of_operands(e) if e.op in PREDICATES else None
        if found is None:
            return scope
        element_type = as_element_type(found)
        if element_type == scope.element_type:
            return scope
        return self._derived(
            scope,
            ("precision", element_type),
            lambda: replace(scope, element_type=element_type),
        )

    def whole_scope(self, scope: Scope) -> Scope:
        """The scope of a whole array that ``scope`` reads and that does not vary
        with its cells. The array is read if any cell is."""

        def make() -> Scope:
            guard = scope.guard
            if guard is not None and self.builder.shape_of(guard):
                flat = self.builder.reshape(guard, (prod(self.builder.shape_of(guard)),))
                guard = self.builder.add(Fold("or", flat, self.builder.constant(False, "bool")))
            return replace(scope, box=(), symbols={}, guard=guard)

        return self._derived(scope, "whole", make) if scope.per_cell else scope

    def nested_scope(self, scope: Scope, lead: Shape) -> Scope:
        """``scope`` with new axes of extents ``lead`` in front of its own."""

        def make() -> Scope:
            box = (*lead, *scope.box)
            own = range(len(lead), len(box))

            def spread(value: ValueId) -> ValueId:
                if not self.builder.shape_of(value):
                    return value
                return self.builder.broadcast(value, box, own)

            def move(form: Affine) -> Affine:
                return Affine.of(
                    form.constant,
                    (
                        (AxisPosition(t.axis + len(lead)), c)
                        if isinstance(t, AxisPosition)
                        else (IntegerValue(spread(t.value)), c)
                        for t, c in form.terms
                    ),
                )

            return replace(
                scope,
                box=box,
                symbols={name: move(form) for name, form in scope.symbols.items()},
                guard=None if scope.guard is None else spread(scope.guard),
            )

        return self._derived(scope, ("nested", lead), make)

    # -- questions about an expression ------------------------------------------- #

    def varies(self, e: Expr, scope: Scope) -> bool:
        """Whether ``e`` reads an index symbol of ``scope``."""
        if not isinstance(e, ExprNode):
            return e in scope.symbols
        if id(e) not in self._free:
            self._free[id(e)] = (e, frozenset(iter_free_names(e, seen=set())))
        return not self._free[id(e)][1].isdisjoint(scope.symbols)

    def may_fault(self, e: Expr) -> bool:
        """Whether ``e`` holds a read that fails outside its array, so that it
        matters whether the read happens."""
        if not isinstance(e, ExprNode):
            return False
        if id(e) not in self._faulting:
            self._faulting[id(e)] = (e, self._reads_fixed_array(e))
        return self._faulting[id(e)][1]

    def _reads_fixed_array(self, e: ExprNode) -> bool:
        base = e.args[0] if e.op == "index" and e.args else None
        if isinstance(base, ExprNode) and base.op == "const":
            return True
        entry = self.names.resolve(base) if isinstance(base, str) else None
        if entry is not None:
            definition = self.names.definitions.get(entry.name)
            if entry.kind in ("array", "array_parameter", "recurrence") or (
                isinstance(definition, ExprNode) and definition.op == "const"
            ):
                return True
        return any(self.may_fault(child) for child in iter_children(e))

    # -- names ------------------------------------------------------------------- #

    def variable(self, name: str) -> ValueId:
        """The whole value of a variable: an input, or an observed, which is
        lowered once, outside every loop."""
        entry = self.names.resolve(name)
        if entry is None:
            self.refuse(f"nothing defines the name '{name}'")
        if entry.name not in self._variables:
            outer, self.builder = self.builder, self._outermost
            try:
                value = self._variable(entry.kind, entry.name, entry.slot)
                if entry.kind != "time":
                    # A variable is stored in the precision it is declared in.
                    element_type = element_type_of(self.prepared, entry.name)
                    value = self.builder.convert(value, element_type)
                self._variables[entry.name] = value
            finally:
                self.builder = outer
        return self._variables[entry.name]

    def _variable(self, kind: str, name: str, slot: int) -> ValueId:
        builder, prepared = self.builder, self.prepared
        if kind == "time":
            return builder.add(ReadTime(), ValueType(()))
        element_type = element_type_of(prepared, name)
        if kind == "parameter":
            return builder.add(ReadParameter(slot), ValueType((), element_type))
        if kind == "state":
            shape = prepared.shapes.get(name, ())
            return builder.add(ReadState("u", name), ValueType(shape, element_type))
        if kind in ("array", "array_parameter", "forcing"):
            array = prepared.input_arrays[name]
            if kind == "array":
                value = builder.constant(array, element_type)
            else:
                of_slot = ValueType(np.shape(array), element_type)
                value = builder.add(ReadForcing(slot), of_slot)
            if np.size(array) == 1 and name not in prepared.axis_valued_input_names:
                # One element without a declared axis is a scalar.
                return builder.add(Reshape(value, ())) if np.shape(array) else value
            return value
        if name in self.constants.observeds:
            held = self.constants.observeds[name]
            self.target.computed(name, held.shape)
            return builder.constant(held, element_type)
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

                    value = lower_recurrence(self, name, definition)
                else:
                    scope = Scope(element_type=element_type_of(self.prepared, name))
                    value = self.materialize(self.expression(definition, scope), scope)
                    value = self._fill(name, definition, value)
                self.target.computed(name, self.builder.shape_of(value))
                return value
        finally:
            self._open.pop()

    def _fill(self, name: str, definition: Expr, value: ValueId) -> ValueId:
        """``value`` in the shape of the observed ``name``. An observed without a
        declared shape keeps the extents of its value, although a read past its
        end made the inferred ones larger: that read is of the zero outside."""
        shape = self.prepared.shapes.get(name, ())
        found = self.builder.shape_of(value)
        if not shape or found == shape:
            return value
        if isinstance(definition, ExprNode) and definition.op == "faq":
            slots = definition.output_idx or []
            if len(slots) == len(shape) and len(found) == sum(slot != 1 for slot in slots):
                extents = iter(found)
                found = tuple(1 if slot == 1 else next(extents) for slot in slots)
                value = self.builder.reshape(value, found)
        if not found or (
            len(found) == len(shape) and all(n in (1, m) for n, m in zip(found, shape))
        ):
            return self.fit(value, shape)
        flat = self.prepared.flat
        variable = flat.observed_variables.get(name) or flat.state_variables.get(name)
        if variable is not None and variable.shape:
            why = f"its value has the shape {found} and it is declared with {shape}"
            # As many elements in another number of axes is a form this compiler
            # does not fill; any other difference is a fault of the document.
            if len(found) != len(shape) and prod(found) == prod(shape):
                self.refuse(why)
            raise ObservedExtentsError(name, why)
        return value


# --------------------------------------------------------------------------- #
# Scalar operators
# --------------------------------------------------------------------------- #


@dataclass(frozen=True)
class Operand:
    """An operand that is lowered under a scope the operator chooses."""

    lower: Callable[[Scope], Lowered]
    #: Whether it holds a read that can fail (:meth:`Lowering.may_fault`).
    may_fault: bool = False


Rule = Callable[[Lowering, Sequence[Operand], Scope], Lowered]


def _together(lowering: Lowering, values: Sequence[ValueId]) -> list[ValueId]:
    """``values`` in one shape, rank 0 ones apart: an axis of extent 1 repeats."""
    builder = lowering.builder
    shapes = {builder.shape_of(v) for v in values} - {()}
    if len(shapes) <= 1:
        return list(values)
    shape = join_shapes(shapes)
    if shape is None:
        shown = " and ".join(str(builder.shape_of(v)) for v in values)
        lowering.refuse(f"operands of shapes {shown} cannot be combined element by element")
    return [lowering.fit(v, shape) if builder.shape_of(v) else v for v in values]


def join_shapes(shapes: Iterable[Shape]) -> Shape | None:
    """The shape of an elementwise result. Ranks other than 0 must be equal, and
    extents equal or 1. ``None`` when the shapes do not go together."""
    result: Shape = ()
    for shape in shapes:
        if not shape or not result:
            result = result or shape
        elif len(shape) != len(result) or any(
            n != m and 1 not in (n, m) for n, m in zip(shape, result)
        ):
            return None
        else:
            result = tuple(m if n == 1 else n for n, m in zip(shape, result))
    return result


def _apply(lowering: Lowering, op: str, operands: Sequence[Lowered], scope: Scope) -> Lowered:
    """One elementwise operation on one or two operands."""
    builder = lowering.builder
    values = _together(lowering, [lowering.materialize(x, scope) for x in operands])
    if len(values) == 1:
        return Lowered(builder.unary(op, values[0]))
    return Lowered(builder.binary(op, values[0], values[1], scope.element_type))


def _fold_literals(op: str, a: float, b: float, scope: Scope) -> float:
    kind = np.dtype(scope.element_type).type
    x, y = kind(a), kind(b)
    with np.errstate(all="ignore"):
        return float(x + y if op == "add" else x - y if op == "subtract" else x * y)


def _scale(form: Affine, factor: int, scope: Scope) -> Affine | None:
    """``factor * form``, unless that is a negative zero somewhere, which an
    index form cannot hold."""
    if factor < 0:
        bounds = affine_bounds(form, scope.box)
        if bounds is None or bounds[0] <= 0 <= bounds[1]:
            return None
    return scale_affine(form, factor)


def _index_arithmetic(op: str, a: Lowered, b: Lowered, scope: Scope) -> Affine | None:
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
        return _scale(y, x.constant, scope)
    if not y.terms and y.constant:
        return _scale(x, y.constant, scope)
    return None


def _are_exact(forms: Iterable[Affine | None], scope: Scope) -> bool:
    """Whether the scope's precision holds every value ``forms`` are known to take."""
    if scope.element_type != "float32":
        return True
    bounds = (affine_bounds(form, scope.box) for form in forms if form is not None)
    return all(b is None or max(map(abs, b)) <= FLOAT32_EXACT_INTEGERS for b in bounds)


def _chain(op: str, lowering: Lowering, operands: Sequence[Operand], scope: Scope) -> Lowered:
    """A left fold in the order of the operands. Only a leading run of literals
    is folded here, so the rounding is that of the expression as written."""

    def step(result: Lowered, operand: Operand) -> Lowered:
        x = operand.lower(scope)
        if isinstance(result.value, float) and isinstance(x.value, float):
            return Lowered(_fold_literals(op, result.value, x.value, scope))
        form = _index_arithmetic(op, result, x, scope)
        parts = (as_affine(result.value), as_affine(x.value), form)
        if form is None or not _are_exact(parts, scope):
            return _apply(lowering, op, (result, x), scope)
        return Lowered(form)

    return reduce(step, operands[1:], operands[0].lower(scope))


def _negate(lowering: Lowering, operands: Sequence[Operand], scope: Scope) -> Lowered:
    x = operands[0].lower(scope)
    if isinstance(x.value, float):
        return Lowered(-x.value)
    form = _scale(x.value, -1, scope) if isinstance(x.value, Affine) else None
    return _apply(lowering, "negate", (x,), scope) if form is None else Lowered(form)


def _minus(lowering: Lowering, operands: Sequence[Operand], scope: Scope) -> Lowered:
    if len(operands) == 1:
        return _negate(lowering, operands, scope)
    return _chain("subtract", lowering, operands, scope)


def _elementwise(op: str, lowering: Lowering, operands: Sequence[Operand], scope: Scope) -> Lowered:
    """One node of one or two operands, or a left chain of nodes of two."""
    values = [operand.lower(scope) for operand in operands]
    if len(values) == 1:
        return _apply(lowering, op, values, scope)
    return reduce(lambda x, y: _apply(lowering, op, (x, y), scope), values)


def _comparison(op: str, lowering: Lowering, operands: Sequence[Operand], scope: Scope) -> Lowered:
    values = [lowering.materialize(operand.lower(scope), scope) for operand in operands]
    return Lowered(lowering.builder.compare(op, *_together(lowering, values)))


def _logical(op: str, lowering: Lowering, operands: Sequence[Operand], scope: Scope) -> Lowered:
    values = [lowering.truth(operand.lower(scope), scope) for operand in operands]
    if op == "not":
        return Lowered(lowering.builder.unary(op, values[0]))
    return Lowered(reduce(partial(lowering.builder.binary, op), _together(lowering, values)))


def _ifelse(lowering: Lowering, operands: Sequence[Operand], scope: Scope) -> Lowered:
    """Both arms are computed, and a read that can fail counts only where its arm
    is taken."""
    builder = lowering.builder
    condition = lowering.truth(operands[0].lower(scope), scope)

    def arm(operand: Operand, taken: Callable[[], ValueId]) -> ValueId:
        within = lowering.guarded(scope, taken()) if operand.may_fault else scope
        return lowering.materialize(operand.lower(within), scope)

    arms = (
        arm(operands[1], lambda: condition),
        arm(operands[2], lambda: builder.unary("not", condition)),
    )
    condition, *values = _together(lowering, [condition, *arms])
    return Lowered(builder.select(condition, *values))


#: How each scalar operator is lowered from its operands.
_RULES: Mapping[str, Rule] = {
    "+": partial(_chain, "add"),
    "*": partial(_chain, "multiply"),
    "-": _minus,
    "neg": _negate,
    "/": partial(_elementwise, "divide"),
    "^": partial(_elementwise, "power"),
    "atan2": partial(_elementwise, "atan2"),
    "min": partial(_elementwise, "minimum"),
    "max": partial(_elementwise, "maximum"),
    **{op: partial(_elementwise, op) for op in op_registry.unary_elementary()},
    ">": partial(_comparison, "greater"),
    "<": partial(_comparison, "less"),
    ">=": partial(_comparison, "greater_equal"),
    "<=": partial(_comparison, "less_equal"),
    "==": partial(_comparison, "equal"),
    "!=": partial(_comparison, "not_equal"),
    "and": partial(_logical, "and"),
    "or": partial(_logical, "or"),
    "not": partial(_logical, "not"),
    "ifelse": _ifelse,
}

#: Every spelling of a scalar operator that an evaluator knows. ``=`` is the
#: equation sign, which is not evaluated.
SCALAR_OPS = frozenset(op for op in op_registry.scalar_fn_names() if op != "=")


def apply_scalar(lowering: Lowering, op: str, operands: Sequence[Operand], scope: Scope) -> Lowered:
    """The scalar operator ``op``, applied element by element."""
    low, high = op_registry.effective_arity_bounds(op) or (0, None)
    if len(operands) < low or (high is not None and len(operands) > high):
        lowering.refuse(f"the operator '{op}' cannot take {len(operands)} operand(s)")
    return _RULES[op_registry.resolve_alias(op)](lowering, operands, scope)


@lowers(*SCALAR_OPS)
def _lower_scalar(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    if e.op == "ifelse":
        from .arrays import lower_by_cell

        by_cell = lower_by_cell(lowering, e, scope)
        if by_cell is not None:
            return by_cell
    operands = [
        Operand(partial(lowering.expression, arg), lowering.may_fault(arg)) for arg in e.args
    ]
    return apply_scalar(lowering, e.op, operands, lowering.operand_scope(e, scope))


@lowers("true", "false")
def _lower_boolean(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    return Lowered(1.0 if e.op == "true" else 0.0)


@lowers("Pre")
def _lower_pre(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """The value before an event: outside one, the value itself."""
    if len(e.args) != 1:
        lowering.refuse("the operator 'Pre' takes one operand")
    return lowering.expression(e.args[0], scope)
