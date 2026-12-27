"""Checks a report of element reads against the right-hand side it describes."""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import replace
from math import prod

import numpy as np
from tile_helpers import generated, global_fields, packed

import earthsci_ast as esa
from earthsci_ast.jax_compiler.element_reads import _with_data_as_inputs
from earthsci_ast.jax_compiler.forcing import default_forcing


def with_data_as_inputs(op: esa.RhsProgram) -> esa.RhsProgram:
    """``op`` with its array parameters as forcing slots, for a test to change."""
    program, _ = _with_data_as_inputs(op)
    forcing = default_forcing(program, op.source.prepared.input_arrays)
    return esa.RhsProgram(program, replace(op.source, default_forcing=forcing))


def of_output(reads: esa.ElementReads, name: str) -> esa.ElementReads:
    return replace(reads, reads=tuple(read for read in reads.reads if read.output == name))


def listed(
    reads: esa.ElementReads, sets: Sequence[str], cell: Sequence[int]
) -> dict[str, esa.CellElements]:
    return esa.reads_at_cells(reads, sets, np.reshape(np.array(cell, dtype=int), (len(sets), 1)))


#: How many elements of a right-hand side, and of its inputs, are looked at.
_AT_MOST = 96


def _masks(
    reads: esa.ElementReads,
    op: esa.RhsProgram,
    rows: np.ndarray,
    starts: Mapping[str, int],
    size: int,
) -> tuple[np.ndarray, np.ndarray]:
    """For the elements ``rows`` of the value of ``op``, the inputs that ``reads``
    lists, and those it lists as exact."""
    found = np.zeros((rows.size, size), dtype=bool)
    exact = np.zeros((rows.size, size), dtype=bool)
    for block in op.state_layout:
        own = of_output(reads, block.name)
        sets = reads.output_sets[block.name]
        inside = (rows >= block.offset) & (rows < block.offset + prod(block.shape))
        for row in np.flatnonzero(inside):
            at = np.unravel_index(rows[row] - block.offset, block.shape, order="F")
            for name, elements in listed(own, sets, [i + 1 for i in at]).items():
                columns = starts[name] + (
                    np.arange(prod(reads.shapes[name])) if elements.at is None else elements.at
                )
                found[row, columns] = True
                exact[row, columns] = elements.exact
    return found, exact


def assert_reads_cover(
    op: esa.RhsProgram, *, exact_elements_matter: bool, trials: int = 8, t: float = 0.0
) -> None:
    """No element that the report of ``op`` leaves out matters.

    With ``exact_elements_matter``, every one that it lists as exact does at one of
    a few states. That does not hold of any document: a limiter may take the same
    arm at all of them. Of a large document, evenly spaced elements are looked at.

    One program is run on every input, so that values which are equal have the
    same bits.
    """
    import jax

    op = with_data_as_inputs(op)
    reads = esa.element_reads(op)
    held = esa.default_forcing_set(op).buffers
    blocks = (*op.state_layout, *op.aux_layout)
    sizes = {block.name: prod(block.shape) for block in blocks}
    sizes |= {slot.name: np.size(buffer) for slot, buffer in zip(op.forcing_slots, held)}
    ends = np.cumsum([0, *sizes.values()])
    starts, size = dict(zip(sizes, ends)), int(ends[-1])
    n_u = op.n_states
    n_states = sum(sizes[block.name] for block in blocks)
    p = esa.parameter_vector(op)

    def value(inputs):
        parts = [inputs[a:b] for a, b in zip(ends[len(blocks) :], ends[len(blocks) + 1 :])]
        forcing = tuple(part.reshape(np.shape(buffer)) for part, buffer in zip(parts, held))
        return op.fragment(inputs[:n_u], inputs[n_u:n_states], p, t, forcing).value

    run = jax.jit(lambda batch: jax.lax.map(value, batch))
    rows = np.unique(np.linspace(0, n_u - 1, min(n_u, _AT_MOST)).astype(int))
    columns = np.unique(np.linspace(0, size - 1, min(size, _AT_MOST)).astype(int))
    found, exact = _masks(reads, op, rows, starts, size)
    # The report is of the states and the arrays.
    found[:, [starts[s.name] for s in op.forcing_slots if s.name not in reads.shapes]] = True
    matters = np.zeros((rows.size, columns.size), dtype=bool)
    for trial in range(trials):
        fields = global_fields(op)
        if trial:
            fields = {
                name: generated(f"{name}{trial}", field.size).reshape(field.shape) * (-1.0) ** trial
                for name, field in fields.items()
            }
        inputs = np.concatenate([packed(blocks, fields), *(np.ravel(buffer) for buffer in held)])
        without = np.where(found, inputs, np.nan)
        changed = np.tile(inputs, (columns.size, 1))
        changed[np.arange(columns.size), columns] += 0.37 + 0.41 * abs(inputs[columns])
        values = np.asarray(run(np.concatenate([inputs[None], without, changed])))
        base, without, changed = np.split(values[:, rows], [1, 1 + rows.size])
        assert np.isfinite(base).all()
        np.testing.assert_array_equal(np.diagonal(without), base[0])
        matters |= (changed != base).T
    assert not (matters & ~found[:, columns]).any()
    if exact_elements_matter:
        assert not (exact[:, columns] & ~matters).any()


def reach(
    op: esa.RhsProgram, reads: esa.ElementReads, dec: esa.Decomposition
) -> dict[tuple[str, str], tuple[int, int]]:
    """How far below and above its own index an element reads along each cut index
    set, for each state, as :func:`~earthsci_ast.halo` reports it."""
    cut = {name: (name, period) for name, period in dec.axes.items()}
    cut |= {faces: (cells, dec.axes[cells]) for faces, cells in dec.faces.items()}
    var_axes = op.source.prepared.var_axes
    found = {}
    for read in reads.reads:
        if read.kind != "state":
            continue
        for name, extent, axis in zip(
            var_axes.get(read.variable, ()), reads.shapes[read.variable], read.axes
        ):
            if name not in cut:
                continue
            cells, period = cut[name]
            own = next(
                k
                for k, index_set in enumerate(reads.output_sets[read.output])
                if cut.get(index_set, (None,))[0] == cells
            )
            if axis.kind == "runs":
                assert axis.axis == own
                distances = [
                    run.at if run.kind == "offset" else run.at - i
                    for run in axis.runs
                    for i in range(run.low, run.high + 1)
                ]
            else:
                ranges = axis.ranges or ((1, extent),)
                distances = [
                    i - cell
                    for low, high in ranges
                    for i in range(low, high + 1)
                    for first, last in read.cells[own]
                    for cell in range(first, last + 1)
                ]
            if period is not None:
                distances = [(d + period // 2) % period - period // 2 for d in distances]
            low, high = found.get((read.variable, name), (0, 0))
            found[read.variable, name] = max(low, -min(distances)), max(high, *distances)
    return found
