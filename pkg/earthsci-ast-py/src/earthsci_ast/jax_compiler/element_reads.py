"""Which elements of its inputs each element of a right-hand side reads.

Index ranges are inclusive ``(low, high)`` pairs counted from one, as in a
document. Positions within a variable are counted from zero.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Any, Literal

import numpy as np

from .programs import RhsProgram, not_provided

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
    raise not_provided("element_reads")


def reads_at_cells(reads: ElementReads, sets: Sequence[str], cells: Any) -> dict[str, CellElements]:
    """The elements that the outputs at ``cells`` read, by variable. ``cells`` is
    ``int[number of sets, number of cells]``, global indices counted from one."""
    raise not_provided("reads_at_cells")
