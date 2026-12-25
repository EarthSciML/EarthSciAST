"""Which part of every value of a program a part of its outputs needs.

The walk goes backwards from the outputs. What the output cells need is followed
through each node as one :class:`Span` per axis, and a value that is needed in
several places is needed over a few boxes, which stay apart where they do not
touch: a tile at the edge of a periodic domain needs cells at both ends of an
observed, and none between.

A caller learns two things: the boxes, from which :mod:`.tiles` makes a program
for the part, and how far an output cell reaches into each state.
"""

from __future__ import annotations

from collections.abc import Callable, Iterable, Iterator, Sequence
from dataclasses import dataclass, field, replace
from math import prod
from typing import Any, ClassVar, TypeGuard, Union

import numpy as np

from .builder import Builder
from .constants import ConstantEvaluator
from .nodes import (
    Affine,
    ArrayProgram,
    Assemble,
    AxisPosition,
    Binary,
    Block,
    Box,
    Broadcast,
    Cadence,
    Compare,
    Concatenate,
    Constant,
    Convert,
    Fold,
    Gather,
    InputSignature,
    IntegerValue,
    Node,
    Output,
    Outside,
    OutsideRange,
    PositionValue,
    ProgramError,
    ReadForcing,
    ReadState,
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
    map_operands,
    operands,
)
from .recurrences import checks_of_loop
from .targets import WholeDomain

#: The most boxes of one value that are kept apart. Beyond it they are followed
#: as one box around all, which can only ask for more than is needed.
_MAX_BOXES = 256
#: The most distances between a cell and what a table of positions reads for it
#: that are told apart. More than this is no stencil.
_MAX_DISTANCES = 64

REDUCTION = "a reduction"
_GROUPS = "a reduction over groups"
_RECURRENCE = "a recurrence"


# --------------------------------------------------------------------------- #
# Spans and demands
# --------------------------------------------------------------------------- #


@dataclass(frozen=True)
class Span:
    """The positions ``start`` to ``stop - 1`` along one axis of a value."""

    start: int
    stop: int
    #: The cut axis the positions move along with, if they do: position ``k`` is
    #: needed only by the output cells ``k - d`` with ``d`` within ``offsets``.
    slot: int | None = None
    offsets: tuple[int, int] = (0, 0)
    #: What makes one output cell need all of the positions, where something does.
    every: str | None = None

    @property
    def length(self) -> int:
        return max(0, self.stop - self.start)

    def moved(self, distance: int, reach: int = 0) -> Span:
        """The positions ``distance`` to ``distance + reach`` after these."""
        low, high = self.offsets
        return replace(
            self,
            start=self.start + distance,
            stop=self.stop + distance + reach,
            offsets=(low + distance, high + distance + reach),
        )

    def clipped(self, start: int, stop: int) -> Span:
        return replace(self, start=max(start, self.start), stop=min(stop, self.stop))

    def covers(self, other: Span) -> bool:
        return self.start <= other.start and other.stop <= self.stop

    def touches(self, other: Span) -> bool:
        return self.start <= other.stop and other.start <= self.stop


@dataclass(frozen=True)
class Demand:
    """A box of a value that is needed."""

    spans: tuple[Span, ...]
    #: The output that needs it, for messages.
    rule: str
    #: The output cells that need it along the one cut axis that is followed, as
    #: ``(start, stop)``; ``None`` where only the box matters.
    cells: tuple[int, int] | None = None

    @property
    def shape(self) -> Shape:
        return tuple(span.length for span in self.spans)

    @property
    def is_empty(self) -> bool:
        return 0 in self.shape or (self.cells is not None and self.cells[0] >= self.cells[1])

    def covers(self, other: Demand) -> bool:
        return all(a.covers(b) for a, b in zip(self.spans, other.spans))

    def over(self, spans: Iterable[Span]) -> Demand:
        """What the same output cells need over other spans, without the cells that
        need none of it, and without the positions and distances that no
        remaining cell gives."""
        found = replace(self, spans=tuple(spans))
        if self.cells is None:
            return found
        first, last = self.cells[0], self.cells[1] - 1
        for span in found.spans:
            if span.slot is not None:
                first = max(first, span.start - span.offsets[1])
                last = min(last, span.stop - 1 - span.offsets[0])
        kept = []
        for span in found.spans:
            if span.slot is not None:
                low, high = span.offsets
                span = span.clipped(first + low, last + high + 1)
                offsets = max(low, span.start - last), min(high, span.stop - 1 - first)
                span = replace(span, offsets=offsets)
            kept.append(span)
        return replace(found, spans=tuple(kept), cells=(first, last + 1))


def _hull(a: Demand, b: Demand) -> Demand:
    """One box around two."""
    spans = tuple(
        Span(
            min(x.start, y.start),
            max(x.stop, y.stop),
            x.slot if x.slot == y.slot else None,
            (min(x.offsets[0], y.offsets[0]), max(x.offsets[1], y.offsets[1])),
            x.every or y.every,
        )
        for x, y in zip(a.spans, b.spans)
    )
    cells = None
    if a.cells is not None and b.cells is not None:
        cells = min(a.cells[0], b.cells[0]), max(a.cells[1], b.cells[1])
    return Demand(spans, a.rule, cells)


def _joinable(a: Demand, b: Demand) -> bool:
    """Whether one box around ``a`` and ``b`` says what the two say."""
    if a.cells is None:
        return all(x.touches(y) for x, y in zip(a.spans, b.spans))
    if a.cells != b.cells:
        return False
    moving = 0
    for x, y in zip(a.spans, b.spans):
        if (x.slot, x.every) != (y.slot, y.every) or not x.touches(y):
            return False
        if x.slot is not None and x != y:
            moving += 1
            if x.offsets[0] > y.offsets[1] + 1 or y.offsets[0] > x.offsets[1] + 1:
                return False
    return moving <= 1


def _joined(demands: Iterable[Demand], *, into_one: bool = False) -> list[Demand]:
    """``demands`` in as few boxes as say the same."""
    kept: list[Demand] = []
    for new in demands:
        k = 0
        while k < len(kept):
            if into_one or _joinable(new, kept[k]):
                # The larger box may touch one that the smaller did not.
                new = _hull(kept.pop(k), new)
                k = 0
            else:
                k += 1
        kept.append(new)
        into_one = into_one or len(kept) > _MAX_BOXES
    return kept


def _with_whole(demand: Demand, axes: dict[int, str], shape: Shape) -> Demand:
    """``demand`` with ``axes`` whole, each for the reason it has."""
    if not axes:
        return demand
    return demand.over(
        Span(0, shape[k], every=span.every or axes[k]) if k in axes else span
        for k, span in enumerate(demand.spans)
    )


# --------------------------------------------------------------------------- #
# Blocks
# --------------------------------------------------------------------------- #


@dataclass
class Frame:
    """One block of a program, inside the blocks around it."""

    block: Block
    outer: Frame | None = None
    #: The nodes whose arrays a program holds whole and reads a part of.
    data: tuple[type[Node], ...] = (Constant, ReadForcing)

    def resolve(self, value: ValueId) -> tuple[Frame, ValueId]:
        """Where ``value`` is defined: a captured value is one of a block around
        this one."""
        captured = value - len(self.block.own_parameters)
        if self.outer is not None and 0 <= captured < len(self.block.captures):
            return self.outer.resolve(self.block.captures[captured])
        return self, value

    def node(self, value: ValueId) -> Node | None:
        """The node that defines ``value``, or ``None`` for a loop's parameter."""
        frame, value = self.resolve(value)
        number = value - len(frame.block.parameters)
        return frame.block.nodes[number] if number >= 0 else None

    def type_of(self, value: ValueId) -> ValueType:
        return self.block.type_of(value)

    def shape_of(self, value: ValueId) -> Shape:
        return self.type_of(value).shape

    def is_whole(self, value: ValueId) -> bool:
        """Whether ``value`` is an array of data, which a program holds for the
        whole domain and reads a part of where it needs one."""
        return isinstance(self.node(value), self.data) and bool(self.shape_of(value))


class ConstantValues:
    """The values in a program that only read its constants, each computed when it
    is first asked for. An array has extent 1 along each axis that it does not vary
    along, so that a table costs no more than the axes it depends on."""

    def __init__(self, program: ArrayProgram, evaluate: ConstantEvaluator) -> None:
        self._program = program
        self._evaluate = evaluate
        self._held: dict[tuple[int, ValueId], np.ndarray] = {}
        self._axes: dict[tuple[int, ValueId], Axes] = {}

    def __call__(self, frame: Frame, value: ValueId) -> np.ndarray:
        frame, value = frame.resolve(value)
        key = (id(frame.block), value)
        if key not in self._held:
            axes = self.varying(frame, value)
            node = frame.node(value)
            if isinstance(node, Constant):
                self._held[key] = _one_along_others(self._array(node), axes)
                return self._held[key]
            builder = Builder()
            # In the order of the program's table, so that indices stay the same.
            for held in self._program.constants:
                builder.constant(held.array, str(held.array.dtype))  # type: ignore[arg-type]
            output = self._copy(builder, frame, value, axes, {})
            box = tuple((0, extent) for extent in builder.shape_of(output))
            outputs = [Output("observed", "value", output, box)]
            program = builder.finish(WholeDomain(), InputSignature(), outputs)
            self._held[key] = self._evaluate(program)[0]
        return self._held[key]

    def _array(self, node: Constant) -> np.ndarray:
        return self._program.constants[node.index].array

    def varying(self, frame: Frame, value: ValueId) -> Axes:
        """The axes that a value may vary along."""
        frame, value = frame.resolve(value)
        key = (id(frame.block), value)
        if key not in self._axes:
            node = frame.node(value)
            shape = frame.shape_of(value)
            found = frozenset(range(len(shape)))
            if isinstance(node, Constant):
                found = frozenset(np.flatnonzero(np.array(_squeezed(self._array(node)).shape) > 1))
            elif isinstance(node, Broadcast):
                found = frozenset(node.axes[k] for k in self.varying(frame, node.x))
            elif isinstance(node, _OVER_BOX):
                found = frozenset().union(
                    *(self.varying(frame, v) for v in _over_box(node)),
                    *(axes_of(form) for form in _forms_of(node)),
                )
            self._axes[key] = frozenset(k for k in found if shape[k] != 1)
        return self._axes[key]

    def _copy(
        self, builder: Builder, frame: Frame, value: ValueId, axes: Axes, copied: Copies
    ) -> ValueId:
        """``value`` with extent 1 along the axes that are not in ``axes``."""
        frame, value = frame.resolve(value)
        key = (id(frame.block), value, axes)
        if key not in copied:
            node = frame.node(value)
            if node is None:
                raise ProgramError("a constant value reads the parameter of a loop")
            kind = frame.type_of(value)
            shape = tuple(n if k in axes else 1 for k, n in enumerate(kind.shape))
            over_box = _over_box(node) if isinstance(node, _OVER_BOX) else ()

            def operand(v: ValueId) -> ValueId:
                own = frozenset(range(len(frame.shape_of(v))))
                if isinstance(node, Broadcast):
                    own = frozenset(k for k in own if node.axes[k] in axes)
                elif v in over_box:
                    own &= axes
                return self._copy(builder, frame, v, own, copied)

            if isinstance(node, Constant) and shape != kind.shape:
                array = _one_along_others(self._array(node), axes)
                copied[key] = builder.constant(array, kind.element_type)
            else:
                if isinstance(node, (PositionValue, OutsideRange, Gather, Broadcast)):
                    node = replace(node, shape=shape)
                node = map_operands(node, operand)
                copied[key] = builder.add(node, replace(kind, shape=shape))
        return copied[key]


Axes = frozenset[int]
Copies = dict[tuple[int, ValueId, Axes], ValueId]

#: The nodes that compute each element of their box on its own.
_OVER_BOX = (
    Unary,
    Binary,
    Compare,
    Select,
    Convert,
    RoundSubscript,
    PositionValue,
    OutsideRange,
    Gather,
)


def _forms_of(node: Node) -> tuple[Affine, ...]:
    if isinstance(node, PositionValue):
        return (node.position,)
    return node.subscripts if isinstance(node, (OutsideRange, Gather)) else ()


def _over_box(node: Node) -> list[ValueId]:
    """The operands of a node of :data:`_OVER_BOX` that are over its box."""
    forms = _forms_of(node)
    return [v for form in forms for v in values_of(form)] if forms else list(operands(node))


def axes_of(form: Affine) -> Axes:
    """The axes whose position is a term of ``form``."""
    return frozenset(term.axis for term, _ in form.terms if isinstance(term, AxisPosition))


def _one_along_others(values: np.ndarray, axes: Axes) -> np.ndarray:
    """``values`` with extent 1 along the axes that are not in ``axes``."""
    return values[tuple(slice(None if k in axes else 1) for k in range(values.ndim))]


# --------------------------------------------------------------------------- #
# Positions
# --------------------------------------------------------------------------- #


@dataclass(frozen=True)
class Reach:
    """The positions a gather reads along one axis of its array, or one unbroken
    run of them. Where each position of the gather's box reads is given by an
    index form or, where there is none, by a table."""

    span: Span
    form: Affine | None = None
    #: Positions over the box of the demand. An axis along which they do not vary
    #: has extent 1.
    table: np.ndarray | None = None
    #: The part of one axis of the box that reads this run, as ``(axis, start,
    #: stop)``, where output cells are followed.
    part: tuple[int, int, int] | None = None


@dataclass(frozen=True)
class GatherPart:
    """The reads of one gather that fall in one box of its array."""

    #: What is needed of the array.
    demand: Demand
    #: One per axis of the array.
    reaches: tuple[Reach, ...]


def values_of(form: Affine) -> list[ValueId]:
    return [term.value for term, _ in form.terms if isinstance(term, IntegerValue)]


def _affine_span(form: Affine, spans: Sequence[Span]) -> Span | None:
    """The positions a form without run-time values takes over a box, or ``None``
    where only a table tells which."""
    low = high = form.constant
    moving: list[tuple[Span, int]] = []
    reason = None
    for term, coefficient in form.terms:
        assert isinstance(term, AxisPosition)
        span = spans[term.axis]
        if span.every is None:
            moving.append((span, coefficient))
            continue
        reason = span.every
        ends = coefficient * span.start, coefficient * (span.stop - 1)
        low, high = low + min(ends), high + max(ends)
    if not moving:
        return Span(low, high + 1, every=reason)
    if len(moving) > 1 or moving[0][1] != 1:
        return None
    return moving[0][0].moved(low, high - low)


def unbroken_runs(positions: np.ndarray) -> list[tuple[int, int]]:
    """The unbroken ranges that ``positions`` fall in, as ``(start, stop)``."""
    found = np.unique(positions)
    if not found.size:
        return []
    breaks = np.flatnonzero(np.diff(found) > 1)
    starts, stops = found[[0, *(breaks + 1)]], found[[*breaks, -1]] + 1
    return [(int(a), int(b)) for a, b in zip(starts, stops)]


def _squeezed(values: np.ndarray) -> np.ndarray:
    """``values`` with extent 1 along each axis they do not vary along."""
    for axis in range(values.ndim):
        first = values.take([0], axis)
        if values.shape[axis] > 1 and (values == first).all():
            values = first
    return values


def _along(positions: np.ndarray, axis: int, rank: int) -> np.ndarray:
    """A vector as an array of ``rank`` axes that varies along ``axis``."""
    shape = [1] * rank
    shape[axis] = positions.size
    return positions.reshape(shape)


# --------------------------------------------------------------------------- #
# The walk
# --------------------------------------------------------------------------- #

#: Told of each box of an input that is needed. It raises what it refuses.
InputReader = Callable[[Any, Demand], None]
Boxes = dict[ValueId, list[Demand]]
Needs = list[tuple[ValueId, Demand]]


@dataclass
class Loop:
    """The part of a :class:`~.nodes.Sweep` that is needed."""

    #: The box of the array the loop computes. The axes it computes in order are
    #: whole.
    demand: Demand
    frame: Frame
    #: What is needed of each value of the body.
    boxes: Boxes
    #: The conditions the body checks, each with the box it is checked over and
    #: the values its message shows.
    checks: list[tuple[ValueId, Demand, tuple[ValueId, ...]]]


@dataclass
class DemandWalk:
    """Follows demands backwards through one program."""

    #: The inputs that ``read_input`` is told of.
    inputs: ClassVar[tuple[type[Node], ...]] = (ReadState,)

    constants: ConstantValues
    read_input: InputReader
    #: Whether what a loop checks is needed too.
    with_checks: bool = False
    #: The loops met, by their node with result 0.
    loops: dict[Node, Loop] = field(default_factory=dict)

    def run(self, frame: Frame, roots: Needs) -> tuple[Boxes, Needs]:
        """What ``roots`` need of each value of ``frame``, and of values of the
        blocks around it. Arrays of data and states are in neither."""
        pending: Boxes = {}
        captured: Needs = []
        block = frame.block
        own, offset = len(block.own_parameters), len(block.parameters)

        def ask(value: ValueId, demand: Demand) -> None:
            node = frame.node(value)
            if demand.is_empty or frame.is_whole(value):
                return
            if isinstance(node, self.inputs):
                self.read_input(node, demand)
            elif own <= value < offset:
                captured.append((block.captures[value - own], demand))
            else:
                pending.setdefault(value, []).append(demand)

        for value, demand in roots:
            ask(value, demand)
        boxes: Boxes = {}
        for value in reversed(range(offset + len(block.nodes))):
            if value not in pending:
                continue
            asked = pending.pop(value)
            if value < own:
                boxes[value] = self.joined(asked)
                continue
            node = block.nodes[value - offset]
            asked = [self._widened(frame, value, node, demand) for demand in asked]
            boxes[value] = []
            for demand in self.joined(asked, node):
                if isinstance(node, Sweep):
                    needs, demand = self._loop(frame, node, demand)
                else:
                    needs = self.needs(frame, node, demand)
                boxes[value].append(demand)
                for operand, needed in needs:
                    ask(operand, needed)
        return boxes, captured

    def joined(self, demands: list[Demand], node: Node | None = None) -> list[Demand]:
        """``demands`` of the value of ``node`` in few boxes."""
        # A loop runs once, whatever parts of its array are needed.
        return _joined(demands, into_one=isinstance(node, Sweep) and demands[0].cells is None)

    def _widened(self, frame: Frame, value: ValueId, node: Node, demand: Demand) -> Demand:
        """``demand`` with the axes whole that ``node`` can only compute whole."""
        shape = frame.shape_of(value)
        whole: dict[int, str] = {}
        if isinstance(node, Scan):
            whole[0] = "a running reduction"
        elif isinstance(node, ScatterFold):
            whole[0] = _GROUPS
        elif isinstance(node, Sweep) and node.result == 0:
            whole = dict.fromkeys(axes_in_order(node.body), _RECURRENCE)
        elif isinstance(node, WriteBlock):
            written = frame.shape_of(node.value)
            whole = {k: _RECURRENCE for k, n in enumerate(shape) if written[k] != n}
        elif isinstance(node, Reshape):
            for inner, outer in axis_groups(frame.shape_of(node.x), shape):
                if len(inner) > 1 or len(outer) > 1:
                    whole.update(dict.fromkeys(outer, "a change of shape"))
        return _with_whole(demand, whole, shape)

    # -- one node --------------------------------------------------------------- #

    def needs(self, frame: Frame, node: Node, demand: Demand) -> Needs:
        """What ``demand`` of the value of ``node`` needs of its operands. For any
        node but a gather and one made of pieces, there is one entry for each of
        :func:`~.nodes.operands`, in their order."""
        spans = demand.spans
        scalar = demand.over(())

        def alike(value: ValueId) -> Demand:
            """The same box, of an operand that may be one number."""
            return demand if frame.shape_of(value) else scalar

        def rest(value: ValueId) -> Demand:
            """The box without its first axis, for the seed of a fold."""
            return demand.over(spans[1:]) if frame.shape_of(value) else scalar

        if isinstance(node, Gather):
            return self._gather_needs(frame, node, demand)
        if is_pieced(node, frame):
            return [(value, need) for _, value, need in pieces_of(frame, node, demand)]
        if isinstance(node, Broadcast):
            extents = frame.shape_of(node.x)
            kept = [
                spans[axis] if extent == node.shape[axis] else Span(0, 1)
                for extent, axis in zip(extents, node.axes)
            ]
            return [(node.x, demand.over(kept))]
        if isinstance(node, Reshape):
            return [(node.x, demand.over(_reshaped(frame.shape_of(node.x), node.shape, spans)))]
        if isinstance(node, Transpose):
            order = node.permutation
            return [(node.x, demand.over(spans[order.index(k)] for k in range(len(order))))]
        if isinstance(node, Fold):
            terms = Span(0, frame.shape_of(node.x)[0], every=REDUCTION)
            return [(node.x, demand.over((terms, *spans))), (node.seed, alike(node.seed))]
        if isinstance(node, Scan):
            return [(node.x, demand), (node.seed, rest(node.seed))]
        if isinstance(node, ScatterFold):
            terms = Span(0, frame.shape_of(node.updates)[0], every=_GROUPS)
            return [
                (node.positions, demand.over((terms,))),
                (node.updates, demand.over((terms, *spans[1:]))),
                (node.admitted, demand.over((terms,))),
                (node.seed, rest(node.seed)),
            ]
        if isinstance(node, WriteBlock):
            written = [
                span if n == whole else Span(0, n)
                for span, n, whole in zip(spans, frame.shape_of(node.value), frame.shape_of(node.x))
            ]
            starts = [(v, scalar) for v in operands(node)[2:]]
            return [(node.x, demand), (node.value, demand.over(written)), *starts]
        # Elementwise nodes, inputs, and those that make positions.
        return [(value, alike(value)) for value in operands(node)]

    # -- gathers ------------------------------------------------------------------ #

    def _gather_needs(self, frame: Frame, node: Gather, demand: Demand) -> Needs:
        needs: Needs = []
        whole = frame.is_whole(node.x)
        for form, rule in zip(node.subscripts, node.outside):
            if whole or not _is_known(frame, form, rule):
                needs += [
                    (v, demand if frame.shape_of(v) else demand.over(())) for v in values_of(form)
                ]
        if not whole:
            needs += [(node.x, part.demand) for part in self.gather_parts(frame, node, demand)]
        return needs

    def gather_parts(self, frame: Frame, node: Gather, demand: Demand) -> list[GatherPart]:
        """The boxes of its array that a gather reads, and where. An element of
        ``demand`` that no part reads lies outside the array."""
        found: list[tuple[Demand, tuple[Reach, ...]]] = [(demand, ())]
        for form, rule, extent in zip(node.subscripts, node.outside, frame.shape_of(node.x)):
            grown = []
            for within, reaches in found:
                for reach in self._reaches(frame, form, rule, extent, within):
                    kept = within
                    if reach.part is not None:
                        axis, *bounds = reach.part
                        spans = list(within.spans)
                        spans[axis] = spans[axis].clipped(*bounds)
                        kept = within.over(spans)
                    if not kept.is_empty:
                        grown.append((kept, (*reaches, reach)))
            found = grown
        parts = [GatherPart(w.over(r.span for r in reaches), reaches) for w, reaches in found]
        return [part for part in parts if not part.demand.is_empty]

    def _reaches(
        self, frame: Frame, form: Affine, rule: Outside, extent: int, demand: Demand
    ) -> list[Reach]:
        """The positions a subscript takes over ``demand`` that lie inside an axis
        of ``extent``."""
        if not _is_known(frame, form, rule):
            why = "a subscript that is known only when the program runs"
            return [Reach(Span(0, extent, every=why), form)]
        if not values_of(form) and rule not in ("clamp", "periodic"):
            span = _affine_span(form, demand.spans)
            if span is not None:
                span = span.clipped(0, extent)
                return [Reach(span, form)] if span.length else []
        table = self._table(frame, form, demand)
        if rule == "clamp":
            table = np.clip(table, 0, extent - 1)
        elif rule == "periodic":
            table = np.mod(table, extent)
        return _table_reaches(_squeezed(table), extent, demand)

    def _table(self, frame: Frame, form: Affine, demand: Demand) -> np.ndarray:
        """The positions a subscript takes, over ``demand``."""
        spans = demand.spans
        table = np.full((1,) * len(spans), form.constant, dtype=np.int64)
        for term, coefficient in form.terms:
            if isinstance(term, AxisPosition):
                span = spans[term.axis]
                values = _along(np.arange(span.start, span.stop), term.axis, len(spans))
            else:
                values = self.constants(frame, term.value)
                if values.ndim:
                    values = values[
                        tuple(
                            slice(s.start, s.stop) if n > 1 else slice(None)
                            for n, s in zip(values.shape, spans)
                        )
                    ]
            table = table + coefficient * values
        return table

    # -- loops -------------------------------------------------------------------- #

    def _loop(self, frame: Frame, node: Sweep, demand: Demand) -> tuple[Needs, Demand]:
        """What a loop needs of the values around it, and the box it computes."""
        if node.result != 0:
            # What a loop notes of its checks comes with the array it computes.
            return [], demand
        inner = Frame(node.body, frame, frame.data)
        shape = frame.shape_of(node.initial[0])
        ordered = axes_in_order(node.body)
        while True:
            free = [span for axis, span in enumerate(demand.spans) if axis not in ordered]
            scalar = demand.over(())
            roots = [(node.body.results[0], demand)]
            checks = []
            for tripped, details in checks_of_loop(node.body) if self.with_checks else ():
                over = demand.over(free) if inner.shape_of(tripped) else scalar
                checks.append((tripped, over, details))
                roots += [(v, over if inner.shape_of(v) else scalar) for v in (tripped, *details)]
            boxes, captured = self.run(inner, roots)
            # The first parameter is the counter, and the second the array. A pass
            # that reads another cell of it needs that one computed, and so on.
            beyond = {
                axis: _RECURRENCE
                for asked in boxes.get(1, [])
                for axis, (span, held) in enumerate(zip(asked.spans, demand.spans))
                if not held.covers(span)
            }
            if not beyond:
                break
            demand = _with_whole(demand, beyond, shape)
        self.loops[replace(node, result=0)] = Loop(demand, inner, boxes, checks)
        needs = [(node.initial[0], demand), *((v, scalar) for v in node.initial[1:])]
        return [*needs, *captured], demand


def _is_known(frame: Frame, form: Affine, rule: Outside) -> bool:
    """Whether the positions ``form`` takes can be found now. Those a loop checks
    against its own array are left as they stand."""
    values = values_of(form)
    constant = all(frame.type_of(v).cadence == Cadence.CONSTANT for v in values)
    return constant and not (values and rule == "error")


def _table_reaches(table: np.ndarray, extent: int, demand: Demand) -> list[Reach]:
    """The unbroken runs of the positions of ``table`` that lie inside an axis."""
    spans = demand.spans
    inside = (table >= 0) & (table < extent)
    varying = [axis for axis, count in enumerate(table.shape) if count > 1]
    moving = [axis for axis in varying if spans[axis].every is None]
    every = spans[varying[0]].every if varying and not moving else None
    followed = [axis for axis in moving if spans[axis].slot is not None] or moving
    if followed:
        # The axis whose position the table keeps the fewest distances to.
        distances = {
            axis: table - _along(np.arange(spans[axis].start, spans[axis].stop), axis, table.ndim)
            for axis in followed
        }
        counts = {axis: np.unique(distances[axis][inside]) for axis in followed}
        axis = min(followed, key=lambda k: len(counts[k]))
        span, distance, found = spans[axis], distances[axis], counts[axis]
        if len(found) == 1 and inside.all():
            # This is what a tile away from the edges of the domain sees.
            low = int(found[0])
            return [Reach(span.moved(low), Affine.of(low, [(AxisPosition(axis), 1)]))]
        if demand.cells is not None and span.slot is not None:
            ends = [(int(d), int(d)) for d in found]
            if len(ends) > _MAX_DISTANCES:
                ends = [(int(found[0]), int(found[-1]))]
            others = tuple(k for k in range(table.ndim) if k != axis)
            reaches = []
            for low, high in ends:
                hit = (inside & (distance >= low) & (distance <= high)).any(axis=others)
                for first, last in unbroken_runs(np.flatnonzero(hit) + span.start):
                    reach = span.clipped(first, last).moved(low, high - low)
                    part = (axis, first, last)
                    reaches.append(Reach(reach.clipped(0, extent), None, table, part))
            return reaches
    return [Reach(Span(*run, every=every), None, table) for run in unbroken_runs(table[inside])]


# --------------------------------------------------------------------------- #
# Shapes and pieces
# --------------------------------------------------------------------------- #


def axes_in_order(body: Block) -> frozenset[int]:
    """The axes of the array a loop computes that it computes in order: a pass
    writes one position along each, and every position along the others."""
    frame = Frame(body)
    value = body.results[0]
    axes: set[int] = set()
    while isinstance(node := frame.node(value), WriteBlock):
        written, whole = body.type_of(node.value).shape, body.type_of(node.x).shape
        axes |= {
            axis
            for axis, start in enumerate(node.starts)
            if start != Affine(0) or written[axis] != whole[axis]
        }
        value = node.x
    return frozenset(axes)


def axis_groups(inner: Shape, outer: Shape) -> Iterator[tuple[list[int], list[int]]]:
    """The smallest groups of axes of two shapes that hold the same elements. An
    axis of extent 1 is in none."""
    if 0 in inner:
        return
    left = [axis for axis, extent in enumerate(inner) if extent != 1]
    right = [axis for axis, extent in enumerate(outer) if extent != 1]
    while left and right:
        a, b = [left.pop(0)], [right.pop(0)]
        while (x := prod(inner[k] for k in a)) != (y := prod(outer[k] for k in b)):
            if x < y:
                a.append(left.pop(0))
            else:
                b.append(right.pop(0))
        yield a, b


def _reshaped(inner: Shape, outer: Shape, spans: Sequence[Span]) -> list[Span]:
    """The spans of an array of shape ``inner`` that hold those of ``outer``."""
    found = [Span(0, extent) for extent in inner]
    for a, b in axis_groups(inner, outer):
        if len(a) == len(b) == 1:
            found[a[0]] = spans[b[0]]
        else:
            every = next((spans[k].every for k in b if spans[k].every), None)
            for axis in a:
                found[axis] = replace(found[axis], every=every)
    return found


#: A value made of pieces. A selection by whether a position lies in a box, which
#: is what the regions of an array are where it is read cell by cell, is one too.
Pieced = Union[Assemble, Concatenate, Select]


def is_pieced(node: Node, frame: Frame) -> TypeGuard[Pieced]:
    if isinstance(node, Select):
        return _selected_box(frame, node) is not None
    return isinstance(node, (Assemble, Concatenate))


def pieces_of(frame: Frame, node: Pieced, demand: Demand) -> Iterator[tuple[Box, ValueId, Demand]]:
    """The pieces of an array that lie in ``demand``, in order: the box each fills
    there, its value, and what is needed of it. A later piece overwrites an
    earlier one, and what it hides is not needed."""
    pieces = boxed_pieces(frame, node)
    for k, (box, start, value) in enumerate(pieces):
        visible: Box | None = tuple(
            (max(low, span.start), min(high, span.stop))
            for (low, high), span in zip(box, demand.spans)
        )
        for later, _, _ in pieces[k + 1 :]:
            visible = None if visible is None else _uncovered(visible, later)
        if visible is None:
            continue
        part = demand.over(s.clipped(*bounds) for s, bounds in zip(demand.spans, visible))
        if part.is_empty:
            continue
        filled = tuple(
            (span.start - held.start, span.stop - held.start)
            for span, held in zip(part.spans, demand.spans)
        )
        if frame.shape_of(value):
            yield filled, value, part.over(s.moved(-n) for s, n in zip(part.spans, start))
        else:
            yield filled, value, part.over(())


def boxed_pieces(frame: Frame, node: Pieced) -> list[tuple[Box, tuple[int, ...], ValueId]]:
    """The box each piece fills, the position its value starts at, and its value."""
    if isinstance(node, Assemble):
        return [(box, tuple(low for low, _ in box), value) for box, value in node.pieces]
    if isinstance(node, Select):
        box = _selected_box(frame, node)
        assert box is not None
        everything = tuple((0, extent) for extent in frame.shape_of(node.condition))
        start = (0,) * len(box)
        return [(everything, start, node.on_false), (box, start, node.on_true)]
    found = []
    first = 0
    for value in node.values:
        whole = [(0, extent) for extent in frame.shape_of(value)]
        whole[node.axis] = (first, first + frame.shape_of(value)[node.axis])
        first = whole[node.axis][1]
        found.append((tuple(whole), tuple(low for low, _ in whole), value))
    return found


def _selected_box(frame: Frame, node: Select) -> Box | None:
    """The box where ``node`` gives its first arm, if its condition is that a
    position lies in one."""
    condition = frame.node(node.condition)
    if not isinstance(condition, Unary) or condition.op != "not":
        return None
    outside = frame.node(condition.x)
    if not isinstance(outside, OutsideRange):
        return None
    box = [(0, extent) for extent in outside.shape]
    for form, extent in zip(outside.subscripts, outside.extents):
        if len(form.terms) != 1:
            return None
        term, coefficient = form.terms[0]
        if not isinstance(term, AxisPosition) or coefficient != 1:
            return None
        low, high = box[term.axis]
        box[term.axis] = max(low, -form.constant), min(high, extent - form.constant)
    return tuple(box)


def _uncovered(box: Box, cover: Box) -> Box | None:
    """``box`` without the end of it that ``cover`` hides, or ``None`` where that
    is all of it."""
    beyond = [k for k, (a, b) in enumerate(zip(box, cover)) if a[0] < b[0] or b[1] < a[1]]
    if not beyond:
        return None
    if len(beyond) > 1:
        return box
    axis = beyond[0]
    (start, stop), (low, high) = box[axis], cover[axis]
    if low <= start < high:
        start = high
    elif low < stop <= high:
        stop = low
    return (*box[:axis], (start, stop), *box[axis + 1 :])
