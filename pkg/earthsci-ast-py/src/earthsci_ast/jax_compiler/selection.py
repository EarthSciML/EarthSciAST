"""Selects one operator of a right-hand side by the origin of its terms."""

from __future__ import annotations

from collections.abc import Sequence
from typing import TYPE_CHECKING, Literal

from .programs import RhsProgram, not_provided

if TYPE_CHECKING:
    from ..flatten import TermOrigin


def select(
    program: RhsProgram,
    *,
    writes: Literal["all"] | Sequence[str] = "all",
    terms: Literal["all"] | Sequence[TermOrigin] = "all",
) -> RhsProgram:
    """The program of the operator that writes the states ``writes``, by flattened
    name, and keeps the contributions whose origins are among ``terms``.

    Its ``u`` holds the written states and its ``aux`` the states that are read
    and not written. A state outside ``writes`` with a kept contribution is
    ``range_selection_writes_incomplete``.
    """
    raise not_provided("select")
