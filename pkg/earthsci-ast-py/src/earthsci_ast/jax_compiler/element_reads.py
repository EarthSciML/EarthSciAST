"""Which elements of its inputs each element of a right-hand side reads.

Index ranges are inclusive ``(low, high)`` pairs counted from one, as in a
document. Positions within a variable are counted from zero.
"""

from __future__ import annotations

from collections import Counter
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, replace
from math import prod
from typing import Any, Literal

import numpy as np

from ..array_program import ArrayProgram, LoweringOptions, WholeDomain, lower_system
from ..array_program.demand import unbroken_runs
from ..array_program.element_reads import Positions, reads_of
from ..array_program.nodes import ReadState
from ..array_program.selection import split_states
from ..compiler import CompilerRefusedRuleError, use_policy
from ..errors import SimulationError
from ..numpy_interpreter import NumpyInterpreterError
from .programs import RhsProgram, drop_aliases

Range = tuple[int, int]


@dataclass(frozen=True)
class ReadRun:
    """For the output indices ``low`` to ``high``: the index plus ``at``, or, when
    ``kind`` is ``"element"``, the element ``at`` for all of them."""

    low: int
    high: int
    kind: Literal["offset", "element"]
    at: int


@dataclass(frozen=True)
class AxisRead:
    """What is read along one axis of a variable: ``runs`` that follow the output
    axis ``axis``, counted from zero, the same ``ranges`` for every output element,
    or every element."""

    kind: Literal["runs", "fixed", "every"]
    axis: int | None = None
    runs: tuple[ReadRun, ...] = ()
    ranges: tuple[Range, ...] = ()


@dataclass(frozen=True)
class ElementRead:
    """One read: of ``variable`` by the elements ``cells`` of ``output``, where
    ``cells`` gives the ranges of each output axis. ``exact`` is false when some of
    the elements may not be read."""

    output: str
    cells: tuple[tuple[Range, ...], ...]
    variable: str
    kind: Literal["state", "parameter"]
    axes: tuple[AxisRead, ...]
    exact: bool


@dataclass(frozen=True)
class ElementReads:
    """Every read of a program. ``evaluations`` counts the subscripts that were
    evaluated to find them."""

    reads: tuple[ElementRead, ...]
    evaluations: int
    #: The index sets and the shape of each output, and the shape of each variable.
    output_sets: Mapping[str, tuple[str, ...]]
    output_shapes: Mapping[str, tuple[int, ...]]
    shapes: Mapping[str, tuple[int, ...]]


@dataclass(frozen=True)
class CellElements:
    """The elements of one variable that a list of cells reads: column-major
    positions, or ``None`` for every element."""

    at: np.ndarray | None
    exact: bool


def element_reads(op: RhsProgram) -> ElementReads:
    """The elements of each state and each array parameter that an element of the
    right-hand side reads. An element that is not listed never matters. No rule is
    refused: a subscript that is not known when the program is built reads every
    element of its axis."""
    program, baked = _with_data_as_inputs(op)
    found, evaluations = reads_of(program, op.source.compiled.constants)
    shapes = {block.name: block.shape for block in (*op.state_layout, *op.aux_layout)}
    shapes.update({slot.name: slot.shape for slot in program.inputs.forcing if slot.shape})
    arrays = op.source.prepared.input_arrays
    shapes.update({name: arrays[name].shape for name in baked})
    reads = []
    for read in found:
        if isinstance(read.source, ReadState):
            name = read.source.name
        else:
            name = program.inputs.forcing[read.source.slot].name
            if name not in shapes:
                continue
        reads.append(
            ElementRead(
                output=read.output.name,
                cells=tuple(_ranges(indices) for indices in read.reading.along),
                variable=name,
                kind="state" if isinstance(read.source, ReadState) else "parameter",
                axes=tuple(map(_axis_read, read.reading.spans, shapes[name])),
                exact=read.reading.exact,
            )
        )
    for output in program.outputs:
        # Their values shaped the program, so any of them may matter anywhere.
        cells = tuple(((low + 1, high),) for low, high in output.box)
        for name in baked:
            axes = (AxisRead("every"),) * len(shapes[name])
            reads.append(ElementRead(output.name, cells, name, "parameter", axes, False))
    var_axes = op.source.prepared.var_axes
    outputs = [output.name for output in program.outputs]
    return ElementReads(
        reads=tuple(reads),
        evaluations=evaluations,
        output_sets={name: tuple(var_axes.get(name, ())) for name in outputs},
        output_shapes={name: shapes[name] for name in outputs},
        shapes=shapes,
    )


def _with_data_as_inputs(op: RhsProgram) -> tuple[ArrayProgram, list[str]]:
    """The program of ``op`` with its array parameters as inputs, and the names of
    those that must be constants because a range or a join depends on them."""
    prepared = op.source.prepared
    flat = prepared.flat
    names = sorted(
        name
        for name, array in prepared.input_arrays.items()
        if name in flat.parameters and array.ndim and name not in prepared.refreshable_inputs
    )
    if not names:
        return op.program, []

    def lowered(as_inputs: list[str]) -> ArrayProgram | None:
        arrays = dict(prepared.input_arrays)
        drop_aliases(arrays, as_inputs, flat)
        changed = replace(
            prepared,
            input_arrays=arrays,
            refreshable_inputs=prepared.refreshable_inputs.union(as_inputs),
        )
        options = LoweringOptions(layout="public")
        try:
            with use_policy(None):
                whole = lower_system(changed, WholeDomain(), options, op.source.compiled.constants)
        except (CompilerRefusedRuleError, NumpyInterpreterError):
            return None
        return split_states(whole, changed, [block.name for block in op.state_layout])

    program = lowered(names)
    if program is not None:
        return program, []
    program = op.program
    inputs: list[str] = []
    for name in names:
        with_one_more = lowered([*inputs, name])
        if with_one_more is not None:
            program, inputs = with_one_more, [*inputs, name]
    return program, [name for name in names if name not in inputs]


def _ranges(positions: np.ndarray) -> tuple[Range, ...]:
    return tuple((start + 1, stop) for start, stop in unbroken_runs(positions))


def _axis_read(positions: Positions, extent: int) -> AxisRead:
    if positions.slot is not None:
        return AxisRead("runs", positions.slot, runs=_runs(positions.cells, positions.at))
    if positions.every is not None and positions.at.size == extent:
        return AxisRead("every")
    return AxisRead("fixed", ranges=_ranges(positions.at))


def _runs(cells: np.ndarray, at: np.ndarray) -> tuple[ReadRun, ...]:
    """The pairs of an output index and a position it reads, as runs: first those
    where the two move together, and then what is left."""
    distance = at - cells
    starts, ends, order = _unbroken(distance, cells)
    long = ends > starts
    runs = [
        ReadRun(int(cells[a]) + 1, int(cells[b]) + 1, "offset", int(distance[a]))
        for a, b in zip(order[starts[long]], order[ends[long]])
    ]
    single = order[starts[~long]]
    cells, at = cells[single], at[single]
    starts, ends, order = _unbroken(at, cells)
    runs += [
        ReadRun(int(cells[a]) + 1, int(cells[b]) + 1, "element", int(at[a]) + 1)
        for a, b in zip(order[starts], order[ends])
    ]
    return tuple(runs)


def _unbroken(value: np.ndarray, cells: np.ndarray) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Where the runs of consecutive ``cells`` with one ``value`` start and end, in
    the order that is given last."""
    order = np.lexsort((cells, value))
    breaks = np.flatnonzero((np.diff(value[order]) != 0) | (np.diff(cells[order]) != 1))
    if not order.size:
        return breaks, breaks, order
    return np.array([0, *(breaks + 1)]), np.array([*breaks, order.size - 1]), order


# --------------------------------------------------------------------------- #
# The reads of a list of cells
# --------------------------------------------------------------------------- #


def reads_at_cells(reads: ElementReads, sets: Sequence[str], cells: Any) -> dict[str, CellElements]:
    """The elements that the outputs at ``cells`` read, by variable. ``cells`` is
    ``int[number of sets, number of cells]``, global indices counted from one. An
    output that is not along one of ``sets``, or has one element along it, lies on
    every cell."""
    given = np.asarray(cells, dtype=np.int64)
    if given.ndim != 2 or given.shape[0] != len(sets):
        raise SimulationError(
            f"`cells` has the shape {given.shape}, and holds one row for each of the "
            f"{len(sets)} index sets"
        )
    held: dict[str, np.ndarray] = {}
    exact: dict[str, bool] = {}
    for read in reads.reads:
        axes = zip(reads.output_sets[read.output], reads.output_shapes[read.output])
        pinned = {
            axis: given[list(sets).index(index_set)]
            for axis, (index_set, extent) in enumerate(axes)
            if index_set in sets and extent > 1
        }
        shape = reads.shapes[read.variable]
        at = _elements(read, shape, pinned, given.shape[1])
        if at.size:
            mask = held.setdefault(read.variable, np.zeros(prod(shape), dtype=bool))
            mask[at] = True
            exact[read.variable] = exact.get(read.variable, True) and read.exact
    return {
        name: CellElements(
            None if mask.all() and reads.shapes[name] else np.flatnonzero(mask), exact[name]
        )
        for name, mask in held.items()
    }


def _elements(
    read: ElementRead, shape: tuple[int, ...], pinned: dict[int, np.ndarray], n_cells: int
) -> np.ndarray:
    """The positions that ``read`` gives at the cells whose indices along some
    output axes are ``pinned``. An axis of the variable that depends on no pinned
    index gives the same positions at every cell."""
    keep = np.ones(n_cells, dtype=bool)
    for axis, indices in pinned.items():
        keep &= np.any([(low <= indices) & (indices <= high) for low, high in read.cells[axis]], 0)
    if not keep.any():
        return np.zeros(0, dtype=np.int64)
    followers = Counter(axis.axis for axis in read.axes if axis.axis is not None)
    # One row for each combination of the output indices that are followed, but
    # for an index that is free and that one axis follows.
    names = [axis for axis in pinned if axis in followers]
    rows = np.unique(np.stack([pinned[a][keep] for a in names]), axis=1) if names else None
    table = dict(zip(names, rows)) if rows is not None else {}
    n_rows = 1 if rows is None else rows.shape[1]
    for name, times in followers.items():
        if name not in pinned and times > 1:
            indices = np.concatenate([np.arange(a, b + 1) for a, b in read.cells[name]])
            table = {known: np.repeat(column, indices.size) for known, column in table.items()}
            table[name] = np.tile(indices, n_rows)
            n_rows *= indices.size
    row = np.arange(n_rows)
    moving = np.zeros(n_rows, dtype=np.int64)
    common = np.zeros(1, dtype=np.int64)
    stride = 1
    for along, extent in zip(read.axes, shape):
        if along.kind == "every":
            at = np.arange(extent)
        elif along.kind == "fixed":
            at = np.concatenate([np.arange(a - 1, b) for a, b in along.ranges])
        else:
            indices, at = _pairs(along.runs)
            if along.axis is not None and along.axis in table:
                # Each row goes on with every position its index reads.
                wanted = table[along.axis][row]
                first = np.searchsorted(indices, wanted, "left")
                counts = np.searchsorted(indices, wanted, "right") - first
                again = np.repeat(np.arange(row.size), counts)
                place = np.arange(again.size) - np.repeat(np.cumsum(counts) - counts, counts)
                moving = moving[again] + stride * at[first[again] + place]
                row = row[again]
                stride *= extent
                continue
            at = np.unique(at)
        common = np.add.outer(common, stride * at).ravel()
        stride *= extent
    return np.unique(np.add.outer(np.unique(moving), common))


def _pairs(runs: Sequence[ReadRun]) -> tuple[np.ndarray, np.ndarray]:
    """The output indices of ``runs`` in order, each with a position it reads."""
    low, high, at = np.array([(run.low, run.high, run.at) for run in runs]).T
    moves = np.array([run.kind == "offset" for run in runs])
    lengths = high - low + 1
    within = np.arange(lengths.sum()) - np.repeat(np.cumsum(lengths) - lengths, lengths)
    indices = np.repeat(low, lengths) + within
    positions = np.repeat(at - 1, lengths) + np.where(np.repeat(moves, lengths), indices, 0)
    order = np.argsort(indices, kind="stable")
    return indices[order], positions[order]
