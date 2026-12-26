"""The program of an operator on one tile of a decomposition."""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import replace
from typing import Any

import numpy as np

from ..array_program import ArrayProgram
from ..array_program.tiles import CutAxes, TileCut, restrict_to_tile
from ..error_handling import RANGE_GLOBAL_LOCALITY
from ..errors import RangeRestrictionError, SimulationError
from .forcing import ForcingSet
from .programs import Program, RhsProgram
from .tiles import Decomposition, Range, cut_axes, tile_cuts


class TileProgram(Program):
    """An operator over an owned box, on buffers that cover a storage box.

    The fragment is ``f(u, aux, p, t, forcing, origin)``. ``origin`` is
    ``int64[number of cut axes]``: the zero-based global position of the first
    storage cell along each, in the order of the decomposition. It returns a
    vector in the layout of ``u``, zero in the cells the tile does not own.

    Tiles whose programs have the same :attr:`~earthsci_ast.array_program.
    ArrayProgram.signature` share one compiled fragment and differ in the origin
    only. All tiles of one shape away from the edges and seams of the domain do.
    """

    def __init__(self, op: RhsProgram, axes: CutAxes, cuts: tuple[TileCut, ...]) -> None:
        super().__init__(_restricted(op, axes, cuts), op.source)
        self.axes = axes
        self.cuts = cuts
        self._op = op

    @property
    def origin(self) -> np.ndarray:
        """The origin of the tile the program was made for."""
        return np.array([cut.storage[0] for cut in self.cuts], dtype=np.int64)

    def __call__(
        self,
        u: Any,
        aux: Any,
        p: Any,
        t: Any,
        forcing: ForcingSet,
        origin: Sequence[int] | None = None,
    ) -> Any:
        """The derivative in the cells the tile owns, and zero in the others.

        ``origin`` moves the tile. One where another program is needed is an
        error.
        """
        here = self.origin if origin is None else np.asarray(origin, dtype=np.int64)
        if here.shape != self.origin.shape:
            raise SimulationError(
                f"`origin` has one position for each of the {len(self.cuts)} cut axes and is "
                f"given with the shape {here.shape}"
            )
        if not np.array_equal(here, self.origin):
            self._refuse_other_program(here)
        return super().__call__(u, aux, p, t, forcing, here)

    def _refuse_other_program(self, origin: np.ndarray) -> None:
        """Raise unless this is also the program of the tile that lies at ``origin``."""
        moved = []
        for cut, start in zip(self.cuts, origin.tolist()):
            by = start - cut.storage[0]
            owned = cut.owned[0] + by, cut.owned[1] + by
            if owned[0] < 0 or owned[1] > cut.extent:
                raise SimulationError(
                    f"the tile does not lie in the domain at the origin {origin.tolist()}: it "
                    f"owns {owned[0] + 1}..{owned[1]} of '{cut.index_set}'"
                )
            moved.append(replace(cut, owned=owned, storage=(start, cut.storage[1] + by)))
        there = _restricted(self._op, self.axes, tuple(moved))
        if there.signature != self.program.signature:
            raise SimulationError(
                f"the tile at the origin {origin.tolist()} needs a program of its own: it lies "
                "at an edge or a seam of the domain that the tile this program was made for "
                "does not see, or the other way round"
            )


def _restricted(op: RhsProgram, axes: CutAxes, cuts: tuple[TileCut, ...]) -> ArrayProgram:
    return restrict_to_tile(op.program, axes, cuts, op.source.compiled.constants)


def restrict(
    op: RhsProgram,
    dec: Decomposition,
    *,
    owned: Mapping[str, Range],
    storage: Mapping[str, Range],
) -> TileProgram:
    """``op`` on one tile. ``owned`` and ``storage`` give an inclusive range of
    global indices, counted from one, for each axis ``dec`` cuts.

    A read of a cell outside storage is ``range_halo_insufficient``, a box that
    does not fit is ``range_box_invalid``, and a rule that reads all of a cut axis
    or writes a 0-d state, which no tile owns, is ``range_global_locality``.
    """
    cuts = tile_cuts(op, dec, owned, storage)
    for block in op.state_layout:
        if not block.shape:
            raise RangeRestrictionError(
                RANGE_GLOBAL_LOCALITY,
                f"the derivative of '{block.name}' is one number for the whole domain, which no "
                f"tile of {', '.join(dec.axes)} owns",
                variable=block.name,
            )
    return TileProgram(op, cut_axes(op, dec), cuts)
