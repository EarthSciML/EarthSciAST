"""How a domain is cut into tiles, and how far an operator reads across a cut.

Boxes are inclusive ``(low, high)`` pairs of global indices counted from one.
Offsets into a buffer are counted from zero.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field
from math import prod
from typing import TYPE_CHECKING

from ..array_program.nodes import StateBlock
from ..array_program.tiles import CutAxes, CutAxis, TileCut, reach_across
from ..error_handling import RANGE_BOX_INVALID, RANGE_GLOBAL_LOCALITY
from ..errors import RangeRestrictionError
from ..prepared_system import PreparedSystem
from ..system_resolution import _resolve_index_set_shape
from .programs import RhsProgram

if TYPE_CHECKING:
    from .range_programs import TileProgram

Range = tuple[int, int]


@dataclass(frozen=True)
class Decomposition:
    """The index sets a caller cuts, each with its period or ``None``, and the face
    index sets that go with them: ``Decomposition(axes={"lon": 144, "lat": None},
    faces={"lon_nodes": "lon"})``. A period is the number of cells of its axis."""

    axes: Mapping[str, int | None]
    faces: Mapping[str, str] = field(default_factory=dict)


@dataclass(frozen=True)
class TileBlock:
    """One variable in a buffer: ``storage`` and ``owned`` give one range for each
    of its index sets, and ``strides`` are in elements. ``owned`` is empty for a
    variable that is only read."""

    name: str
    sets: tuple[str, ...]
    storage: tuple[Range, ...]
    owned: tuple[Range, ...]
    base: int
    strides: tuple[int, ...]


@dataclass(frozen=True)
class TileLayout:
    """The blocks of ``u`` and ``aux``, and the length of each."""

    u: tuple[TileBlock, ...]
    aux: tuple[TileBlock, ...]
    n_u: int
    n_aux: int


def tile_layout(program: RhsProgram | TileProgram) -> TileLayout:
    """The layout of a tile's buffers. For a program over the whole domain, both
    boxes of a variable are its global one."""
    from .range_programs import TileProgram

    prepared = program.source.prepared
    cuts = program.cuts if isinstance(program, TileProgram) else ()
    axes = program.axes if isinstance(program, TileProgram) else {}

    def placed(block: StateBlock, written: bool) -> TileBlock:
        storage, owned = [], []
        for k, extent in enumerate(block.shape):
            axis = axes[block.name][k] if block.name in axes else None
            held = own = (0, extent)
            if axis is not None:
                held = cuts[axis.slot].stored_along(axis)
                own = cuts[axis.slot].owned_along(axis)
            storage.append((held[0] + 1, held[1]))
            owned.append((own[0] + 1, own[1]))
        return TileBlock(
            block.name,
            prepared.var_axes.get(block.name, ()),
            tuple(storage),
            tuple(owned) if written else (),
            block.offset,
            block.strides,
        )

    return TileLayout(
        u=tuple(placed(block, True) for block in program.state_layout),
        aux=tuple(placed(block, False) for block in program.aux_layout),
        n_u=program.n_states,
        n_aux=sum(prod(block.shape) for block in program.aux_layout),
    )


def halo(op: RhsProgram, dec: Decomposition) -> dict[tuple[str, str], Range]:
    """How far the owned output of any tile reaches into each state it reads, by
    ``(variable, index set)``: the number of cells below and above the tile. Along
    a periodic axis a cell is reached the short way round. A rule with no finite
    reach is ``range_global_locality``."""
    check_decomposition(op, dec)
    return reach_across(
        op.program, cut_axes(op, dec), list(dec.axes.values()), op.source.compiled.constants
    )


# --------------------------------------------------------------------------- #
# Decompositions and boxes
# --------------------------------------------------------------------------- #


def _invalid(index_set: str, problem: str) -> RangeRestrictionError:
    return RangeRestrictionError(
        RANGE_BOX_INVALID, f"index set '{index_set}' {problem}", index_set=index_set
    )


def extent_of(prepared: PreparedSystem, index_set: str, role: str = "is cut") -> int:
    """The number of members of ``index_set``, which ``role`` says the use of."""
    sets = prepared.flat.index_sets
    if index_set not in sets:
        raise _invalid(index_set, f"{role}, and the model has none of that name")
    shape = _resolve_index_set_shape([index_set], sets, prepared.derived_extents)
    if shape is None:
        raise _invalid(index_set, f"{role}, and has no fixed extent")
    return int(shape[0])


def check_decomposition(op: RhsProgram, dec: Decomposition) -> None:
    """Raise ``range_box_invalid`` for index sets that cannot be cut this way."""
    prepared = op.source.prepared
    for index_set, period in dec.axes.items():
        extent = extent_of(prepared, index_set)
        if period is not None and period != extent:
            raise _invalid(index_set, f"has the period {period} and {extent} cells")
    for faces, cells in dec.faces.items():
        if cells not in dec.axes:
            raise _invalid(faces, f"holds the faces of '{cells}', which is not cut")
        if faces in dec.axes:
            raise _invalid(faces, "is cut both as cells and as faces")
        extent = extent_of(prepared, cells)
        if extent_of(prepared, faces) != extent + 1:
            raise _invalid(
                faces,
                f"has {extent_of(prepared, faces)} members, where the {extent} cells of "
                f"'{cells}' have {extent + 1} faces",
            )


def cut_axes(op: RhsProgram, dec: Decomposition) -> CutAxes:
    """What cuts each axis of the states ``op`` writes or reads."""
    slots = {index_set: slot for slot, index_set in enumerate(dec.axes)}
    found: dict[str, tuple[CutAxis | None, ...]] = {}
    for block in (*op.state_layout, *op.aux_layout):
        sets = op.source.prepared.var_axes.get(block.name, ())
        if len(sets) != len(block.shape):
            raise RangeRestrictionError(
                RANGE_GLOBAL_LOCALITY,
                f"the axes of '{block.name}' are not declared over index sets, so it is not "
                "known whether they are cut",
                variable=block.name,
            )
        found[block.name] = tuple(
            CutAxis(slots[name], name)
            if name in slots
            else CutAxis(slots[dec.faces[name]], name, is_face=True)
            if name in dec.faces
            else None
            for name in sets
        )
    return found


def tile_cuts(
    op: RhsProgram, dec: Decomposition, owned: Mapping[str, Range], storage: Mapping[str, Range]
) -> tuple[TileCut, ...]:
    """The boxes of one tile. Raises ``range_box_invalid`` for one that does not
    fit."""
    check_decomposition(op, dec)
    for kind, box in (("an owned", owned), ("a storage", storage)):
        for index_set in box:
            if index_set not in dec.axes:
                raise _invalid(index_set, f"has {kind} range and is not cut")
        for index_set in dec.axes:
            if index_set not in box:
                raise _invalid(index_set, f"is cut and has not {kind} range")
    cuts = []
    for index_set, period in dec.axes.items():
        extent = extent_of(op.source.prepared, index_set)
        (first, last), (low, high) = owned[index_set], storage[index_set]
        if not 1 <= first <= last <= extent:
            raise _invalid(
                index_set, f"has the owned range {first}..{last}, which is not within 1..{extent}"
            )
        if first < low or high < last:
            raise _invalid(
                index_set,
                f"has the owned range {first}..{last}, which the storage range {low}..{high} "
                "does not hold",
            )
        cuts.append(TileCut(index_set, extent, (first - 1, last), (low - 1, high), period))
    return tuple(cuts)
