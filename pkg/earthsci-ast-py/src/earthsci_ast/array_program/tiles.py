"""Restricts the program of a whole domain to one tile of it.

A tile computes the cells it owns from arrays that hold the cells of its storage
box. :mod:`.demand` finds what its cells need of each value of the program, and
each value is then computed over those boxes only.

Where a tile lies is an argument of its program, the origin: the global position
of its first storage cell. A position that both sides of a read count from the
origin does not depend on it, so two tiles that see the same thing have the same
program. What a tile sees only where it lies, such as the edge of the domain or
the seam of a periodic axis, is part of its program.
"""

from __future__ import annotations

from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass, replace

import numpy as np

from ..error_handling import RANGE_GLOBAL_LOCALITY, RANGE_HALO_INSUFFICIENT
from ..errors import RangeRestrictionError
from .builder import Builder
from .constants import ConstantEvaluator
from .demand import (
    Boxes,
    ConstantValues,
    Demand,
    DemandWalk,
    Frame,
    Loop,
    Needs,
    Reach,
    Span,
    is_pieced,
    pieces_of,
)
from .names import state_blocks
from .nodes import (
    Affine,
    ArrayProgram,
    Assemble,
    AxisPosition,
    Binary,
    Broadcast,
    Check,
    Constant,
    Gather,
    IntegerValue,
    Node,
    Output,
    Outside,
    OutsideRange,
    PositionValue,
    ProgramError,
    ReadOrigin,
    ReadState,
    Reshape,
    Shape,
    Sweep,
    ValueId,
    ValueType,
    map_operands,
)
from .recurrences import record_first_fault
from .scope import add_affine, affine_bounds, scale_affine, shift_affine
from .targets import TileAxis, TileTarget
from .verify import verify

Extent = tuple[int, int]


# --------------------------------------------------------------------------- #
# What is cut
# --------------------------------------------------------------------------- #


@dataclass(frozen=True)
class CutAxis:
    """An axis of a state along a cut index set, or along the faces between its
    cells, of which there is one more."""

    #: The number of the cut.
    slot: int
    #: The index set of the state's axis.
    index_set: str
    is_face: bool = False


#: For each state, what cuts each of its axes, if anything does.
CutAxes = Mapping[str, tuple["CutAxis | None", ...]]


@dataclass(frozen=True)
class TileCut:
    """How one cut index set lies on a tile. Ranges of cells are zero-based
    ``(start, stop)`` pairs, and those of storage may leave the domain."""

    index_set: str
    extent: int
    owned: Extent
    storage: Extent
    period: int | None = None

    def owned_along(self, axis: CutAxis) -> Extent:
        """A cell owns the face below it, and the last cell the one above it too."""
        start, stop = self.owned
        return start, stop + (axis.is_face and stop == self.extent)

    def stored_along(self, axis: CutAxis) -> Extent:
        start, stop = self.storage
        return start, stop + axis.is_face

    def _images(self) -> tuple[int, ...]:
        """How far away the cells lie that hold the same value."""
        return (0,) if self.period is None else (0, self.period, -self.period)

    def image(self, axis: CutAxis, span: Extent) -> int | None:
        """How far from the positions ``span`` storage holds all of them."""
        start, stop = self.stored_along(axis)
        for distance in self._images():
            if start <= span[0] + distance and span[1] + distance <= stop:
                return distance
        return None

    def stored(self, axis: CutAxis, span: Extent) -> tuple[np.ndarray, np.ndarray]:
        """Where storage holds each of the positions ``span``, and which it does
        not. For those, the nearest position where it could."""
        start, stop = self.stored_along(axis)
        places = np.arange(*span) + np.array(self._images())[:, None]
        away = np.maximum(np.maximum(start - places, places - (stop - 1)), 0)
        nearest = away.argmin(axis=0)[None]
        found = np.take_along_axis(places, nearest, 0)[0]
        return found, np.take_along_axis(away, nearest, 0)[0] > 0


def _output_demands(
    program: ArrayProgram, axes: CutAxes, ranges: Mapping[tuple[str, int], Extent]
) -> Iterator[tuple[Output, Demand]]:
    """Each output with the part of its value that fills ``ranges``, the ranges of
    a state along its cut axes."""
    for output in program.outputs:
        spans = []
        for k, ((start, stop), cut) in enumerate(zip(output.box, axes[output.name])):
            span = Span(start, stop, None if cut is None else cut.slot)
            spans.append(span.clipped(*ranges.get((output.name, k), (start, stop))).moved(-start))
        yield output, Demand(tuple(spans), output.name)


def _refuse_every(node: ReadState, axis: CutAxis, span: Span, demand: Demand) -> None:
    if span.every is not None:
        raise RangeRestrictionError(
            RANGE_GLOBAL_LOCALITY,
            f"the derivative of '{demand.rule}' reads '{node.name}' along all of the cut index "
            f"set '{axis.index_set}', through {span.every}",
            variable=node.name,
            index_set=axis.index_set,
        )


# --------------------------------------------------------------------------- #
# How far an operator reaches
# --------------------------------------------------------------------------- #


def reach_across(
    program: ArrayProgram,
    axes: CutAxes,
    periods: Sequence[int | None],
    evaluate: ConstantEvaluator,
) -> dict[tuple[str, str], tuple[int, int]]:
    """How many positions below and above its own an output cell reads, for each
    state the program reads and each of its cut index sets. A periodic axis is
    read the short way round."""
    read = {
        node.name
        for block in _blocks(program)
        for node in block.nodes
        if isinstance(node, ReadState)
    }
    reach = {(name, axis.index_set): (0, 0) for name in read for axis in axes[name] if axis}
    constants = ConstantValues(program, evaluate)
    for slot, period in enumerate(periods):

        def note(node: ReadState, demand: Demand) -> None:
            for span, axis in zip(demand.spans, axes[node.name]):
                if axis is None or axis.slot != slot:
                    continue
                _refuse_every(node, axis, span, demand)
                assert demand.cells is not None
                low, high = span.offsets
                if span.slot is None:
                    low = span.start - (demand.cells[1] - 1)
                    high = span.stop - 1 - demand.cells[0]
                distances = np.arange(low, high + 1)
                if period is not None:
                    distances = (distances + period // 2) % period - period // 2
                below, above = reach[node.name, axis.index_set]
                reach[node.name, axis.index_set] = (
                    max(below, -int(np.min(distances))),
                    max(above, int(np.max(distances))),
                )

        walk = DemandWalk(constants, note)
        roots = []
        for output, demand in _output_demands(program, axes, {}):
            # The other cuts are not followed at the same time: how far an
            # operator reaches along one axis does not depend on them.
            spans = []
            cells = (0, 1)
            for span, axis, (start, stop) in zip(demand.spans, axes[output.name], output.box):
                if axis is not None and axis.slot == slot:
                    cells = (start, stop)
                    spans.append(replace(span, offsets=(-start, -start)))
                else:
                    spans.append(replace(span, slot=None))
            roots.append((output.value, Demand(tuple(spans), demand.rule, cells)))
        walk.run(Frame(program.body), roots)
    return reach


def _blocks(program: ArrayProgram) -> Iterator:
    pending = [program.body, *program.functions]
    while pending:
        block = pending.pop()
        yield block
        pending += [node.body for node in block.nodes if isinstance(node, Sweep)]


# --------------------------------------------------------------------------- #
# The program of a tile
# --------------------------------------------------------------------------- #


def restrict_to_tile(
    program: ArrayProgram, axes: CutAxes, cuts: Sequence[TileCut], evaluate: ConstantEvaluator
) -> ArrayProgram:
    """The program that computes the cells a tile owns, in its storage layout.

    Raises ``range_halo_insufficient`` for a read of a cell of the domain that
    storage does not hold, and ``range_global_locality`` for one of a whole cut
    axis.
    """
    tile = _Tile(axes, cuts)
    walk = DemandWalk(ConstantValues(program, evaluate), tile.require)
    frame = Frame(program.body)
    owned = {
        (output.name, k): cuts[axis.slot].owned_along(axis)
        for output in program.outputs
        for k, axis in enumerate(axes[output.name])
        if axis is not None
    }
    outputs = [
        (output, demand)
        for output, demand in _output_demands(program, axes, owned)
        if not demand.is_empty
    ]
    roots: Needs = [(output.value, demand) for output, demand in outputs]
    boxes, _ = walk.run(frame, roots)
    checks = list(_checks_over(program, frame, walk, boxes))
    if checks:
        walk = replace(walk, with_checks=True, loops={})
        for check, demand in checks:
            scalar = demand.over(())
            roots += [
                (v, demand if frame.shape_of(v) else scalar)
                for v in (check.tripped, *check.details)
            ]
        boxes, _ = walk.run(frame, roots)
    tile.refuse_missing()

    builder = Builder()
    part = _Restriction(program, frame, boxes, walk, builder, tile)
    part.compute()
    written = []
    for output, demand in outputs:
        box = []
        for span, axis, (start, _) in zip(demand.spans, axes[output.name], output.box):
            first = start + span.start - (0 if axis is None else cuts[axis.slot].storage[0])
            box.append((first, first + span.length))
        value = part.value(output.value, demand)
        written.append(replace(output, value=value, box=tuple(box)))
    for check, demand in checks:
        scalar = demand.over(())
        tripped, *details = (
            part.value(v, demand if frame.shape_of(v) else scalar)
            for v in (check.tripped, *check.details)
        )
        builder.check(check.code, check.rule, tripped, details, check.template)
    inputs = replace(
        program.inputs,
        origin=True,
        state=tile.blocks([b.name for b in program.inputs.state], program.inputs.state),
        aux=tile.blocks([b.name for b in program.inputs.aux], program.inputs.aux),
    )
    # Counted from the first storage cell, so that it is the same wherever the
    # tile lies.
    target = TileTarget(
        tuple(
            TileAxis(
                cut.index_set,
                (cut.owned[0] - cut.storage[0] + 1, cut.owned[1] - cut.storage[0]),
                (1, cut.storage[1] - cut.storage[0]),
                cut.period,
            )
            for cut in cuts
        )
    )
    restricted = builder.finish(target, inputs, written, program.rules)
    verify(restricted)
    return restricted


def _checks_over(
    program: ArrayProgram, frame: Frame, walk: DemandWalk, boxes: Boxes
) -> Iterator[tuple[Check, Demand]]:
    """The checks of the reads that a tile makes, each with a box it makes them
    over."""
    for check in program.checks:
        node = frame.node(check.tripped)
        while isinstance(node, Binary):
            # What is checked comes first, and the conditions it is under after it.
            node = frame.node(node.x)
        if isinstance(node, Sweep):
            loop = walk.loops.get(replace(node, result=0))
            if loop is not None:
                yield check, loop.demand.over(())
            continue
        if not isinstance(node, OutsideRange):
            raise ProgramError(f"no read is known for this check: {check}")
        for value, found in boxes.items():
            gather = frame.node(value)
            if (
                isinstance(gather, Gather)
                and gather.shape == node.shape
                and (node.subscripts[0], node.extents[0], "error")
                in zip(gather.subscripts, frame.shape_of(gather.x), gather.outside)
            ):
                for demand in found:
                    yield check, demand


class _Tile:
    """The storage of a tile, and the reads it does not hold."""

    def __init__(self, axes: CutAxes, cuts: Sequence[TileCut]) -> None:
        self.axes = axes
        self.cuts = cuts
        self._missing: dict[tuple[str, CutAxis], tuple[Demand, list[np.ndarray]]] = {}

    def along(self, name: str) -> Iterator[tuple[CutAxis, TileCut] | None]:
        """What cuts each axis of a state, and how the tile lies there."""
        for axis in self.axes[name]:
            yield None if axis is None else (axis, self.cuts[axis.slot])

    def blocks(self, names: Sequence[str], whole: Sequence) -> tuple:
        shapes = {block.name: self._shape(block.name, block.shape) for block in whole}
        types = {block.name: block.element_type for block in whole}
        return state_blocks(names, shapes, "public", types)

    def _shape(self, name: str, whole: Shape) -> Shape:
        """The extents of a state in storage."""
        extents = []
        for extent, held in zip(whole, self.along(name)):
            if held is not None:
                axis, cut = held
                start, stop = cut.stored_along(axis)
                extent = stop - start
            extents.append(extent)
        return tuple(extents)

    def storage_type(self, name: str, whole: ValueType) -> ValueType:
        return replace(whole, shape=self._shape(name, whole.shape))

    def require(self, node: ReadState, demand: Demand) -> None:
        """Note the cells of ``demand`` that storage does not hold."""
        for span, held in zip(demand.spans, self.along(node.name)):
            if held is None:
                continue
            axis, cut = held
            _refuse_every(node, axis, span, demand)
            places, missing = cut.stored(axis, (span.start, span.stop))
            if missing.any():
                _, cells = self._missing.setdefault((node.name, axis), (demand, []))
                cells.append(places[missing])

    def refuse_missing(self) -> None:
        for (name, axis), (demand, cells) in self._missing.items():
            start, stop = self.cuts[axis.slot].stored_along(axis)
            places = np.unique(np.concatenate(cells))
            # Those on one side of storage, counted from one.
            side = places[places < start] if (places < start).any() else places
            missing = int(side[0]) + 1, int(side[-1]) + 1
            raise RangeRestrictionError(
                RANGE_HALO_INSUFFICIENT,
                f"the derivative of '{demand.rule}' reads '{name}' along '{axis.index_set}' at "
                f"{missing[0]}..{missing[1]}, and the tile stores {start + 1}..{stop}",
                variable=name,
                index_set=axis.index_set,
                missing=missing,
            )


@dataclass(frozen=True)
class _Held:
    """An array that holds a box of a value."""

    value: ValueId
    spans: tuple[Span, ...]


class _Restriction:
    """Computes the needed boxes of the values of one block."""

    def __init__(
        self,
        program: ArrayProgram,
        frame: Frame,
        boxes: Boxes,
        walk: DemandWalk,
        builder: Builder,
        tile: _Tile,
        outer: _Restriction | None = None,
    ) -> None:
        self._program = program
        self._frame = frame
        self._boxes = boxes
        self._walk = walk
        self._builder = builder
        self._tile = tile
        self._outer = outer
        self._held: dict[ValueId, list[_Held]] = {}
        self._loops: dict[Node, Sweep] = {}

    def compute(self, own: Sequence[_Held] = ()) -> None:
        """Every needed value of the block, given its own parameters."""
        self._held = {value: [held] for value, held in enumerate(own)}
        offset = len(self._frame.block.parameters)
        for value in sorted(v for v in self._boxes if v >= offset):
            node = self._frame.block.nodes[value - offset]
            self._held[value] = [
                _Held(self._node(value, node, demand), demand.spans)
                for demand in self._boxes[value]
            ]

    # -- positions ---------------------------------------------------------------- #

    def _origin(self, slot: int) -> ValueId:
        return self._builder.add(ReadOrigin(slot))

    def _start(self, span: Span) -> Affine:
        """The global position a span starts at. One that moves with the output
        cells is counted from the tile's origin."""
        if span.slot is None:
            return Affine(span.start)
        first = self._tile.cuts[span.slot].storage[0]
        return Affine.of(span.start - first, [(IntegerValue(self._origin(span.slot)), 1)])

    def _placed(self, form: Affine, demand: Demand) -> Affine:
        """``form``, over the positions of the whole box, over those of ``demand``."""
        total = Affine(form.constant)
        for term, coefficient in form.terms:
            if isinstance(term, AxisPosition):
                start = self._start(demand.spans[term.axis])
                term_form = add_affine(Affine.of(0, [(term, 1)]), start)
            else:
                shape = self._frame.shape_of(term.value)
                value = self.value(term.value, demand if shape else demand.over(()))
                term_form = Affine.of(0, [(IntegerValue(value), 1)])
            total = add_affine(total, scale_affine(term_form, coefficient))
        return total

    def _within(self, position: Affine, start: Affine) -> Affine:
        """The global ``position`` counted from ``start``. Where the origin does not
        cancel, the read belongs to where this tile lies, and is given as a
        number."""
        local = add_affine(position, scale_affine(start, -1))
        origins = {self._origin(slot): cut.storage[0] for slot, cut in enumerate(self._tile.cuts)}
        constant = local.constant
        terms = []
        for term, coefficient in local.terms:
            if isinstance(term, IntegerValue) and term.value in origins:
                constant += coefficient * origins[term.value]
            else:
                terms.append((term, coefficient))
        return Affine.of(constant, terms)

    # -- values ------------------------------------------------------------------- #

    def value(self, value: ValueId, demand: Demand) -> ValueId:
        """``value`` over exactly the box ``demand``."""
        frame, builder = self._frame, self._builder
        kind = frame.type_of(value)
        if 0 in demand.shape:
            return self._filled(demand.shape, kind, "ghost")
        node = frame.node(value)
        if isinstance(node, Constant):
            array = self._program.constants[node.index].array
            whole = builder.constant(array, kind.element_type)
        elif frame.is_whole(value):
            assert node is not None
            whole = builder.add(node, kind)
        elif isinstance(node, ReadState):
            return self._state(node, kind, demand)
        else:
            held = self._holding(value, demand)
            subscripts = [
                self._within(self._along(k, span), self._start(around))
                for k, (span, around) in enumerate(zip(demand.spans, held.spans))
            ]
            return self._gather(held.value, subscripts, _inside(demand), demand.shape)
        if demand.shape == kind.shape:
            return whole
        # Data is held for the whole domain, and a tile reads its part of it.
        subscripts = [self._along(k, span) for k, span in enumerate(demand.spans)]
        return self._gather(whole, subscripts, _inside(demand), demand.shape)

    def _along(self, axis: int, span: Span) -> Affine:
        return add_affine(Affine.of(0, [(AxisPosition(axis), 1)]), self._start(span))

    def _holding(self, value: ValueId, needed: Demand) -> _Held:
        """The array that holds the box ``needed`` of a value."""
        if value not in self._held:
            assert self._outer is not None
            block = self._frame.block
            captured = block.captures[value - len(block.own_parameters)]
            return self._outer._holding(captured, needed)
        return next(
            held
            for held in self._held[value]
            if all(a.covers(b) for a, b in zip(held.spans, needed.spans))
        )

    def _gather(
        self, value: ValueId, subscripts: Sequence[Affine], rules: Sequence[Outside], shape: Shape
    ) -> ValueId:
        """A read of ``value``, which is ``value`` itself where nothing moves."""
        same = tuple(Affine.of(0, [(AxisPosition(k), 1)]) for k in range(len(shape)))
        if tuple(subscripts) == same and self._builder.shape_of(value) == shape:
            return value
        return self._builder.add(Gather(value, tuple(subscripts), tuple(rules), shape))

    def _filled(self, shape: Shape, kind: ValueType, rule: Outside) -> ValueId:
        """What an array reads as outside its axes."""
        is_nan = rule == "error" and kind.element_type in ("float64", "float32")
        fill = self._builder.constant(np.nan if is_nan else 0, kind.element_type)
        return self._builder.broadcast(fill, shape)

    def _state(self, node: ReadState, kind: ValueType, demand: Demand) -> ValueId:
        """The box ``demand`` of a state, from storage."""
        subscripts = []
        for k, (span, held) in enumerate(zip(demand.spans, self._tile.along(node.name))):
            form = self._stored(Reach(span, Affine.of(0, [(AxisPosition(k), 1)])), held, demand)
            if form is None:
                assert held is not None
                axis, cut = held
                places, _ = cut.stored(axis, (span.start, span.stop))
                form = self._tabled(places - cut.storage[0], (k,), demand.shape)
            subscripts.append(form)
        whole = self._builder.add(node, self._tile.storage_type(node.name, kind))
        return self._gather(whole, subscripts, _inside(demand), demand.shape)

    def _stored(
        self, reach: Reach, held: tuple[CutAxis, TileCut] | None, demand: Demand
    ) -> Affine | None:
        """Where storage holds the positions that ``reach`` gives over ``demand``, or
        ``None`` where it holds them in two places."""
        assert reach.form is not None
        position = self._placed(reach.form, demand)
        if held is None:
            return position
        axis, cut = held
        image = cut.image(axis, (reach.span.start, reach.span.stop))
        if image is None:
            return None
        start = self._start(Span(cut.storage[0], cut.storage[1], axis.slot))
        return self._within(shift_affine(position, image), start)

    def _tabled(self, positions: np.ndarray, axes: Sequence[int], shape: Shape) -> Affine:
        """An index form with the values ``positions``, along ``axes`` of a box."""
        table = self._builder.constant(positions, "int64")
        spread = self._builder.broadcast(table, shape, axes)
        return Affine.of(0, [(IntegerValue(spread), 1)])

    # -- nodes -------------------------------------------------------------------- #

    def _node(self, value: ValueId, node: Node, demand: Demand) -> ValueId:
        """``node`` over the box ``demand``."""
        frame, builder = self._frame, self._builder
        kind = replace(frame.type_of(value), shape=demand.shape)
        if isinstance(node, Constant):
            return builder.constant(self._program.constants[node.index].array, kind.element_type)
        if isinstance(node, Gather):
            return self._read(node, kind, demand)
        if isinstance(node, Sweep):
            return self._loop(node)
        if isinstance(node, PositionValue):
            return builder.position(self._placed(node.position, demand), demand.shape, "int64")
        if isinstance(node, OutsideRange):
            forms = tuple(self._placed(form, demand) for form in node.subscripts)
            return builder.add(OutsideRange(forms, node.extents, demand.shape))
        if is_pieced(node, frame):
            pieces = tuple(
                (box, self.value(piece, need))
                for box, piece, need in pieces_of(frame, node, demand)
            )
            everything = tuple((0, extent) for extent in demand.shape)
            if not pieces:
                return self._filled(demand.shape, kind, "ghost")
            if len(pieces) == 1 and pieces[0][0] == everything:
                return builder.broadcast(pieces[0][1], demand.shape)
            return builder.add(Assemble(demand.shape, pieces))
        given = iter([self.value(v, need) for v, need in self._walk.needs(frame, node, demand)])
        if isinstance(node, Reshape):
            return builder.reshape(next(given), demand.shape)
        if isinstance(node, Broadcast):
            return builder.broadcast(next(given), demand.shape, node.axes)
        return builder.add(map_operands(node, lambda _: next(given)), kind)

    def _read(self, node: Gather, kind: ValueType, demand: Demand) -> ValueId:
        """A gather over the box ``demand``."""
        frame, builder = self._frame, self._builder
        if frame.is_whole(node.x):
            source = self.value(node.x, _all_of(frame.shape_of(node.x), demand))
            forms = [self._placed(form, demand) for form in node.subscripts]
            return self._gather(source, forms, node.outside, demand.shape)
        parts = self._walk.gather_parts(frame, node, demand)
        if not parts:
            # An axis with nothing to read decides what is read instead.
            rule: Outside = "error" if "error" in node.outside else "ghost"
            return self._filled(demand.shape, kind, rule)
        read = [
            (self._part(node, part.demand, part.reaches, demand), part.reaches) for part in parts
        ]
        result, _ = read[0]
        for value, reaches in read[1:]:
            result = builder.select(self._reads(reaches, demand), value, result)
        return result

    def _reads(self, reaches: Sequence[Reach], demand: Demand) -> ValueId:
        """Which elements of a gather read the runs ``reaches``."""
        hit = np.ones((1,) * len(demand.spans), dtype=bool)
        for reach in reaches:
            if reach.table is not None:
                hit = hit & (reach.table >= reach.span.start) & (reach.table < reach.span.stop)
        axes = [k for k, extent in enumerate(hit.shape) if extent > 1]
        held = self._builder.constant(hit.reshape([hit.shape[k] for k in axes]), "bool")
        return self._builder.broadcast(held, demand.shape, axes)

    def _part(
        self, node: Gather, needed: Demand, reaches: Sequence[Reach], demand: Demand
    ) -> ValueId:
        """The reads of a gather that fall in the box ``needed`` of its array."""
        shape = demand.shape
        state = self._frame.node(node.x)
        if isinstance(state, ReadState):
            direct = self._straight(state, node, reaches, demand)
            if direct is not None:
                return direct
            held = _Held(self.value(node.x, needed), needed.spans)
        else:
            held = self._holding(node.x, needed)
        forms: list[Affine] = []
        rules: list[Outside] = []
        for reach, span, rule in zip(reaches, held.spans, node.outside):
            if reach.form is not None:
                local = self._within(self._placed(reach.form, demand), self._start(span))
                bounds = affine_bounds(local, shape)
                proved = bounds is not None and 0 <= bounds[0] and bounds[1] < span.length
            else:
                assert reach.table is not None
                table = reach.table - span.start
                axes = [k for k, extent in enumerate(table.shape) if extent > 1]
                flat = table.reshape([table.shape[k] for k in axes])
                proved = bool(((table >= 0) & (table < span.length)).all())
                local = self._tabled(flat, axes, shape) if axes else Affine(int(flat))
                # A table has the other rules applied.
                rule = "error" if rule == "error" else "ghost"
            forms.append(local)
            rules.append("inside" if proved else rule)
        return self._gather(held.value, forms, rules, shape)

    def _straight(
        self, state: ReadState, node: Gather, reaches: Sequence[Reach], demand: Demand
    ) -> ValueId | None:
        """A gather from a state as one read of storage, where every position lies
        in the domain and in one place of storage."""
        forms = []
        rules: list[Outside] = []
        for reach, rule, held in zip(reaches, node.outside, self._tile.along(state.name)):
            if reach.form is None:
                return None
            if held is None:
                forms.append(self._placed(reach.form, demand))
                rules.append(rule)
                continue
            bounds = _bounds(reach.form, demand)
            if bounds != (reach.span.start, reach.span.stop):
                return None
            form = self._stored(reach, held, demand)
            if form is None:
                return None
            forms.append(form)
            rules.append("inside")
        kind = self._tile.storage_type(state.name, self._frame.type_of(node.x))
        return self._gather(self._builder.add(state, kind), forms, rules, demand.shape)

    # -- loops -------------------------------------------------------------------- #

    def _loop(self, node: Sweep) -> ValueId:
        key = replace(node, result=0)
        if key not in self._loops:
            self._loops[key] = self._sweep(node, self._walk.loops[key])
        return self._builder.add(replace(self._loops[key], result=node.result))

    def _sweep(self, node: Sweep, loop: Loop) -> Sweep:
        builder = self._builder
        scalar = loop.demand.over(())
        initial = (
            self.value(node.initial[0], loop.demand),
            *(self.value(v, scalar) for v in node.initial[1:]),
        )
        own = [ValueType((), "int64"), *(builder.type_of(v) for v in initial)]
        with builder.subblock(own) as body:
            inner = _Restriction(
                self._program, loop.frame, loop.boxes, self._walk, body, self._tile, self
            )
            boxes = [(), loop.demand.spans, *(() for _ in initial[1:])]
            inner.compute([_Held(v, spans) for v, spans in zip(body.own, boxes)])
            cells = inner.value(node.body.results[0], loop.demand)
            checks = []
            for tripped, over, details in loop.checks:
                shown = [
                    inner.value(v, over if loop.frame.shape_of(v) else scalar) for v in details
                ]
                checks.append(Check("", "", inner.value(tripped, over), tuple(shown), ""))
            fault = record_first_fault(body, checks, body.own[2:])
            block = body.close([cells, *fault])
        return Sweep(node.count, initial, block, 0)


def _inside(demand: Demand) -> tuple[Outside, ...]:
    return tuple("inside" for _ in demand.spans)


def _all_of(shape: Shape, demand: Demand) -> Demand:
    return demand.over(Span(0, extent) for extent in shape)


def _bounds(form: Affine, demand: Demand) -> Extent | None:
    """The range of positions ``form`` takes over a box, ``(start, stop)``."""
    shifted = form.constant
    for term, coefficient in form.terms:
        if not isinstance(term, AxisPosition):
            return None
        shifted += coefficient * demand.spans[term.axis].start
    bounds = affine_bounds(Affine(shifted, form.terms), demand.shape)
    return None if bounds is None else (bounds[0], bounds[1] + 1)
