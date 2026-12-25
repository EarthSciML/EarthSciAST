"""The program of an operator on one tile of a decomposition."""

from __future__ import annotations

from collections.abc import Mapping

from .programs import Program, RhsProgram, not_provided
from .tiles import Decomposition, Range


class TileProgram(Program):
    """An operator over an owned box, on buffers that cover a storage box.

    The fragment is ``f(u, aux, p, t, forcing, origin)``. ``origin`` is
    ``int64[number of cut axes]``.
    """


def restrict(
    op: RhsProgram,
    dec: Decomposition,
    *,
    owned: Mapping[str, Range],
    storage: Mapping[str, Range],
) -> TileProgram:
    """``op`` on one tile. ``owned`` and ``storage`` give an inclusive range of
    global indices, counted from one, for each axis ``dec`` cuts.

    A read of a cell outside storage is ``range_halo_insufficient``, and a box
    that does not fit is ``range_box_invalid``.
    """
    raise not_provided("restrict")
