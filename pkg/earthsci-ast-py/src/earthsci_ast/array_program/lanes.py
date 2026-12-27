"""Restricts the program of a whole domain to a batch of lanes, each one cell or
one column whose place is known only when the program runs.

The walk starts from the derivatives at the lanes' own cells and asks each node
for its value at a :class:`Place` along each of its axes: the lane's own
coordinate along a lane set, a position that counts along an axis of the
result, or one computed when the program runs. What is asked for decides what is
computed, so a program never computes a derivative it does not return, and a
state is read at the lane's own cell or the program is refused.

A value read at several places along an axis inside each lane, such as the levels
of a column, is computed once over the whole axis and then read. Along any other
axis it is computed at the places themselves: that is what keeps the work of a
lane independent of the domain.
"""

from __future__ import annotations

from collections.abc import Callable, Generator, Iterable, Mapping, Sequence
from dataclasses import dataclass, replace
from functools import partial
from math import prod
from typing import NamedTuple, NoReturn, Union

import numpy as np

from ..compiler import CompilerRefusedRuleError
from ..error_handling import RANGE_BOX_INVALID
from ..errors import RangeRestrictionError
from .builder import Builder
from .demand import Frame, axes_in_order, axis_groups, boxed_pieces
from .nodes import (
    Affine,
    ArrayProgram,
    Assemble,
    AxisPosition,
    Binary,
    Block,
    Box,
    Broadcast,
    Compare,
    Concatenate,
    Constant,
    Convert,
    ElementType,
    Fold,
    Gather,
    IntegerValue,
    Node,
    Output,
    Outside,
    OutsideRange,
    PositionValue,
    ProgramError,
    ReadForcing,
    ReadLaneCoordinate,
    ReadParameter,
    ReadState,
    ReadTime,
    Reshape,
    RoundSubscript,
    Scan,
    ScatterFold,
    Select,
    Shape,
    StateBlock,
    Sweep,
    Transpose,
    Unary,
    ValueId,
    ValueType,
    WriteBlock,
    map_operands,
    operands,
)
from .names import column_major_strides
from .recurrences import checks_of_loop
from .targets import LaneTarget
from .verify import box_shape, verify

_ELEMENTWISE = (Unary, Binary, Compare, Select, Convert, RoundSubscript)


# --------------------------------------------------------------------------- #
# Places
# --------------------------------------------------------------------------- #


@dataclass(frozen=True, order=True)
class Axis:
    """An axis of the arrays a lane program computes. Number 0 is the lanes."""

    number: int
    extent: int


@dataclass(frozen=True)
class Coordinate:
    """The zero-based position of each lane along one lane set."""

    slot: int


@dataclass(frozen=True)
class Held:
    """A value of the lane program, with one axis of its shape for each of
    ``axes``, in order. It is the same along every axis it does not have."""

    value: ValueId
    axes: tuple[Axis, ...] = ()
    #: How many loops the block that computes it is inside.
    depth: int = 0


Term = Union[Axis, Coordinate, Held]


def _term_key(item: tuple[Term, int]) -> tuple[int, int, int]:
    term = item[0]
    if isinstance(term, Axis):
        return 0, term.number, term.extent
    if isinstance(term, Coordinate):
        return 1, term.slot, 0
    return 2, term.value, 0


@dataclass(frozen=True)
class Place:
    """A zero-based position: ``constant`` plus the sum of ``coefficient * term``."""

    constant: int
    terms: tuple[tuple[Term, int], ...] = ()

    @staticmethod
    def of(constant: int, terms: Iterable[tuple[Term, int]]) -> Place:
        total: dict[Term, int] = {}
        for term, coefficient in terms:
            total[term] = total.get(term, 0) + coefficient
        kept = [(term, c) for term, c in total.items() if c]
        return Place(constant, tuple(sorted(kept, key=_term_key)))

    def plus(self, other: Place, times: int = 1) -> Place:
        moved = ((term, c * times) for term, c in other.terms)
        return Place.of(self.constant + times * other.constant, (*self.terms, *moved))

    def shifted(self, by: int) -> Place:
        return Place(self.constant + by, self.terms)

    def held(self) -> list[Held]:
        return [term for term, _ in self.terms if isinstance(term, Held)]


Places = tuple[Place, ...]


def _at(term: Term) -> Place:
    return Place(0, ((term, 1),))


def _first_free(places: Iterable[Place]) -> int:
    """A number for a new axis: one more than those of the axes in ``places``."""
    numbers = [0]
    for place in places:
        for term, _ in place.terms:
            if isinstance(term, Axis):
                numbers.append(term.number)
            elif isinstance(term, Held):
                numbers += [axis.number for axis in term.axes]
    return 1 + max(numbers)


#: The lane sets along which the lanes that need a value are all at one position,
#: and that position: ``(slot, position)``. Inside a region of one cell, a read at
#: that cell is a read of the lane's own.
Facts = tuple[tuple[int, int], ...]


class Need(NamedTuple):
    """A value that is needed at one place along each of its axes."""

    value: ValueId
    places: Places = ()
    #: Which elements need it, a bool, where not all do.
    guard: Held | None = None
    #: What is known of those elements beyond what is known of the reader's.
    facts: Facts = ()


#: A computation that asks for the values it needs and is sent each of them. The
#: walk keeps those that wait in a list, because a sum of a thousand terms is a
#: thousand nodes deep.
Work = Generator[Need, Held, Held]
Key = tuple[ValueId, Places, Facts]


class _Site(NamedTuple):
    """A check made where a value is read."""

    reader: Key
    #: The number of the check in its block.
    check: int
    tripped: Held
    details: tuple[Held, ...]


class _Wider(Exception):
    """A pass of a loop reads other cells along an axis than those it computes."""

    def __init__(self, axis: int) -> None:
        self.axis = axis


# --------------------------------------------------------------------------- #
# The program
# --------------------------------------------------------------------------- #

#: For each state that fits the lanes, the lane set along each of its axes, as a
#: position in the target's sets, or ``None``.
LaneAxes = Mapping[str, tuple["int | None", ...]]


def restrict_to_lanes(
    program: ArrayProgram, axes: LaneAxes, target: LaneTarget, extents: Sequence[int]
) -> ArrayProgram:
    """The program that computes the derivatives at the cells of ``target``, whose
    sets have the numbers of members ``extents``.

    A state without an entry in ``axes`` is left out. Raises ``range_box_invalid``
    if a rule reads it or gives it a derivative other than zero, and
    ``compiler_refused_rule`` for a rule that reads a state at a cell that is not
    the lane's own.
    """
    lanes = _Lanes(program, axes, target, extents)
    builder = Builder()
    checks = [(check.tripped, check.details) for check in program.checks]
    part = _Part(lanes, Frame(program.body), builder, checks)
    outputs = []
    for block in program.inputs.state:
        pieces = [(o.box, o.value) for o in program.outputs if o.name == block.name]
        lanes.rule = f"equation D({block.name})"
        if block.name not in axes:
            if not all(_is_zero(program, value) for _, value in pieces):
                lanes.refuse_state(block.name, "computes")
            continue
        if pieces:
            value = part.derivative(axes[block.name], block.shape, pieces)
            box = tuple((0, extent) for extent in builder.shape_of(value))
            outputs.append(Output("derivative", block.name, value, box))
    for number, tripped, details in part.faults():
        check = program.checks[number]
        shown = [part.spread(d, tripped.axes) if d.axes else d.value for d in details]
        builder.check(check.code, check.rule, tripped.value, shown, check.template)
    inputs = replace(
        program.inputs,
        cells=True,
        time_per_lane=target.times == "per_lane",
        state=lanes.blocks(program.inputs.state),
        aux=lanes.blocks(program.inputs.aux),
    )
    restricted = builder.finish(target, inputs, outputs, program.rules)
    verify(restricted)
    return restricted


class _Lanes:
    """The lanes, and where they hold each state."""

    def __init__(
        self, program: ArrayProgram, axes: LaneAxes, target: LaneTarget, extents: Sequence[int]
    ) -> None:
        self.program = program
        self.axes = axes
        self.target = target
        self.extents = extents
        self.lane = Axis(0, target.capacity)
        #: The equation being restricted, for messages.
        self.rule = ""

    def blocks(self, whole: Sequence[StateBlock]) -> tuple[StateBlock, ...]:
        """The states that fit, in their order, with the lanes the fastest."""
        found = []
        offset = 0
        for block in whole:
            if block.name in self.axes:
                shape = self.shape(block.name, block.shape)
                strides = column_major_strides(shape)
                found.append(replace(block, shape=shape, offset=offset, strides=strides))
                offset += prod(shape)
        return tuple(found)

    def shape(self, name: str, whole: Shape) -> Shape:
        """The lanes, and the extents of the axes inside each."""
        inside = (extent for extent, slot in zip(whole, self.axes[name]) if slot is None)
        return self.target.capacity, *inside

    def refuse_state(self, name: str, does: str) -> NoReturn:
        """Refuse a rule that ``does`` something with a state that does not fit."""
        raise RangeRestrictionError(
            RANGE_BOX_INVALID,
            f"{self.rule} {does} '{name}', which does not fit lanes over "
            f"({', '.join(self.target.sets)}): each state of a lane has every lane set as an "
            "axis once, and in lanes of cells no other",
            variable=name,
        )

    def refuse_read(self, name: str, slot: int) -> NoReturn:
        raise CompilerRefusedRuleError(
            "jax",
            self.rule,
            f"it reads '{name}' along the lane set '{self.target.sets[slot]}' at a cell that is "
            "not the lane's own",
        )


def _is_zero(program: ArrayProgram, value: ValueId) -> bool:
    """Whether ``program`` gives ``value`` as zeros, whatever its inputs are."""
    frame = Frame(program.body)
    pending = [value]
    while pending:
        node = frame.node(pending.pop())
        if isinstance(node, Constant):
            if program.constants[node.index].array.any():
                return False
        elif isinstance(node, (Convert, Broadcast, Reshape, Transpose)):
            pending.append(node.x)
        elif isinstance(node, Unary) and node.op == "negate":
            pending.append(node.x)
        elif isinstance(node, Fold) and node.op == "add":
            pending += [node.x, node.seed]
        elif isinstance(node, Gather) and "error" not in node.outside:
            pending.append(node.x)
        elif isinstance(node, Select):
            pending += [node.on_true, node.on_false]
        elif isinstance(node, (Assemble, Concatenate)):
            pending += operands(node)
        else:
            return False
    return True


# --------------------------------------------------------------------------- #
# One block
# --------------------------------------------------------------------------- #


@dataclass
class _Loop:
    """The array that a loop carries, over the axes ``axes``."""

    #: Where along each axis of the whole array the lanes compute it.
    places: Places
    #: The axes it holds whole, by their number in the whole array.
    whole: Mapping[int, Axis]
    axes: tuple[Axis, ...]
    #: What reads the loop from the block around it.
    reader: Key
    #: The array after each write of a pass, by its value in the whole program.
    arrays: dict[ValueId, ValueId]


class _Part:
    """The values of one block of the whole program that the lanes need."""

    def __init__(
        self,
        lanes: _Lanes,
        frame: Frame,
        builder: Builder,
        checks: Sequence[tuple[ValueId, tuple[ValueId, ...]]],
        outer: _Part | None = None,
        loop: _Loop | None = None,
    ) -> None:
        self.lanes = lanes
        self.frame = frame
        self.builder = builder
        self.checks = checks
        self.outer = outer
        self.loop = loop
        self.depth: int = 0 if outer is None else outer.depth + 1
        self._own = len(frame.block.own_parameters)
        self._offset = len(frame.block.parameters)
        #: In the order they were finished, so that a value comes after all it needs.
        self._held: dict[Key, Held] = {}
        #: What needs each value, and under which condition.
        self._readers: dict[Key, dict[tuple[Key | None, Held | None], None]] = {}
        self._sites: list[_Site] = []
        self._of_state = self._find_state()
        self._fixed_reads = self._find_fixed_reads()

    # -- what the block holds ------------------------------------------------------ #

    def _find_state(self) -> list[bool]:
        """Whether each value of the block depends on a state."""
        block = self.frame.block
        found = [bool(p.shape) for p in block.own_parameters]
        if self.outer is not None:
            found += [self.outer._of_state[value] for value in block.captures]
        for node in block.nodes:
            own = isinstance(node, ReadState) or (
                isinstance(node, Sweep) and _reads_state(node.body)
            )
            found.append(own or any(found[value] for value in operands(node)))
        return found

    def _find_fixed_reads(self) -> dict[tuple[ValueId, int], set[int]]:
        """The constant positions each value is read at along each of its axes."""
        found: dict[tuple[ValueId, int], set[int]] = {}
        for node in self.frame.block.nodes:
            if isinstance(node, Gather):
                for axis, form in enumerate(node.subscripts):
                    if not form.terms:
                        found.setdefault((node.x, axis), set()).add(form.constant)
        return found

    # -- the walk ------------------------------------------------------------------- #

    def evaluate(self, need: Need, reader: Key | None = None) -> Held:
        """The value ``need`` asks for, computed with all that it needs in turn."""

        def asked() -> Work:
            return (yield need)

        return self._run(asked(), reader)

    def _run(self, work: Work, reader: Key | None) -> Held:
        waiting: list[tuple[Key | None, Work]] = [(reader, work)]
        facts = self.loop.reader[2] if self.loop is not None else ()
        answer: Held | None = None
        while True:
            key, work = waiting[-1]
            try:
                need = work.send(answer)  # type: ignore[arg-type]
            except StopIteration as done:
                waiting.pop()
                if not waiting:
                    return done.value
                assert key is not None
                answer = self._held[key] = done.value
                continue
            known = facts if key is None else key[2]
            wanted = need.value, need.places, tuple(sorted({*known, *need.facts}))
            answer = self._known(wanted, need.guard, key)
            if answer is None:
                waiting.append((wanted, self._compute(wanted)))

    def _known(self, wanted: Key, guard: Held | None, reader: Key | None) -> Held | None:
        """The value ``wanted`` if this block has it, or does not compute it."""
        value, places, facts = wanted
        if self.loop is not None and value in self.loop.arrays:
            return self._carried(value, places, _inside(places))
        if value < self._own:
            return Held(self.builder.own[value], depth=self.depth)
        if value < self._offset:
            return self._captured(value, places, facts)
        self._readers.setdefault(wanted, {})[reader, guard] = None
        return self._held.get(wanted)

    def _captured(self, value: ValueId, places: Places, facts: Facts) -> Held:
        """A value of the block around a loop. It cannot be computed there at a place
        that a pass of the loop computes, so it is computed along all of that axis."""
        assert self.outer is not None and self.loop is not None
        shape = self.frame.shape_of(value)
        moved = {
            axis: place
            for axis, place in enumerate(places)
            if any(held.depth > self.outer.depth for held in place.held())
        }
        asked, fresh = _whole_along(places, moved, shape)
        captured = self.frame.block.captures[value - self._own]
        held = self.outer.evaluate(Need(captured, asked, facts=facts), self.loop.reader)
        return self._along(held, {fresh[k]: (place, "inside") for k, place in moved.items()})

    def _compute(self, key: Key) -> Work:
        """The value of one node at a place along each of its axes."""
        value, places, facts = key
        node = self.frame.block.nodes[value - self._offset]
        kind = self.frame.type_of(value)
        if 0 in kind.shape:
            return self._number(0, kind.element_type)
        if isinstance(node, _ELEMENTWISE):
            return (yield from self._elementwise(node, places))
        if self.frame.is_whole(value):
            return self._gather(self._data(node, kind), places, _inside(places))
        if isinstance(node, ReadState):
            return self._state(node, places, _inside(places), facts)
        if isinstance(node, Gather):
            return (yield from self._read(key, node))
        if isinstance(node, PositionValue):
            return self._position((yield from self._placed(node.position, places)))
        if isinstance(node, OutsideRange):
            found = []
            for form in node.subscripts:
                found.append((yield from self._placed(form, places)))
            return self._outside(list(zip(found, node.extents)))
        if isinstance(node, Broadcast):
            inner = tuple(
                places[axis] if extent == node.shape[axis] else Place(0)
                for extent, axis in zip(self.frame.shape_of(node.x), node.axes)
            )
            return (yield Need(node.x, inner))
        if isinstance(node, Transpose):
            order = node.permutation
            return (yield Need(node.x, tuple(places[order.index(k)] for k in range(len(order)))))
        if isinstance(node, Reshape):
            return (yield from self._reshaped(node, places))
        if isinstance(node, (Assemble, Concatenate)):
            boxes = [(box, piece) for box, _, piece in boxed_pieces(self.frame, node)]
            return (yield from self._pieced(kind, boxes, places))
        if isinstance(node, Fold):
            return (yield from self._fold(node, places))
        if isinstance(node, Scan):
            return (yield from self._scan(node, places))
        if isinstance(node, ScatterFold):
            return (yield from self._scatter(node, places))
        if isinstance(node, Sweep) and node.result == 0:
            return (yield from self._sweep(key, node))
        if isinstance(node, (Constant, ReadForcing, ReadParameter)):
            return self._keep(self._data(node, kind))
        if isinstance(node, ReadTime):
            axes = (self.lanes.lane,) if self.lanes.target.times == "per_lane" else ()
            return self._keep(self.builder.add(node, ValueType(_extents(axes))), axes)
        raise ProgramError(f"no lane form for this node: {node}")

    # -- values ----------------------------------------------------------------------- #

    def _keep(self, value: ValueId, axes: tuple[Axis, ...] = ()) -> Held:
        return Held(value, axes, self.depth)

    def _number(self, value: float, element_type: ElementType) -> Held:
        return self._keep(self.builder.constant(value, element_type))

    def _data(self, node: Node | None, kind: ValueType) -> ValueId:
        """An array of data, or a number that is an input."""
        assert node is not None
        if isinstance(node, Constant):
            array = self.lanes.program.constants[node.index].array
            return self.builder.constant(array, kind.element_type)
        return self.builder.add(node, kind)

    def spread(self, held: Held, axes: tuple[Axis, ...]) -> ValueId:
        """``held`` with all of ``axes``, which hold its own."""
        own = [axes.index(axis) for axis in held.axes]
        return self.builder.broadcast(held.value, _extents(axes), own)

    def _combine(self, make: Callable[..., ValueId], *given: Held) -> Held:
        """``make`` of values brought to the same axes. One number stays one."""
        axes = _joined(held.axes for held in given)
        values = [self.spread(held, axes) if held.axes else held.value for held in given]
        return self._keep(make(*values), axes)

    def _elementwise(self, node: Node, places: Places) -> Work:
        given = []
        for value in operands(node):
            given.append((yield Need(value, places if self.frame.shape_of(value) else ())))

        def make(*values: ValueId) -> ValueId:
            left = iter(values)
            return self.builder.add(map_operands(node, lambda _: next(left)))

        return self._combine(make, *given)

    # -- positions ----------------------------------------------------------------------- #

    def _placed(self, form: Affine, places: Places) -> Generator[Need, Held, Place]:
        """What ``form`` is where the axes of its box are at ``places``."""
        total = Place(form.constant)
        for term, coefficient in form.terms:
            if isinstance(term, AxisPosition):
                place = places[term.axis]
            else:
                place = yield from self._integer(term.value, places)
            total = total.plus(place, coefficient)
        return total

    def _integer(self, value: ValueId, places: Places) -> Generator[Need, Held, Place]:
        """A value that a position is made of. One that is itself an index form stays
        one, so that a lane's own cell is still seen to be that."""
        if not self.frame.shape_of(value):
            places = ()
        if value >= self._offset:
            node = self.frame.block.nodes[value - self._offset]
            if isinstance(node, PositionValue):
                return (yield from self._placed(node.position, places))
        return _at((yield Need(value, places)))

    def _bounds(self, place: Place) -> tuple[int, int] | None:
        """The least and greatest position, or ``None`` for one that is computed."""
        low = high = place.constant
        for term, coefficient in place.terms:
            if isinstance(term, Held):
                return None
            extent = term.extent if isinstance(term, Axis) else self.lanes.extents[term.slot]
            reach = coefficient * (extent - 1)
            low, high = low + min(0, reach), high + max(0, reach)
        return low, high

    def _is_inside(self, place: Place, extent: int) -> bool:
        bounds = self._bounds(place)
        return bounds is not None and 0 <= bounds[0] and bounds[1] < extent

    def _axes_of(self, places: Iterable[Place]) -> tuple[Axis, ...]:
        found: list[tuple[Axis, ...]] = []
        for place in places:
            for term, _ in place.terms:
                if isinstance(term, Axis):
                    found.append((term,))
                else:
                    found.append(term.axes if isinstance(term, Held) else (self.lanes.lane,))
        return _joined(found)

    def _affine(self, place: Place, axes: tuple[Axis, ...]) -> Affine:
        """``place`` as an index form over a box with ``axes``."""
        terms: list = []
        for term, coefficient in place.terms:
            if isinstance(term, Axis):
                terms.append((AxisPosition(axes.index(term)), coefficient))
                continue
            if isinstance(term, Coordinate):
                kind = ValueType((self.lanes.lane.extent,), "int64")
                own = self.builder.add(ReadLaneCoordinate(term.slot), kind)
                term = self._keep(own, (self.lanes.lane,))
            value = self.spread(term, axes) if term.axes else term.value
            terms.append((IntegerValue(value), coefficient))
        return Affine.of(place.constant, terms)

    def _position(self, place: Place) -> Held:
        axes = self._axes_of([place])
        return self._keep(
            self.builder.position(self._affine(place, axes), _extents(axes), "int64"), axes
        )

    def _outside(self, places: Sequence[tuple[Place, int]]) -> Held:
        """Whether any of the places lies outside the extent given with it."""
        unsure = [(p, extent) for p, extent in places if not self._is_inside(p, extent)]
        if not unsure:
            return self._number(False, "bool")
        axes = self._axes_of(place for place, _ in unsure)
        forms = tuple(self._affine(place, axes) for place, _ in unsure)
        extents = tuple(extent for _, extent in unsure)
        return self._keep(self.builder.add(OutsideRange(forms, extents, _extents(axes))), axes)

    def _negated(self, held: Held) -> Held:
        return self._combine(partial(self.builder.unary, "not"), held)

    # -- reads ----------------------------------------------------------------------------- #

    def _gather(self, source: ValueId, places: Places, rules: Sequence[Outside]) -> Held:
        """The array ``source`` of the lane program at one place per axis."""
        axes = self._axes_of(places)
        shape = self.builder.shape_of(source)
        if places == tuple(_at(axis) for axis in axes) and shape == _extents(axes):
            return self._keep(source, axes)
        proved: list[Outside] = []
        for place, extent, rule in zip(places, shape, rules):
            if self._is_inside(place, extent):
                rule = "inside"
            elif rule == "inside" and self._bounds(place) is not None:
                # Only a lane whose value is not used is outside.
                rule = "clamp"
            proved.append(rule)
        forms = tuple(self._affine(place, axes) for place in places)
        return self._keep(
            self.builder.add(Gather(source, forms, tuple(proved), _extents(axes))), axes
        )

    def _along(self, held: Held, moved: Mapping[Axis, tuple[Place, Outside]]) -> Held:
        """``held`` with each axis in ``moved`` read at a place."""
        if not any(axis in moved for axis in held.axes):
            return held
        read = [moved.get(axis, (_at(axis), "inside")) for axis in held.axes]
        return self._gather(
            held.value, tuple(place for place, _ in read), [rule for _, rule in read]
        )

    def _state(
        self, node: ReadState, places: Places, rules: Sequence[Outside], facts: Facts
    ) -> Held:
        """A state, which each lane holds at its own cell only."""
        lanes = self.lanes
        if node.name not in lanes.axes:
            lanes.refuse_state(node.name, "reads")
        blocks = (*lanes.program.inputs.state, *lanes.program.inputs.aux)
        whole, element_type = next(
            (block.shape, block.element_type) for block in blocks if block.name == node.name
        )
        read: list[tuple[Place, Outside]] = [(_at(lanes.lane), "inside")]
        for slot, extent, place, rule in zip(lanes.axes[node.name], whole, places, rules):
            if slot is None:
                read.append((place, rule))
                continue
            bounds = self._bounds(place)
            fixed = (0, 0) if extent == 1 else None
            for along, position in facts:
                if along == slot:
                    fixed = position, position
            if place == _at(Coordinate(slot)) or (fixed is not None and bounds == fixed):
                continue
            if rule == "ghost" and bounds and (bounds[1] < 0 or bounds[0] >= extent):
                return self._number(0.0, element_type)
            lanes.refuse_read(node.name, slot)
        source = self.builder.add(node, ValueType(lanes.shape(node.name, whole), element_type))
        return self._gather(source, tuple(p for p, _ in read), [rule for _, rule in read])

    def _read(self, key: Key, node: Gather) -> Work:
        """A gather, and the checks of where it reads."""
        found = []
        for form in node.subscripts:
            found.append((yield from self._placed(form, key[1])))
        places = tuple(found)
        if "error" in node.outside:
            yield from self._watch(key, node, places)
        if self.loop is not None and node.x in self.loop.arrays:
            return self._carried(node.x, places, node.outside)
        source = self.frame.node(node.x)
        if self.frame.is_whole(node.x):
            data = self._data(source, self.frame.type_of(node.x))
            return self._gather(data, places, node.outside)
        if isinstance(source, ReadState):
            return self._state(source, places, node.outside, key[2])
        return (yield from self._computed(node.x, places, node.outside))

    def _is_direct(self, x: ValueId, axis: int, place: Place, rule: Outside) -> bool:
        """Whether an array that is computed is computed at ``place`` itself, not
        along all of ``axis`` and then read."""
        extent = self.frame.shape_of(x)[axis]
        if self._bounds(place) == (0, 0) and extent == 1:
            return True
        term = place.terms[0][0] if place.terms else None
        if isinstance(term, Axis) and term.extent == extent and place == _at(term):
            return True
        if rule in ("clamp", "periodic") and not self._is_inside(place, extent):
            return False
        if not place.terms:
            # An array of coefficients, say, that is read element by element.
            return 4 * len(self._fixed_reads.get((x, axis), ())) < extent
        if set(self._axes_of([place])) <= {self.lanes.lane}:
            return True
        only_axes = all(isinstance(term, Axis) for term, _ in place.terms)
        return not only_axes and not self._of_state[x]

    def _computed(self, x: ValueId, places: Places, rules: Sequence[Outside]) -> Work:
        """An array that the program computes, at one place per axis."""
        shape = self.frame.shape_of(x)
        element_type = self.frame.type_of(x).element_type
        moved = {}
        masks: dict[Outside, list[tuple[Place, int]]] = {"ghost": [], "error": []}
        for axis, (place, rule) in enumerate(zip(places, rules)):
            if not self._is_direct(x, axis, place, rule):
                moved[axis] = place
            elif rule in masks and not self._is_inside(place, shape[axis]):
                masks[rule].append((place, shape[axis]))
        guard = None
        unsure = [*masks["ghost"], *masks["error"]]
        if unsure:
            guard = self._negated(self._outside(unsure))
        asked, fresh = _whole_along(places, moved, shape)
        held = yield Need(x, asked, guard)
        for axis, place in moved.items():
            # What does not vary along an axis still ends where the axis does.
            rule = rules[axis]
            if fresh[axis] not in held.axes and rule in masks:
                masks[rule].append((place, shape[axis]))
        held = self._along(held, {fresh[k]: (place, rules[k]) for k, place in moved.items()})
        for rule, given in masks.items():
            outside = [(p, extent) for p, extent in given if not self._is_inside(p, extent)]
            if outside:
                is_nan = rule == "error" and element_type in ("float64", "float32")
                fill = self._number(np.nan if is_nan else 0, element_type)
                held = self._combine(self.builder.select, self._outside(outside), fill, held)
        return held

    # -- arrays made of pieces ----------------------------------------------------------------- #

    def derivative(
        self, slots: Sequence[int | None], shape: Shape, pieces: Sequence[tuple[Box, ValueId]]
    ) -> ValueId:
        """The derivative of a state at the lanes' cells, over the axes inside each."""
        places = []
        axes = [self.lanes.lane]
        for slot, extent in zip(slots, shape):
            if slot is None:
                axes.append(Axis(len(axes), extent))
                places.append(_at(axes[-1]))
            else:
                places.append(_at(Coordinate(slot)))
        element_type = self.frame.type_of(pieces[0][1]).element_type
        work = self._pieced(ValueType(shape, element_type), pieces, tuple(places))
        return self.spread(self._run(work, None), tuple(axes))

    def _pieced(
        self, kind: ValueType, pieces: Sequence[tuple[Box, ValueId]], places: Places
    ) -> Work:
        """Zeros with each piece written over its box in order, at ``places``. Along
        an axis that is wanted whole the pieces are put side by side, and along any
        other the place decides which of them is read."""
        whole = {
            k: axis
            for k, axis in enumerate(_whole_axes(places))
            if axis is not None and axis.extent == kind.shape[k]
        }
        found: list[tuple[tuple[tuple[Place, int], ...], Box, Held]] = []
        for box, value in reversed(pieces):
            if 0 in box_shape(box):
                continue
            hits = [
                (places[k].shifted(-low), high - low)
                for k, (low, high) in enumerate(box)
                if k not in whole
            ]
            if any(self._misses(place, extent) for place, extent in hits):
                continue
            unsure = tuple((p, extent) for p, extent in hits if not self._is_inside(p, extent))
            inner = tuple(
                _at(Axis(whole[k].number, high - low)) if k in whole else places[k].shifted(-low)
                for k, (low, high) in enumerate(box)
            )
            guard = self._negated(self._outside(unsure)) if unsure else None
            facts = tuple(
                (slot, -place.constant)
                for place, extent in unsure
                if extent == 1 and (slot := _lane_set_of(place)) is not None
            )
            asked = inner if self.frame.shape_of(value) else ()
            held = yield Need(value, asked, guard, facts)
            filled = tuple(box[k] for k in whole)
            found.append((unsure, filled, held))
            if not unsure and filled == tuple((0, axis.extent) for axis in whole.values()):
                # It hides all that come before it.
                break
        return self._written_over(kind, list(whole.values()), found[::-1])

    def _misses(self, place: Place, extent: int) -> bool:
        bounds = self._bounds(place)
        return bounds is not None and (bounds[1] < 0 or bounds[0] >= extent)

    def _written_over(
        self,
        kind: ValueType,
        whole: Sequence[Axis],
        pieces: Sequence[tuple[tuple[tuple[Place, int], ...], Box, Held]],
    ) -> Held:
        """``pieces`` written in order, each where the places given with it lie inside
        their extents, over its box of the axes ``whole``."""
        result = self._number(0, kind.element_type)
        everything = tuple((0, axis.extent) for axis in whole)
        start = 0
        while start < len(pieces):
            unsure = pieces[start][0]
            stop = start + 1
            while whole and stop < len(pieces) and pieces[stop][0] == unsure:
                stop += 1
            group = [(box, held) for _, box, held in pieces[start:stop]]
            start = stop
            covered = np.zeros([axis.extent for axis in whole], dtype=bool)
            for box, _ in group:
                covered[tuple(slice(*bounds) for bounds in box)] = True
            if len(group) == 1 and group[0][0] == everything:
                value = group[0][1]
            else:
                if not unsure and not covered.all():
                    group = [(everything, result), *group]
                value = self._side_by_side(whole, group)
            if unsure:
                hit = self._negated(self._outside(unsure))
                if not covered.all():
                    axes = tuple(sorted(whole))
                    order = [list(whole).index(axis) for axis in axes]
                    mask = self._keep(self.builder.constant(covered.transpose(order), "bool"), axes)
                    hit = self._combine(partial(self.builder.binary, "and"), hit, mask)
                value = self._combine(self.builder.select, hit, value, result)
            result = value
        return result

    def _side_by_side(self, whole: Sequence[Axis], pieces: Sequence[tuple[Box, Held]]) -> Held:
        """Pieces assembled along the axes ``whole``. Each has axes of the same
        numbers and of the extents of its box."""
        numbers = {axis.number: k for k, axis in enumerate(whole)}
        others = _joined(
            tuple(axis for axis in held.axes if axis.number not in numbers) for _, held in pieces
        )
        axes = tuple(sorted((*others, *whole)))
        placed = []
        for box, held in pieces:
            extents = [
                box[numbers[axis.number]] if axis.number in numbers else (0, axis.extent)
                for axis in axes
            ]
            own = tuple(Axis(axis.number, b - a) for axis, (a, b) in zip(axes, extents))
            value = self.spread(held, own) if held.axes else held.value
            placed.append((tuple(extents), value))
        return self._keep(self.builder.add(Assemble(_extents(axes), tuple(placed))), axes)

    # -- shapes, folds and scatters ---------------------------------------------------------------- #

    def _leading(self, held: Held, first: Axis, rest: tuple[Axis, ...]) -> ValueId:
        """``held`` with the axis ``first``, which has the greatest number, in front of
        ``rest``."""
        value = self.spread(held, (*rest, first))
        if not rest:
            return value
        return self.builder.add(Transpose(value, (len(rest), *range(len(rest)))))

    def _trailing(self, value: ValueId, first: Axis, rest: tuple[Axis, ...]) -> Held:
        """What :meth:`_leading` moved, moved back."""
        if rest:
            value = self.builder.add(Transpose(value, (*range(1, len(rest) + 1), 0)))
        return self._keep(value, (*rest, first))

    def _seed(self, seed: Held, rest: tuple[Axis, ...]) -> ValueId:
        return self.spread(seed, rest) if seed.axes else seed.value

    def _fold(self, node: Fold, places: Places) -> Work:
        terms = Axis(_first_free(places), self.frame.shape_of(node.x)[0])
        seed = yield Need(node.seed, places if self.frame.shape_of(node.seed) else ())
        if not terms.extent:
            return seed
        x = yield Need(node.x, (_at(terms), *places))
        rest = tuple(axis for axis in _joined([x.axes, seed.axes]) if axis != terms)
        moved = self._leading(x, terms, rest)
        return self._keep(self.builder.add(Fold(node.op, moved, self._seed(seed, rest))), rest)

    def _scan(self, node: Scan, places: Places) -> Work:
        axis = Axis(_first_free(places), self.frame.shape_of(node.x)[0])
        seed = yield Need(node.seed, places[1:] if self.frame.shape_of(node.seed) else ())
        x = yield Need(node.x, (_at(axis), *places[1:]))
        rest = tuple(a for a in _joined([x.axes, seed.axes]) if a != axis)
        moved = replace(node, x=self._leading(x, axis, rest), seed=self._seed(seed, rest))
        held = self._trailing(self.builder.add(moved), axis, rest)
        return self._along(held, {axis: (places[0], "inside")})

    def _scatter(self, node: ScatterFold, places: Places) -> Work:
        terms = Axis(_first_free(places), self.frame.shape_of(node.updates)[0])
        groups = Axis(terms.number, node.size)
        seed = yield Need(node.seed, places[1:] if self.frame.shape_of(node.seed) else ())
        updates = yield Need(node.updates, (_at(terms), *places[1:]))
        positions = yield Need(node.positions, (_at(terms),))
        admitted = yield Need(node.admitted, (_at(terms),))
        if self.lanes.lane in (*positions.axes, *admitted.axes):
            raise CompilerRefusedRuleError(
                "jax",
                self.lanes.rule,
                "it folds terms into groups that are not the same for every lane",
            )
        rest = tuple(a for a in _joined([updates.axes, seed.axes]) if a != terms)
        folded = ScatterFold(
            node.op,
            node.size,
            self.spread(positions, (terms,)),
            self._leading(updates, terms, rest),
            self.spread(admitted, (terms,)),
            self._seed(seed, rest),
        )
        held = self._trailing(self.builder.add(folded), groups, rest)
        return self._along(held, {groups: (places[0], "inside")})

    def _reshaped(self, node: Reshape, places: Places) -> Work:
        """Axes that stay as they are pass their places on. Those that are cut or
        joined are computed whole."""
        shape = self.frame.shape_of(node.x)
        inner = [Place(0)] * len(shape)
        number = _first_free(places)
        changed: list[tuple[list[Axis], dict[Axis, Place]]] = []
        for own, given in axis_groups(shape, node.shape):
            if len(own) == len(given) == 1:
                inner[own[0]] = places[given[0]]
                continue
            before = [Axis(number + k, shape[axis]) for k, axis in enumerate(own)]
            after = {
                Axis(number + k, node.shape[axis]): places[axis] for k, axis in enumerate(given)
            }
            number += max(len(own), len(given))
            for axis, place in zip(own, before):
                inner[axis] = _at(place)
            changed.append((before, after))
        held = yield Need(node.x, tuple(inner))
        # An array that does not vary along any axis of a group does not after it.
        changed = [(b, a) for b, a in changed if any(axis in held.axes for axis in b)]
        if not changed:
            return held
        made = [axis for before, _ in changed for axis in before]
        rest = tuple(axis for axis in held.axes if axis not in made)
        value = self.spread(held, (*rest, *made))
        axes = (*rest, *(axis for _, after in changed for axis in after))
        held = self._keep(self.builder.reshape(value, _extents(axes)), axes)
        moved = {axis: place for _, after in changed for axis, place in after.items()}
        return self._along(held, {axis: (place, "inside") for axis, place in moved.items()})

    # -- checks ----------------------------------------------------------------------------------------- #

    def _watch(self, key: Key, node: Gather, places: Places) -> Generator[Need, Held, None]:
        """Note the checks of a read whose places may lie outside its array."""
        shape = self.frame.shape_of(node.x)
        for number, (tripped, details) in enumerate(self.checks):
            outside = self._checked(tripped)
            if not isinstance(outside, OutsideRange) or outside.shape != node.shape:
                continue
            reads = zip(node.subscripts, shape, node.outside, places)
            wanted = outside.subscripts[0], outside.extents[0], "error"
            unsure = [p for *read, p in reads if tuple(read) == wanted]
            if not unsure or self._is_inside(unsure[0], outside.extents[0]):
                continue
            box = key[1]
            failed = yield Need(tripped, box if self.frame.shape_of(tripped) else ())
            shown = []
            for value in details:
                shown.append((yield Need(value, box if self.frame.shape_of(value) else ())))
            self._sites.append(_Site(key, number, failed, tuple(shown)))

    def _checked(self, tripped: ValueId) -> Node | None:
        """The read or the loop a check is about: it comes first, and the conditions
        it is under after it."""
        node = self.frame.node(tripped)
        while isinstance(node, Binary):
            node = self.frame.node(node.x)
        return node

    def faults(self) -> list[tuple[int, Held, tuple[Held, ...]]]:
        """The number of each check that a lane can fail, where it does, and what its
        message shows. A lane does not fail one of a value that it does not use."""
        reached = self._reached({site.reader for site in self._sites})
        found = []
        for site in self._sites:
            guard = reached[site.reader]
            tripped = site.tripped
            if guard is not None:
                tripped = self._combine(partial(self.builder.binary, "and"), tripped, guard)
            axes = _joined([(self.lanes.lane,), tripped.axes, *(d.axes for d in site.details)])
            tripped = self._keep(self.spread(tripped, axes), axes)
            found.append((site.check, tripped, site.details))
        return found

    def _reached(self, wanted: set[Key]) -> dict[Key, Held | None]:
        """Where each of ``wanted`` is used, or ``None`` for everywhere."""
        needed = set(wanted)
        pending = list(wanted)
        while pending:
            for reader, _ in self._readers[pending.pop()]:
                if reader is not None and reader not in needed:
                    needed.add(reader)
                    pending.append(reader)
        reached: dict[Key, Held | None] = {}
        both, either = (partial(self.builder.binary, op) for op in ("and", "or"))
        # Each value after those that read it.
        for key in reversed(self._held):
            if key not in needed:
                continue
            uses: dict[Held | None, None] = {}
            for reader, guard in self._readers[key]:
                used = None if reader is None else reached[reader]
                if used is not None and guard is not None:
                    guard = self._combine(both, used, guard)
                uses[used if guard is None else guard] = None
            if None in uses:
                reached[key] = None
                continue
            first, *others = (used for used in uses if used is not None)
            for other in others:
                first = self._combine(either, first, other)
            reached[key] = first
        return reached

    # -- loops --------------------------------------------------------------------------------------------- #

    def _sweep(self, key: Key, node: Sweep) -> Work:
        """The array a loop computes. Along the axes that no pass reads another cell
        of, it is computed at the lanes' places only."""
        whole = set(axes_in_order(node.body))
        while True:
            try:
                return (yield from self._loop_over(key, node, whole))
            except _Wider as found:
                if found.axis in whole:
                    raise ProgramError(f"a loop reads its array in no known way: {node}") from None
                whole.add(found.axis)

    def _loop_over(self, key: Key, node: Sweep, whole: set[int]) -> Work:
        builder, lane = self.builder, self.lanes.lane
        places = key[1]
        shape = self.frame.shape_of(node.initial[0])
        asked, fresh = _whole_along(places, whole, shape)
        axes = _joined([(lane,), self._axes_of(asked)])
        start = yield Need(node.initial[0], asked)
        initial = [self.spread(start, axes)]
        for value in node.initial[1:]:
            initial.append(self.spread((yield Need(value)), (lane,)))
        own = [ValueType((), "int64"), *(builder.type_of(value) for value in initial)]
        with builder.subblock(own) as body:
            loop = _Loop(asked, fresh, axes, key, {1: body.own[1]})
            checks = checks_of_loop(node.body)
            inner = _Part(self.lanes, Frame(node.body, self.frame), body, checks, self, loop)
            cells = inner.passed(node.body.results[0])
            block = body.close([cells, *inner.recorded(body.own[2:])])
        found = replace(node, initial=tuple(initial), body=block, result=0)
        carried = [
            self._keep(builder.add(replace(found, result=k)), axes if k == 0 else (lane,))
            for k in range(len(initial))
        ]
        self._note_loop(key, node, carried)
        # It is read where it was asked for, from where it was computed.
        return self._along(carried[0], {fresh[k]: (places[k], "inside") for k in whole})

    def _note_loop(self, key: Key, node: Sweep, carried: Sequence[Held]) -> None:
        """Note the checks of the whole program that report what this loop recorded."""
        for number, (tripped, details) in enumerate(self.checks):
            source = self._checked(tripped)
            if not isinstance(source, Sweep) or replace(source, result=0) != node:
                continue
            chosen = self.frame.node(tripped)
            assert isinstance(chosen, Binary)
            compared = self.frame.node(chosen.y)
            assert isinstance(compared, Compare)
            which = self.frame.node(compared.y)
            while isinstance(which, Convert):
                which = self.frame.node(which.x)
            assert isinstance(which, Constant)
            own = int(self.lanes.program.constants[which.index].array)
            is_it = self._combine(
                partial(self.builder.compare, "equal"), carried[2], self._number(own, "int64")
            )
            failed = self._combine(partial(self.builder.binary, "and"), carried[1], is_it)
            shown = []
            for value in details:
                read = self.frame.node(value)
                assert isinstance(read, Sweep)
                shown.append(carried[read.result])
            self._sites.append(_Site(key, number, failed, tuple(shown)))

    def _carried(self, value: ValueId, places: Places, rules: Sequence[Outside]) -> Held:
        """The array of the loop around, after the write ``value``."""
        loop = self.loop
        assert loop is not None
        moved = {}
        for k, (place, rule) in enumerate(zip(places, rules)):
            if k in loop.whole:
                moved[loop.whole[k]] = (place, rule)
            elif place != loop.places[k]:
                raise _Wider(k)
        return self._along(Held(loop.arrays[value], loop.axes, self.depth), moved)

    def passed(self, result: ValueId) -> ValueId:
        """The carried array after a pass that writes ``result``."""
        loop, block = self.loop, self.frame.block
        assert loop is not None
        in_order = axes_in_order(block)
        writes = []
        while isinstance(node := self.frame.node(result), WriteBlock):
            writes.append((result, node))
            result = node.x
        array = loop.arrays[result]
        for value, node in reversed(writes):
            places = tuple(
                Place(0) if k in in_order else place for k, place in enumerate(loop.places)
            )
            held = self.evaluate(Need(node.value, places))
            ordered = {loop.whole[k]: k for k in in_order}
            axes = tuple(axis for axis in loop.axes if axis not in ordered)
            cells = self.builder.reshape(
                self.spread(held, axes),
                tuple(1 if axis in ordered else axis.extent for axis in loop.axes),
            )
            starts = []
            for axis in loop.axes:
                start = Place(0)
                if axis in ordered:
                    start = self._start(node.starts[ordered[axis]])
                starts.append(self._affine(start, ()))
            array = self.builder.add(WriteBlock(array, cells, tuple(starts)))
            loop.arrays[value] = array
        return array

    def _start(self, form: Affine) -> Place:
        """A position that is the same for every cell of a pass."""
        total = Place(form.constant)
        for term, coefficient in form.terms:
            assert isinstance(term, IntegerValue)
            total = total.plus(_at(self.evaluate(Need(term.value))), coefficient)
        return total

    def recorded(self, carried: Sequence[ValueId]) -> list[ValueId]:
        """The first check each lane failed so far: whether there is one, its number
        and its details."""
        builder = self.builder
        failed, number, *details = carried
        row = (self.lanes.lane.extent,)
        for which, tripped, shown in self.faults():
            count = prod(_extents(tripped.axes)[1:])
            flat = (*row, count)

            def by_lane(held: Held) -> ValueId:
                return builder.reshape(self.spread(held, tripped.axes), flat)

            none = builder.constant(count, "int64")
            cells = builder.add(Transpose(by_lane(tripped), (1, 0)))
            ordinal = builder.position(_axis_form(0), (count, *row), "int64")
            first = builder.add(Fold("minimum", builder.select(cells, ordinal, none), none))
            new = builder.binary(
                "and", builder.compare("less", first, none), builder.unary("not", failed)
            )
            at = _axis_form(0), Affine.of(0, [(IntegerValue(first), 1)])
            for k, held in enumerate(shown):
                value = builder.add(Gather(by_lane(held), at, ("inside", "clamp"), row))
                details[k] = builder.select(new, value, details[k])
            number = builder.select(new, builder.constant(which, "int64"), number)
            failed = builder.binary("or", failed, new)
        return [failed, number, *details]


# --------------------------------------------------------------------------- #
# Helpers
# --------------------------------------------------------------------------- #


def _axis_form(axis: int) -> Affine:
    return Affine.of(0, [(AxisPosition(axis), 1)])


def _extents(axes: Iterable[Axis]) -> Shape:
    return tuple(axis.extent for axis in axes)


def _joined(groups: Iterable[tuple[Axis, ...]]) -> tuple[Axis, ...]:
    return tuple(sorted({axis for axes in groups for axis in axes}))


def _inside(places: Places) -> tuple[Outside, ...]:
    return tuple("inside" for _ in places)


def _whole_axes(places: Places) -> list[Axis | None]:
    """The axis that each place runs along from its first position on, where no
    other place does."""
    used = [
        axis
        for place in places
        for term, _ in place.terms
        for axis in ((term,) if isinstance(term, Axis) else getattr(term, "axes", ()))
    ]
    found: list[Axis | None] = []
    for place in places:
        term = place.terms[0][0] if len(place.terms) == 1 else None
        alone = isinstance(term, Axis) and place == _at(term) and used.count(term) == 1
        found.append(term if alone and isinstance(term, Axis) else None)
    return found


def _whole_along(
    places: Places, moved: Iterable[int], shape: Shape
) -> tuple[Places, dict[int, Axis]]:
    """``places`` with a new axis along each of ``moved``, and those axes."""
    moved = sorted(moved)
    number = _first_free(place for k, place in enumerate(places) if k not in moved)
    fresh = {k: Axis(number + n, shape[k]) for n, k in enumerate(moved)}
    return tuple(_at(fresh[k]) if k in fresh else p for k, p in enumerate(places)), fresh


def _lane_set_of(place: Place) -> int | None:
    """The lane set along which ``place`` moves with the lane's own cell."""
    if len(place.terms) == 1:
        term, coefficient = place.terms[0]
        if isinstance(term, Coordinate) and coefficient == 1:
            return term.slot
    return None


def _reads_state(body: Block) -> bool:
    return any(
        isinstance(node, ReadState) or (isinstance(node, Sweep) and _reads_state(node.body))
        for node in body.nodes
    )
