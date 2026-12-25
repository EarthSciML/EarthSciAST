"""Where the variables of a lane program sit in its buffers."""

from __future__ import annotations

from dataclasses import dataclass
from typing import TYPE_CHECKING, Literal

from .programs import not_provided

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
    raise not_provided("lane_layout")
