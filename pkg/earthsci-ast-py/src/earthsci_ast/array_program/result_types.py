"""The type of each node's value, from the types of its operands.

The builder uses this to type what it adds, and the verifier to check a
finished program, so the rules are written once.
"""

from __future__ import annotations

from collections.abc import Callable, Iterable, Sequence
from math import prod
from typing import Any

from .nodes import (
    Affine,
    Assemble,
    Binary,
    Block,
    Broadcast,
    Cadence,
    Call,
    Compare,
    Concatenate,
    Convert,
    ElementType,
    Fold,
    Gather,
    IntegerValue,
    Node,
    OutsideRange,
    PositionValue,
    ProgramError,
    ReadForcing,
    ReadLaneCoordinate,
    ReadOrigin,
    ReadParameter,
    ReadState,
    ReadStepSize,
    ReadTime,
    Reshape,
    RoundSubscript,
    Scan,
    ScatterFold,
    Select,
    Shape,
    Sweep,
    Transpose,
    Unary,
    ValueId,
    ValueType,
    WriteBlock,
    operands,
)

FLOAT_TYPES = ("float64", "float32")

#: Functions of one operand that need a float.
FLOAT_FUNCTIONS = frozenset(
    "exp log log10 sqrt sin cos tan asin acos atan sinh cosh tanh asinh acosh atanh "
    "gamma loggamma erf erfc floor ceil".split()
)
UNARY_OPS = FLOAT_FUNCTIONS | {"negate", "abs", "sign", "not"}
BOOLEAN_OPS = frozenset({"and", "or"})
FLOAT_BINARY_OPS = frozenset({"divide", "power", "atan2"})
BINARY_OPS = FLOAT_BINARY_OPS | BOOLEAN_OPS | {"add", "subtract", "multiply", "minimum", "maximum"}
COMPARE_OPS = frozenset({"less", "less_equal", "greater", "greater_equal", "equal", "not_equal"})
FOLD_OPS = BOOLEAN_OPS | {"add", "multiply", "minimum", "maximum"}

TypeOf = Callable[[ValueId], ValueType]

_LEAF_CADENCE: dict[type[Node], Cadence] = {
    ReadParameter: Cadence.PARAMETER,
    ReadForcing: Cadence.FORCING,
    ReadState: Cadence.CONTINUOUS,
    ReadTime: Cadence.CONTINUOUS,
    ReadStepSize: Cadence.CONTINUOUS,
    ReadOrigin: Cadence.CONTINUOUS,
    ReadLaneCoordinate: Cadence.CONTINUOUS,
}


def _require(condition: bool, node: Node, problem: str) -> None:
    if not condition:
        raise ProgramError(f"{problem}: {node}")


def _block_cadence(block: Block, functions: Sequence[Block]) -> Cadence:
    """The latest cadence of what a block reads other than its parameters."""
    return max((_own_cadence(node, functions) for node in block.nodes), default=Cadence.CONSTANT)


def _own_cadence(node: Node, functions: Sequence[Block]) -> Cadence:
    if isinstance(node, Sweep):
        return _block_cadence(node.body, functions)
    if isinstance(node, Call):
        return _block_cadence(functions[node.function], functions)
    return _LEAF_CADENCE.get(type(node), Cadence.CONSTANT)


def cadence_of(node: Node, type_of: TypeOf, functions: Sequence[Block] = ()) -> Cadence:
    """When the value of ``node`` can change."""
    return max([_own_cadence(node, functions), *(type_of(v).cadence for v in operands(node))])


def common_shape(shapes: Iterable[Shape]) -> Shape | None:
    """The shape of an elementwise result: the one shape of the operands that
    are not rank 0, or ``None`` when they differ."""
    found = {shape for shape in shapes if shape}
    if len(found) > 1:
        return None
    return found.pop() if found else ()


def _elementwise(node: Node, *types: ValueType) -> Shape:
    shape = common_shape(t.shape for t in types)
    if shape is None:
        raise ProgramError(f"operand shapes {[t.shape for t in types]} differ: {node}")
    return shape


def _unary(node: Unary, type_of: TypeOf) -> ValueType:
    x = type_of(node.x)
    _require(node.op in UNARY_OPS, node, "unknown operation")
    _require((node.op == "not") == (x.element_type == "bool"), node, "wrong operand type")
    if node.op in FLOAT_FUNCTIONS:
        _require(x.element_type in FLOAT_TYPES, node, "operand is not a float")
    return ValueType(x.shape, x.element_type)


def _binary(node: Binary, type_of: TypeOf) -> ValueType:
    x, y = type_of(node.x), type_of(node.y)
    _require(node.op in BINARY_OPS, node, "unknown operation")
    _require(x.element_type == y.element_type, node, "operand types differ")
    _require((node.op in BOOLEAN_OPS) == (x.element_type == "bool"), node, "wrong operand type")
    if node.op in FLOAT_BINARY_OPS:
        _require(x.element_type in FLOAT_TYPES, node, "operand is not a float")
    return ValueType(_elementwise(node, x, y), x.element_type)


def _compare(node: Compare, type_of: TypeOf) -> ValueType:
    x, y = type_of(node.x), type_of(node.y)
    _require(node.op in COMPARE_OPS, node, "unknown operation")
    _require(x.element_type == y.element_type, node, "operand types differ")
    return ValueType(_elementwise(node, x, y), "bool")


def _select(node: Select, type_of: TypeOf) -> ValueType:
    condition, x, y = type_of(node.condition), type_of(node.on_true), type_of(node.on_false)
    _require(condition.element_type == "bool", node, "condition is not a bool")
    _require(x.element_type == y.element_type, node, "arm types differ")
    return ValueType(_elementwise(node, condition, x, y), x.element_type)


def _check_affine(node: Node, form: Affine, shape: Shape, type_of: TypeOf) -> None:
    for term, _ in form.terms:
        if isinstance(term, IntegerValue):
            held = type_of(term.value)
            _require(
                held.element_type == "int64" and held.shape in ((), shape),
                node,
                "index term is not an int64 value over the box",
            )
        else:
            _require(0 <= term.axis < len(shape), node, "index term names no axis of the box")


def _position_value(node: PositionValue, type_of: TypeOf) -> ValueType:
    _check_affine(node, node.position, node.shape, type_of)
    return ValueType(node.shape, "int64")


def _broadcast(node: Broadcast, type_of: TypeOf) -> ValueType:
    x = type_of(node.x)
    fits = (
        len(node.axes) == len(x.shape)
        and list(node.axes) == sorted(set(node.axes))
        and all(0 <= a < len(node.shape) for a in node.axes)
        and all(n in (1, node.shape[a]) for n, a in zip(x.shape, node.axes))
    )
    _require(fits, node, f"cannot broadcast shape {x.shape}")
    return ValueType(node.shape, x.element_type)


def _reshape(node: Reshape, type_of: TypeOf) -> ValueType:
    x = type_of(node.x)
    _require(prod(x.shape) == prod(node.shape), node, f"cannot reshape {x.shape}")
    return ValueType(node.shape, x.element_type)


def _transpose(node: Transpose, type_of: TypeOf) -> ValueType:
    x = type_of(node.x)
    _require(
        sorted(node.permutation) == list(range(len(x.shape))), node, "not a permutation of the axes"
    )
    return ValueType(tuple(x.shape[a] for a in node.permutation), x.element_type)


def _concatenate(node: Concatenate, type_of: TypeOf) -> ValueType:
    types = [type_of(v) for v in node.values]
    _require(bool(types), node, "nothing to join")
    first = types[0]
    _require(0 <= node.axis < len(first.shape), node, "no such axis")

    def rest(shape: Shape) -> Shape:
        return shape[: node.axis] + shape[node.axis + 1 :]

    same = all(
        t.element_type == first.element_type and rest(t.shape) == rest(first.shape) for t in types
    )
    _require(same, node, "the joined values differ in type or in another extent")
    extent = sum(t.shape[node.axis] for t in types)
    shape = first.shape[: node.axis] + (extent,) + first.shape[node.axis + 1 :]
    return ValueType(shape, first.element_type)


def _assemble(node: Assemble, type_of: TypeOf) -> ValueType:
    element_types = {type_of(v).element_type for _, v in node.pieces} or {"float64"}
    _require(len(element_types) == 1, node, "piece types differ")
    for box, value in node.pieces:
        inside = len(box) == len(node.shape) and all(
            0 <= start <= stop <= n for (start, stop), n in zip(box, node.shape)
        )
        _require(inside, node, "a piece lies outside the array")
        extents = tuple(stop - start for start, stop in box)
        _require(type_of(value).shape in ((), extents), node, "a piece does not fill its box")
    return ValueType(node.shape, element_types.pop())


def _round_subscript(node: RoundSubscript, type_of: TypeOf) -> ValueType:
    x = type_of(node.x)
    _require(x.element_type in FLOAT_TYPES, node, "operand is not a float")
    return ValueType(x.shape, "int64")


def _gather(node: Gather, type_of: TypeOf) -> ValueType:
    x = type_of(node.x)
    _require(
        len(node.subscripts) == len(node.outside) == len(x.shape),
        node,
        f"needs one subscript and one outside rule per axis of {x.shape}",
    )
    for form in node.subscripts:
        _check_affine(node, form, node.shape, type_of)
    return ValueType(node.shape, x.element_type)


def _outside_range(node: OutsideRange, type_of: TypeOf) -> ValueType:
    _require(len(node.subscripts) == len(node.extents), node, "needs one extent per subscript")
    for form in node.subscripts:
        _check_affine(node, form, node.shape, type_of)
    return ValueType(node.shape, "bool")


def _write_block(node: WriteBlock, type_of: TypeOf) -> ValueType:
    x, value = type_of(node.x), type_of(node.value)
    fits = len(node.starts) == len(value.shape) == len(x.shape) and all(
        n <= extent for n, extent in zip(value.shape, x.shape)
    )
    _require(fits, node, f"a block of shape {value.shape} does not fit in {x.shape}")
    _require(value.element_type == x.element_type, node, "the block has another type")
    for form in node.starts:
        _check_affine(node, form, (), type_of)
    return ValueType(x.shape, x.element_type)


def _check_fold(
    node: Fold | Scan | ScatterFold, element_type: ElementType, seed: ValueType
) -> None:
    _require(node.op in FOLD_OPS, node, "unknown operation")
    _require((node.op in BOOLEAN_OPS) == (element_type == "bool"), node, "wrong operand type")
    _require(seed.element_type == element_type, node, "the seed has another type")


def _fold(node: Fold, type_of: TypeOf) -> ValueType:
    x, seed = type_of(node.x), type_of(node.seed)
    _check_fold(node, x.element_type, seed)
    _require(bool(x.shape) and seed.shape in ((), x.shape[1:]), node, "wrong operand shape")
    return ValueType(x.shape[1:], x.element_type)


def _scan(node: Scan, type_of: TypeOf) -> ValueType:
    x, seed = type_of(node.x), type_of(node.seed)
    _check_fold(node, x.element_type, seed)
    _require(bool(x.shape) and seed.shape in ((), x.shape[1:]), node, "wrong operand shape")
    return x


def _scatter_fold(node: ScatterFold, type_of: TypeOf) -> ValueType:
    positions, updates = type_of(node.positions), type_of(node.updates)
    admitted, seed = type_of(node.admitted), type_of(node.seed)
    _check_fold(node, updates.element_type, seed)
    _require(
        bool(updates.shape)
        and positions == ValueType(updates.shape[:1], "int64", positions.cadence)
        and admitted == ValueType(updates.shape[:1], "bool", admitted.cadence)
        and seed.shape in ((), updates.shape[1:]),
        node,
        "wrong operand shape",
    )
    return ValueType((node.size, *updates.shape[1:]), updates.element_type)


def _kinds(types: Iterable[ValueType]) -> list[tuple[Shape, ElementType]]:
    return [(t.shape, t.element_type) for t in types]


def _sweep(node: Sweep, type_of: TypeOf) -> ValueType:
    carried = _kinds(type_of(v) for v in node.initial)
    _require(0 <= node.result < len(carried), node, "no such carried value")
    _require(
        _kinds(node.body.own_parameters) == [((), "int64"), *carried]
        and _kinds(node.body.result_types()) == carried,
        node,
        "the body does not carry the types of the initial values",
    )
    captured = node.body.parameters[len(node.body.own_parameters) :]
    _require(
        _kinds(captured) == _kinds(type_of(v) for v in node.body.captures),
        node,
        "a captured value has another type",
    )
    shape, element_type = carried[node.result]
    return ValueType(shape, element_type)


_RULES: dict[type[Node], Callable[[Any, TypeOf], ValueType]] = {
    ReadStepSize: lambda node, type_of: ValueType(()),
    ReadOrigin: lambda node, type_of: ValueType((), "int64"),
    Unary: _unary,
    Binary: _binary,
    Compare: _compare,
    Select: _select,
    Convert: lambda node, type_of: ValueType(type_of(node.x).shape, node.element_type),
    PositionValue: _position_value,
    Broadcast: _broadcast,
    Reshape: _reshape,
    Transpose: _transpose,
    Concatenate: _concatenate,
    Assemble: _assemble,
    RoundSubscript: _round_subscript,
    Gather: _gather,
    OutsideRange: _outside_range,
    WriteBlock: _write_block,
    Fold: _fold,
    Scan: _scan,
    ScatterFold: _scatter_fold,
    Sweep: _sweep,
}


def result_type(
    node: Node, type_of: TypeOf, functions: Sequence[Block] = (), given: ValueType | None = None
) -> ValueType:
    """The type of the value of ``node``.

    A constant and a read of the state, the forcing, the time or a lane
    coordinate do not carry their own type: it must be ``given``. A parameter is
    binary64 unless another type is. For any other node a ``given`` type is checked
    against the computed one. The cadence is always computed.
    """
    if isinstance(node, Call):
        function = functions[node.function]
        _require(
            _kinds(function.parameters) == _kinds(type_of(v) for v in node.arguments),
            node,
            "the arguments do not match the function",
        )
        computed = function.result_types()[node.result]
    elif type(node) in _RULES:
        computed = _RULES[type(node)](node, type_of)
    elif given is not None:
        computed = given
    elif isinstance(node, ReadParameter):
        computed = ValueType(())
    else:
        raise ProgramError(f"the type of this node must be given: {node}")
    if given is not None:
        _require(_kinds([given]) == _kinds([computed]), node, f"has type {computed}, not {given}")
    return ValueType(computed.shape, computed.element_type, cadence_of(node, type_of, functions))
