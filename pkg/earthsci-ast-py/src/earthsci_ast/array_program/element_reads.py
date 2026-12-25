"""Which elements of its inputs each element of a program's outputs reads.

This follows demands backwards like the walk of :mod:`.demand` that it extends.
There a demand is one box, here it also says which output cells need which of its
positions, one axis at a time. The work follows the lengths of the axes.
"""

from __future__ import annotations

from collections.abc import Iterable, Iterator
from dataclasses import dataclass, field, replace
from functools import reduce
from itertools import count
from math import prod
from typing import ClassVar

import numpy as np

from .constants import ConstantEvaluator
from .demand import (
    REDUCTION,
    ConstantValues,
    Demand,
    DemandWalk,
    Frame,
    Needs,
    Pieced,
    Span,
    values_of,
    axes_of,
    boxed_pieces,
    is_pieced,
)
from .nodes import (
    Affine,
    ArrayProgram,
    Box,
    Cadence,
    Constant,
    Fold,
    Gather,
    Node,
    Output,
    ReadForcing,
    ReadState,
    ScatterFold,
    Select,
    Shape,
    Sweep,
    ValueId,
)

#: How many separate reads of one value are kept, and how many visible parts of
#: one piece of an array. Beyond it they are reported as one that holds them all.
_MAX_READS = 64
#: How many combinations of the other axes a subscript is resolved for.
_MAX_COMBINATIONS = 64

_UNRESOLVED = "a subscript that is not resolved"
_MERGED = "reads that were merged"

_NONE = np.zeros(0, dtype=np.int64)
_choices = count()


# --------------------------------------------------------------------------- #
# What is read
# --------------------------------------------------------------------------- #


@dataclass(frozen=True, eq=False)
class Positions(Span):
    """The positions ``at`` along one axis of a value. With a ``slot``, ``at[k]``
    is needed by the output cells whose index along the output axis ``slot`` is
    ``cells[k]``; without one, every output cell needs them all."""

    cells: np.ndarray = field(default_factory=lambda: _NONE)
    at: np.ndarray = field(default_factory=lambda: _NONE)
    #: What one output cell needs several of these positions for. Two axes that
    #: share a choice do not take all of their combinations.
    choices: frozenset[int] = frozenset()

    @staticmethod
    def of(
        slot: int | None,
        cells: np.ndarray,
        at: np.ndarray,
        choices: frozenset[int] = frozenset(),
        every: str | None = None,
    ) -> Positions:
        if slot is None:
            at = np.unique(at)
            several = at.size > 1
        else:
            order = np.lexsort((at, cells))
            cells, at = cells[order], at[order]
            again = np.diff(cells, prepend=-1) == 0
            new = ~(again & (np.diff(at, prepend=-1) == 0))
            cells, at = cells[new], at[new]
            several = bool((np.diff(cells) == 0).any())
        if not several:
            choices = frozenset()
        elif not choices:
            choices = frozenset({next(_choices)})
        start, stop = (int(at.min()), int(at.max()) + 1) if at.size else (0, 0)
        return Positions(start, stop, slot, every=every, cells=cells, at=at, choices=choices)

    @staticmethod
    def whole(span: Span) -> Positions:
        """All positions of ``span``, for every output cell."""
        return Positions.of(None, _NONE, np.arange(span.start, span.stop), every=span.every)

    def _with(self, kept: np.ndarray, distance: int = 0) -> Positions:
        cells = self.cells if self.slot is None else self.cells[kept]
        at = self.at[kept] + distance
        return Positions.of(self.slot, cells, at, self.choices, self.every)

    def moved(self, distance: int, reach: int = 0) -> Positions:
        assert reach == 0
        return self._with(np.ones(self.at.size, dtype=bool), distance)

    def clipped(self, start: int, stop: int) -> Positions:
        return self._with((self.at >= start) & (self.at < stop))

    def needed_by(self, cells: np.ndarray) -> Positions:
        """What the output cells with these indices along ``slot`` need."""
        return self._with(np.isin(self.cells, cells))

    def covers(self, other: Span) -> bool:
        assert isinstance(other, Positions)
        if self.slot is None:
            return bool(np.isin(other.at, self.at).all())
        return self.slot == other.slot and self.same(self.joined(other))

    def same(self, other: Positions) -> bool:
        return (
            self.slot == other.slot
            and np.array_equal(self.cells, other.cells)
            and np.array_equal(self.at, other.at)
        )

    def joined(self, other: Positions) -> Positions:
        """These and those of ``other``, which has the same slot."""
        return Positions.of(
            self.slot,
            np.concatenate([self.cells, other.cells]),
            np.concatenate([self.at, other.at]),
            self.choices | other.choices,
            self.every or other.every,
        )


@dataclass(frozen=True, eq=False)
class Reading(Demand):
    """Elements of a value that are needed: an output cell needs the product of
    what each axis gives it."""

    spans: tuple[Positions, ...]
    #: The indices of the output cells that need them, along each output axis.
    along: tuple[np.ndarray, ...] = ()
    #: Whether every one of them is certain to be read.
    exact: bool = True

    @property
    def is_empty(self) -> bool:
        return 0 in self.shape or any(indices.size == 0 for indices in self.along)

    def over(self, spans: Iterable[Span]) -> Reading:
        found = [s if isinstance(s, Positions) else Positions.whole(s) for s in spans]
        # Only a reduction reads a whole axis for certain.
        exact = self.exact and all(s.every in (None, REDUCTION) for s in found)
        choices = [choice for span in found for choice in span.choices]
        exact = exact and len(choices) == len(set(choices))
        along = list(self.along)
        for span in found:
            if span.slot is not None:
                along[span.slot] = np.intersect1d(along[span.slot], span.cells)
        kept = [s if s.slot is None else s.needed_by(along[s.slot]) for s in found]
        return replace(self, spans=tuple(kept), along=tuple(along), exact=exact)

    def inexact(self) -> Reading:
        return replace(self, exact=False)


def _merged(a: Reading, b: Reading) -> Reading | None:
    """One reading that says what two say, or ``None`` where none does."""
    axes = [k for k, (x, y) in enumerate(zip(a.spans, b.spans)) if not x.same(y)]
    slots = {k for k, (x, y) in enumerate(zip(a.along, b.along)) if not np.array_equal(x, y)}
    if axes or slots:
        if a.exact != b.exact or len(axes) > 1 or len(slots) > 1:
            return None
        if axes:
            slot = a.spans[axes[0]].slot
            if slot != b.spans[axes[0]].slot or not slots <= {slot}:
                return None
            if slot is not None and sum(s.slot == slot for s in (*a.spans, *b.spans)) > 2:
                return None
    return replace(_around(a, b), exact=a.exact or b.exact)


def _around(a: Reading, b: Reading) -> Reading:
    """One reading that holds two."""
    spans = []
    for x, y in zip(a.spans, b.spans):
        if x.slot == y.slot:
            spans.append(x.joined(y))
        else:
            ends = Span(min(x.start, y.start), max(x.stop, y.stop), every=_MERGED)
            spans.append(Positions.whole(ends))
    along = tuple(np.union1d(x, y) for x, y in zip(a.along, b.along))
    return replace(a, spans=tuple(spans), along=along, exact=False)


# --------------------------------------------------------------------------- #
# The walk
# --------------------------------------------------------------------------- #


@dataclass
class ReadWalk(DemandWalk):
    """Follows the elements that are read backwards through one program."""

    inputs: ClassVar[tuple[type[Node], ...]] = (ReadState, ReadForcing)

    #: How many positions subscripts were evaluated at.
    evaluations: int = 0
    _tables: dict[tuple[int, Shape, Affine], np.ndarray] = field(default_factory=dict)

    def joined(self, demands: list[Demand], node: Node | None = None) -> list[Demand]:
        kept: list[Reading] = []
        for new in demands:
            assert isinstance(new, Reading)
            k = 0
            while k < len(kept):
                both = _merged(kept[k], new)
                if both is None:
                    k += 1
                else:
                    del kept[k]
                    new, k = both, 0
            kept.append(new)
            if len(kept) > _MAX_READS:
                kept = [reduce(_around, kept)]
        return list(kept)

    def needs(self, frame: Frame, node: Node, demand: Demand) -> Needs:
        assert isinstance(demand, Reading)
        if is_pieced(node, frame):
            return list(_visible(frame, node, demand))
        if isinstance(node, ScatterFold) or (isinstance(node, Fold) and _is_filtered(frame, node)):
            demand = demand.inexact()
        needs = super().needs(frame, node, demand)
        if isinstance(node, Select) and _is_constant(frame, node.condition):
            # One arm is never the value of a given element.
            needs = [(v, d.inexact() if isinstance(d, Reading) else d) for v, d in needs]
        return needs

    def _loop(self, frame: Frame, node: Sweep, demand: Demand) -> tuple[Needs, Demand]:
        assert isinstance(demand, Reading)
        return super()._loop(frame, node, demand.inexact())

    # -- gathers ------------------------------------------------------------------ #

    def _gather_needs(self, frame: Frame, node: Gather, demand: Demand) -> Needs:
        assert isinstance(demand, Reading)
        needs: Needs = []
        spans: list[Span] = []
        is_data = isinstance(frame.node(node.x), ReadForcing)
        for form, rule, extent in zip(node.subscripts, node.outside, frame.shape_of(node.x)):
            unknown = [v for v in values_of(form) if not _is_constant(frame, v)]
            needs += [(v, demand if frame.shape_of(v) else demand.over(())) for v in unknown]
            found = None if unknown else self._resolved(frame, node, form, demand)
            if found is not None and is_data and (found.start < 0 or found.stop > extent):
                found = None
            if found is None:
                spans.append(Span(0, extent, every=_UNRESOLVED))
                continue
            if rule == "clamp":
                at = np.clip(found.at, 0, extent - 1)
            elif rule == "periodic":
                at = np.mod(found.at, extent)
            else:
                spans.append(found.clipped(0, extent))
                continue
            spans.append(Positions.of(found.slot, found.cells, at, found.choices, found.every))
        if not frame.is_whole(node.x):
            needs.append((node.x, demand.over(spans)))
        return needs

    def _resolved(
        self, frame: Frame, node: Gather, form: Affine, demand: Reading
    ) -> Positions | None:
        """The positions a subscript takes, or ``None`` where it depends on too much
        to say so one axis at a time."""
        varying = axes_of(form).union(
            *(self.constants.varying(frame, v) for v in values_of(form) if frame.shape_of(v))
        )
        axes = {axis: demand.spans[axis] for axis in sorted(varying)}
        walked = [axis for axis, span in axes.items() if span.slot is not None]
        if len({axes[axis].slot for axis in walked}) > 1:
            return None
        if len(walked) > 1 and any(axes[axis].choices for axis in walked):
            return None
        if axes and not walked:
            walked = [max(axes, key=lambda axis: axes[axis].at.size)]
        others = [axis for axis in axes if axis not in walked]
        combinations = prod(axes[axis].at.size for axis in others)
        if combinations > _MAX_COMBINATIONS:
            return None
        # The axes that follow one output axis hold the same cells in one order.
        index = [np.zeros((1, 1), dtype=np.int64)] * len(node.shape)
        for axis in walked:
            index[axis] = axes[axis].at[:, None]
        for axis, at in zip(others, np.meshgrid(*(axes[k].at for k in others), indexing="ij")):
            index[axis] = at.reshape(1, -1)
        first = axes[walked[0]] if walked else None
        rows = 1 if first is None else first.at.size
        self.evaluations += rows * combinations
        table = self._table_over(frame, node, form)[tuple(index)]
        return Positions.of(
            None if first is None else first.slot,
            _NONE if first is None else np.repeat(first.cells, combinations),
            np.broadcast_to(table, (rows, combinations)).ravel(),
            frozenset().union(*(span.choices for span in axes.values())),
            next((span.every for span in axes.values() if span.every), None),
        )

    def _table_over(self, frame: Frame, node: Gather, form: Affine) -> np.ndarray:
        """The positions a subscript takes over the whole box of ``node``."""
        key = (id(frame.block), node.shape, form)
        if key not in self._tables:
            box = Demand(tuple(Span(0, extent) for extent in node.shape), "")
            self._tables[key] = self._table(frame, form, box)
        return self._tables[key]


def _is_constant(frame: Frame, value: ValueId) -> bool:
    return frame.type_of(value).cadence == Cadence.CONSTANT


def _is_filtered(frame: Frame, node: Fold) -> bool:
    """Whether a reduction may leave out some of its terms: those that a condition
    does not admit are a constant."""
    terms = frame.node(node.x)
    return isinstance(terms, Select) and isinstance(frame.node(terms.on_false), Constant)


def _visible(frame: Frame, node: Pieced, demand: Reading) -> Iterator[tuple[ValueId, Reading]]:
    """What ``demand`` needs of each piece of an array, without the elements that a
    later piece overwrites."""
    pieces = boxed_pieces(frame, node)
    for k, (box, start, value) in enumerate(pieces):
        parts = [box]
        for later, _, _ in pieces[k + 1 :]:
            parts = [rest for part in parts for rest in _outside(part, later)]
        needed = demand
        if len(parts) > _MAX_READS:
            parts, needed = [box], demand.inexact()
        for bounds in parts:
            part = needed.over(s.clipped(*ends) for s, ends in zip(needed.spans, bounds))
            if part.is_empty:
                continue
            if frame.shape_of(value):
                yield value, part.over(s.moved(-low) for s, low in zip(part.spans, start))
            else:
                yield value, part.over(())


def _outside(box: Box, cover: Box) -> Iterator[Box]:
    """Boxes that hold what ``cover`` leaves of ``box``, none of them twice."""
    if any(high <= start or stop <= low for (start, stop), (low, high) in zip(box, cover)):
        yield box
        return
    held = box
    for axis, (low, high) in enumerate(cover):
        start, stop = held[axis]
        before, after = held[:axis], held[axis + 1 :]
        if start < low:
            yield (*before, (start, low), *after)
        if high < stop:
            yield (*before, (high, stop), *after)
        held = (*before, (max(start, low), min(stop, high)), *after)


# --------------------------------------------------------------------------- #
# A program's reads
# --------------------------------------------------------------------------- #


@dataclass(frozen=True)
class InputReads:
    """What one output reads of one input: the state or forcing node ``source``."""

    output: Output
    source: ReadState | ReadForcing
    reading: Reading


def reads_of(program: ArrayProgram, evaluate: ConstantEvaluator) -> tuple[list[InputReads], int]:
    """The reads of each output of ``program``, by output and input, and how many
    subscripts were evaluated to find them."""
    noted: dict[ReadState | ReadForcing, list[Demand]] = {}

    def note(node: ReadState | ReadForcing, demand: Demand) -> None:
        noted.setdefault(node, []).append(demand)

    walk = ReadWalk(ConstantValues(program, evaluate), note)
    # Data is an input here too: only constants are left out.
    frame = Frame(program.body, data=(Constant,))
    found = []
    for output in program.outputs:
        noted.clear()
        along = tuple(np.arange(start, stop) for start, stop in output.box)
        spans = tuple(
            Positions.of(slot, cells, cells - cells[0])
            if cells.size
            else Positions.whole(Span(0, 0))
            for slot, cells in enumerate(along)
        )
        walk.run(frame, [(output.value, Reading(spans, output.name, along=along))])
        for source, demands in noted.items():
            for reading in walk.joined(demands):
                assert isinstance(reading, Reading)
                found.append(InputReads(output, source, reading))
    return found, walk.evaluations
