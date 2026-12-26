"""The nodes of an array program: a typed, single-assignment description of a
computation over arrays.

A program is a :class:`Block` of nodes. Node ``k`` of a block defines the value
``len(parameters) + k`` and reads only smaller ids. Shapes are Python integers
fixed when the program is built, and every position is zero-based. Arrays live
in the program's table of constants, so nodes are hashable and two equal nodes
in one block are one node.

This package describes computations and never runs one: it imports no array
library other than NumPy, which only holds the constants.
"""

from __future__ import annotations

import hashlib
from collections.abc import Callable, Iterable
from dataclasses import dataclass, field, fields, replace
from enum import IntEnum
from typing import TYPE_CHECKING, Any, Literal, TypeVar, Union

import numpy as np

if TYPE_CHECKING:
    from .targets import Target

ElementType = Literal["float64", "float32", "int64", "bool"]
#: The index of a value within its block.
ValueId = int
Shape = tuple[int, ...]
#: One ``(start, stop)`` pair per axis.
Box = tuple[tuple[int, int], ...]


class ProgramError(RuntimeError):
    """A malformed array program, or one an emitter cannot express. It reports a
    defect in this package, never one in the document."""


class Cadence(IntEnum):
    """When a value can change. A result has the latest cadence of its operands."""

    CONSTANT = 0  # build-time data only
    PARAMETER = 1  # the parameter vector
    FORCING = 2  # the forcing buffers
    CONTINUOUS = 3  # state, time, step size, lane coordinates, tile origin


@dataclass(frozen=True)
class ValueType:
    shape: Shape
    element_type: ElementType = "float64"
    cadence: Cadence = Cadence.CONSTANT


# --------------------------------------------------------------------------- #
# Positions
# --------------------------------------------------------------------------- #


@dataclass(frozen=True)
class AxisPosition:
    """The zero-based position along one axis of the current box."""

    axis: int


@dataclass(frozen=True)
class IntegerValue:
    """An ``int64`` value that broadcasts to the current box: a loop counter, a
    tile origin, a lane coordinate or a rounded subscript."""

    value: ValueId


IndexTerm = Union[AxisPosition, IntegerValue]


def _term_key(item: tuple[IndexTerm, int]) -> tuple[bool, int]:
    term = item[0]
    if isinstance(term, AxisPosition):
        return (False, term.axis)
    return (True, term.value)


@dataclass(frozen=True)
class Affine:
    """``constant`` plus the sum of ``coefficient * term``. Make one with
    :meth:`of`, which puts the terms in their one canonical order."""

    constant: int
    terms: tuple[tuple[IndexTerm, int], ...] = ()

    @staticmethod
    def of(constant: int, terms: Iterable[tuple[IndexTerm, int]] = ()) -> Affine:
        total: dict[IndexTerm, int] = {}
        for term, coefficient in terms:
            total[term] = total.get(term, 0) + coefficient
        kept = [(term, c) for term, c in total.items() if c != 0]
        return Affine(int(constant), tuple(sorted(kept, key=_term_key)))


# --------------------------------------------------------------------------- #
# Nodes
# --------------------------------------------------------------------------- #


# The annotations of a node's fields that hold values it reads from its block.
# :func:`map_operands` recognizes a field by which of these names annotates it.
Operand = ValueId
Operands = tuple[ValueId, ...]
IndexForm = Affine
IndexForms = tuple[Affine, ...]
Pieces = tuple[tuple[Box, ValueId], ...]


@dataclass(frozen=True)
class Node:
    """The base class of every node."""


# Inputs


@dataclass(frozen=True)
class Constant(Node):
    """An array of the program's table of constants."""

    index: int


@dataclass(frozen=True)
class ReadState(Node):
    """One variable's block, in logical axis order: of the state (``u``), of the
    read-only state (``aux``) or of the stripped algebraic unknowns (``z``)."""

    source: Literal["u", "aux", "z"]
    name: str


@dataclass(frozen=True)
class ReadParameter(Node):
    """One entry of the parameter vector."""

    slot: int


@dataclass(frozen=True)
class ReadForcing(Node):
    """One forcing buffer, in logical axis order."""

    slot: int


@dataclass(frozen=True)
class ReadTime(Node):
    """The time: rank 0, or one per lane."""


@dataclass(frozen=True)
class ReadStepSize(Node):
    """The step size. Kernels only."""


@dataclass(frozen=True)
class ReadOrigin(Node):
    """The zero-based global position of a tile's first storage cell on one
    decomposed axis."""

    axis_slot: int


@dataclass(frozen=True)
class ReadLaneCoordinate(Node):
    """Each lane's zero-based global coordinate on one lane set."""

    axis_slot: int


# Elementwise. Operands have equal shapes, or rank 0.


@dataclass(frozen=True)
class Unary(Node):
    """One function of one operand. ``sign`` returns zero and NaN unchanged;
    ``loggamma`` is the logarithm of the absolute value of gamma."""

    op: str
    x: Operand


@dataclass(frozen=True)
class Binary(Node):
    """One operation, rounded once. ``minimum`` and ``maximum`` propagate NaN."""

    op: str
    x: Operand
    y: Operand


@dataclass(frozen=True)
class Compare(Node):
    """A comparison: false on NaN, except ``not_equal``."""

    op: str
    x: Operand
    y: Operand


@dataclass(frozen=True)
class Select(Node):
    """An element of one arm or the other. Both arms are computed."""

    condition: Operand
    on_true: Operand
    on_false: Operand


@dataclass(frozen=True)
class Convert(Node):
    """A change of element type. A bool becomes 1 or 0; a number becomes a bool
    as ``x != 0``, so NaN is true."""

    x: Operand
    element_type: ElementType


# Shape


@dataclass(frozen=True)
class PositionValue(Node):
    """The ``int64`` value of an index form at every position of ``shape``."""

    position: IndexForm
    shape: Shape


@dataclass(frozen=True)
class Broadcast(Node):
    """Axis ``k`` of ``x`` becomes axis ``axes[k]`` of the result."""

    x: Operand
    shape: Shape
    axes: tuple[int, ...]


@dataclass(frozen=True)
class Reshape(Node):
    """The same elements in row-major order."""

    x: Operand
    shape: Shape


@dataclass(frozen=True)
class Transpose(Node):
    """Axis ``k`` of the result is axis ``permutation[k]`` of ``x``."""

    x: Operand
    permutation: tuple[int, ...]


@dataclass(frozen=True)
class Concatenate(Node):
    values: Operands
    axis: int


@dataclass(frozen=True)
class Assemble(Node):
    """Zeros, then each piece written into its box in order; a later piece
    overwrites an earlier one."""

    shape: Shape
    pieces: Pieces


# Gathers

#: What a gather gives at a position outside an axis:
#:
#: ``inside``    the build proved there is none
#: ``ghost``     ``+0.0``
#: ``clamp``     the nearest edge element
#: ``periodic``  the element at the position modulo the extent
#: ``error``     NaN, and a check made from :class:`OutsideRange`
Outside = Literal["inside", "ghost", "clamp", "periodic", "error"]


@dataclass(frozen=True)
class RoundSubscript(Node):
    """A one-based run-time subscript as a zero-based position: rounded half
    away from zero, NaN as one-based 0, saturated, then less one."""

    x: Operand


@dataclass(frozen=True)
class Gather(Node):
    """``x`` read at one subscript per axis, over the box ``shape``."""

    x: Operand
    subscripts: IndexForms
    outside: tuple[Outside, ...]
    shape: Shape

    @property
    def is_slice(self) -> bool:
        """Whether this reads one strided-by-one block: each subscript is a
        constant, or one axis position with coefficient 1 or -1 that no other
        subscript uses."""
        axes: list[int] = []
        for subscript in self.subscripts:
            for term, coefficient in subscript.terms:
                if not isinstance(term, AxisPosition) or abs(coefficient) != 1:
                    return False
                axes.append(term.axis)
            if len(subscript.terms) > 1:
                return False
        return len(set(axes)) == len(axes)


@dataclass(frozen=True)
class OutsideRange(Node):
    """True where any subscript lies outside its extent."""

    subscripts: IndexForms
    extents: tuple[int, ...]
    shape: Shape


@dataclass(frozen=True)
class WriteBlock(Node):
    """``x`` with ``value`` written over the box of the same rank and of the shape
    of ``value`` that starts at ``starts``, one position per axis of ``x``. The
    positions read only rank 0 values, and the box lies inside ``x``. This is how
    a loop body publishes a cell of an array it carries."""

    x: Operand
    value: Operand
    starts: IndexForms


# Folds, loops and calls

FoldOp = Literal["add", "multiply", "minimum", "maximum", "or", "and"]


@dataclass(frozen=True)
class Fold(Node):
    """The left fold over the leading axis, in ascending order from ``seed``."""

    op: FoldOp
    x: Operand
    seed: Operand


@dataclass(frozen=True)
class Scan(Node):
    """The running left fold over the leading axis. ``reverse`` folds from the
    top position down. Not ``inclusive`` publishes before folding."""

    op: FoldOp
    x: Operand
    seed: Operand
    inclusive: bool
    reverse: bool


@dataclass(frozen=True)
class ScatterFold(Node):
    """For each ``k`` in ascending order where ``admitted[k]``, folds
    ``updates[k]`` into element ``positions[k]`` of the result."""

    op: FoldOp
    size: int
    positions: Operand
    updates: Operand
    admitted: Operand
    seed: Operand


@dataclass(frozen=True)
class Sweep(Node):
    """An ordered loop. The body's own parameters are the zero-based ``int64``
    counter and the carried values, and it returns the new carried values. The
    node's value is carried value ``result`` after the last pass."""

    count: int
    initial: Operands
    body: Block
    result: int


@dataclass(frozen=True)
class Call(Node):
    """Result ``result`` of one of the program's functions."""

    function: int
    arguments: Operands
    result: int


# --------------------------------------------------------------------------- #
# Blocks and programs
# --------------------------------------------------------------------------- #


@dataclass(frozen=True)
class Block:
    """Nodes in evaluation order. The parameters are the block's own, then one
    per entry of ``captures``, which names values of the enclosing block."""

    parameters: tuple[ValueType, ...]
    captures: tuple[ValueId, ...]
    nodes: tuple[Node, ...]
    #: The type of each node's value, in the order of ``nodes``.
    types: tuple[ValueType, ...]
    results: tuple[ValueId, ...]

    @property
    def own_parameters(self) -> tuple[ValueType, ...]:
        return self.parameters[: len(self.parameters) - len(self.captures)]

    def type_of(self, value: ValueId) -> ValueType:
        return (self.parameters + self.types)[value]

    def result_types(self) -> tuple[ValueType, ...]:
        types = self.parameters + self.types
        return tuple(types[r] for r in self.results)


@dataclass(frozen=True)
class ConstantArray:
    """A read-only array, compared and hashed by its content."""

    digest: str
    array: np.ndarray = field(compare=False, repr=False)

    @staticmethod
    def of(values: Any, element_type: ElementType) -> ConstantArray:
        array = np.array(values, dtype=element_type, order="C", copy=True)
        array.setflags(write=False)
        digest = hashlib.sha256(f"{element_type}{array.shape}".encode())
        digest.update(array.tobytes())
        return ConstantArray(digest.hexdigest(), array)


@dataclass(frozen=True)
class StateBlock:
    """Where one variable sits in a flat vector. ``strides`` are in elements, one
    per logical axis."""

    name: str
    shape: Shape
    offset: int
    strides: tuple[int, ...]
    #: The precision the variable is declared in.
    element_type: ElementType = "float64"


@dataclass(frozen=True)
class ParameterSlot:
    name: str
    default: float | None
    element_type: ElementType = "float64"


@dataclass(frozen=True)
class ForcingSlot:
    """A buffer. Its ``kind`` is ``"forcing"`` for a parameter that data feeds and
    ``"array_parameter"`` for one whose value a caller may replace."""

    name: str
    kind: str
    shape: Shape
    element_type: ElementType = "float64"
    #: Whether it is a binary32 key: values that binary32 cannot hold are refused.
    exact: bool = False


def vector_type(blocks: Iterable[StateBlock | ParameterSlot]) -> ElementType:
    """The type of a vector that holds ``blocks``: binary32 when all of them are.
    Otherwise a binary32 entry is held in binary64, which is exact."""
    return "float32" if {block.element_type for block in blocks} == {"float32"} else "float64"


@dataclass(frozen=True)
class InputSignature:
    """What a program is called with, in order."""

    state: tuple[StateBlock, ...] = ()
    aux: tuple[StateBlock, ...] = ()
    unknowns: tuple[StateBlock, ...] = ()
    parameters: tuple[ParameterSlot, ...] = ()
    forcing: tuple[ForcingSlot, ...] = ()
    time_per_lane: bool = False
    step_size: bool = False
    origin: bool = False
    cells: bool = False
    #: Scalar parameters whose build-time value shaped the program, so that a
    #: new value needs a new program.
    baked_parameters: tuple[str, ...] = ()
    #: The same for the forcing slots of array parameters.
    baked_forcing: tuple[str, ...] = ()


@dataclass(frozen=True)
class Output:
    """A result, and the zero-based box of the variable ``name`` it fills. The
    value has the shape of the box, in logical axis order."""

    kind: Literal["derivative", "observed", "kernel", "initial_state"]
    name: str
    value: ValueId
    box: Box


#: The most values one check can show.
MAX_CHECK_DETAILS = 4


@dataclass(frozen=True)
class Check:
    """A condition that must hold nowhere.

    ``tripped`` is a bool array already combined with the conditions the read is
    under. ``details`` are ``int64`` values of the shape of ``tripped`` or of rank
    0. ``template`` is the message without the code, a format string in which
    ``{0}`` is the first detail at the element that failed, shown as it is: a
    subscript meant for an author is made one-based before it gets here. In a
    program over lanes the first axis of ``tripped`` is the lane, and a check of
    rank 0 concerns every lane.
    """

    code: str
    rule: str
    tripped: ValueId
    details: tuple[ValueId, ...]
    template: str


@dataclass(frozen=True)
class ArrayProgram:
    target: Target
    inputs: InputSignature
    constants: tuple[ConstantArray, ...]
    functions: tuple[Block, ...]
    body: Block
    outputs: tuple[Output, ...]
    checks: tuple[Check, ...]
    #: The document's rules this program computes, as a report names them.
    rules: tuple[str, ...]
    #: A digest of everything above: equal signatures mean equal programs.
    signature: str


def signed(program: ArrayProgram) -> ArrayProgram:
    """``program`` with the signature of what it holds."""
    # Every part is a frozen dataclass of plain values, and a constant array shows
    # as its content digest, so equal programs have equal text.
    text = repr(replace(program, signature=""))
    return replace(program, signature=hashlib.sha256(text.encode()).hexdigest())


# --------------------------------------------------------------------------- #
# Operands
# --------------------------------------------------------------------------- #

ValueMap = Callable[[ValueId], ValueId]


def _map_affine(form: Affine, f: ValueMap) -> Affine:
    return Affine.of(
        form.constant,
        (
            (IntegerValue(f(t.value)) if isinstance(t, IntegerValue) else t, c)
            for t, c in form.terms
        ),
    )


#: How the operands in a field are mapped, by the name in its annotation.
_FIELD_MAPS: dict[str, Callable[[Any, ValueMap], Any]] = {
    "Operand": lambda v, f: f(v),
    "Operands": lambda vs, f: tuple(f(v) for v in vs),
    "IndexForm": _map_affine,
    "IndexForms": lambda forms, f: tuple(_map_affine(form, f) for form in forms),
    "Pieces": lambda pieces, f: tuple((box, f(v)) for box, v in pieces),
    "Block": lambda block, f: replace(block, captures=tuple(f(v) for v in block.captures)),
}

N = TypeVar("N", bound=Node)


def map_operands(node: N, f: ValueMap) -> N:
    """``node`` with ``f`` applied to every value it reads from its block."""
    changes = {
        spec.name: _FIELD_MAPS[str(spec.type)](getattr(node, spec.name), f)
        for spec in fields(node)
        if spec.type in _FIELD_MAPS
    }
    return replace(node, **changes) if changes else node


def operands(node: Node) -> tuple[ValueId, ...]:
    """The values ``node`` reads from its block, with repeats."""
    seen: list[ValueId] = []

    def note(value: ValueId) -> ValueId:
        seen.append(value)
        return value

    map_operands(node, note)
    return tuple(seen)
