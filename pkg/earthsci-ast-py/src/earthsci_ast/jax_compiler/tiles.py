"""How a domain is cut into tiles, and how far an operator reads across a cut.

Boxes are inclusive ``(low, high)`` pairs of global indices counted from one.
Offsets into a buffer are counted from zero.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field
from typing import TYPE_CHECKING

from .programs import RhsProgram, not_provided

if TYPE_CHECKING:
    from .range_programs import TileProgram

Range = tuple[int, int]


@dataclass(frozen=True)
class Decomposition:
    """The index sets a caller cuts, each with its period or ``None``, and the face
    index sets that go with them: ``Decomposition(axes={"lon": 144, "lat": None},
    faces={"lon_nodes": "lon"})``."""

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
    raise not_provided("tile_layout")


def halo(op: RhsProgram, dec: Decomposition) -> dict[tuple[str, str], Range]:
    """How far the owned output of any tile reaches into each state it reads, by
    ``(variable, index set)``: the number of cells below and above the tile. A
    rule with no finite reach is ``range_global_locality``."""
    raise not_provided("halo")
