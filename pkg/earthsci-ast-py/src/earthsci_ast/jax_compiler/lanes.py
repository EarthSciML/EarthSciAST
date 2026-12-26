"""Where the variables of a lane program sit in its buffers."""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass
from math import prod
from typing import TYPE_CHECKING, Literal

from ..array_program.lanes import LaneAxes
from ..array_program.nodes import StateBlock
from ..error_handling import RANGE_BOX_INVALID
from ..errors import RangeRestrictionError
from ..prepared_system import PreparedSystem
from .tiles import extent_of

if TYPE_CHECKING:
    from .lane_programs import LaneProgram

LaneKind = Literal["cells", "columns"]
#: Whether a call gives one time, or one for each lane.
LaneTimes = Literal["shared", "per_lane"]


@dataclass(frozen=True)
class LaneBlock:
    """One variable: the index sets that are not lane sets, their extents, and the
    offset, counted from zero in units of the number of lanes."""

    name: str
    sets: tuple[str, ...]
    extents: tuple[int, ...]
    offset: int


@dataclass(frozen=True)
class LaneLayout:
    """The blocks of ``u`` and ``aux``, the lane sets in the order a cell list
    gives them, and the length of each buffer for one lane. The lane index is the
    fastest."""

    u: tuple[LaneBlock, ...]
    aux: tuple[LaneBlock, ...]
    sets: tuple[str, ...]
    n_u: int
    n_aux: int


def lane_layout(program: LaneProgram) -> LaneLayout:
    """The layout of a lane program's buffers."""
    var_axes = program.source.prepared.var_axes
    sets, capacity = program.sets, program.capacity

    def placed(blocks: Sequence[StateBlock]) -> tuple[LaneBlock, ...]:
        return tuple(
            LaneBlock(
                block.name,
                tuple(name for name in var_axes.get(block.name, ()) if name not in sets),
                block.shape[1:],
                block.offset // capacity,
            )
            for block in blocks
        )

    u, aux = placed(program.state_layout), placed(program.aux_layout)
    n_u, n_aux = (sum(prod(block.extents) for block in blocks) for blocks in (u, aux))
    return LaneLayout(u, aux, sets, n_u, n_aux)


def lane_extents(prepared: PreparedSystem, sets: Sequence[str]) -> tuple[int, ...]:
    """The number of members of each lane set. Raises ``range_box_invalid`` for one
    that the model does not have or that is given twice."""
    if isinstance(sets, str):
        raise TypeError(f"`sets` is a list of index sets, not {sets!r}")
    for number, name in enumerate(sets):
        if name in sets[:number]:
            raise RangeRestrictionError(
                RANGE_BOX_INVALID, f"the lane set '{name}' is given twice", index_set=name
            )
    return tuple(extent_of(prepared, name, "is a lane set") for name in sets)


def lane_axes(
    prepared: PreparedSystem, blocks: Sequence[StateBlock], kind: LaneKind, sets: Sequence[str]
) -> LaneAxes:
    """Which lane set each axis of a state runs along, for the states that fit: a
    state has every lane set as an axis once, and in lanes of cells no other."""
    found = {}
    for block in blocks:
        axes = prepared.var_axes.get(block.name, ())
        fits = len(axes) == len(block.shape) and all(axes.count(name) == 1 for name in sets)
        if fits and (kind == "columns" or len(axes) == len(sets)):
            found[block.name] = tuple(
                list(sets).index(name) if name in sets else None for name in axes
            )
    return found
