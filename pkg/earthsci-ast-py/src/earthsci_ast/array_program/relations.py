"""Turns joins, overlaps, ragged rows and equality filters over build-time data
into constant position tables."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass

import numpy as np

from ..esm_types import ExprNode
from .expressions import Lowering
from .ranges import IndexRange
from .scope import Scope


@dataclass(frozen=True)
class RelationTable:
    """The index combinations that contribute to each group, in contraction
    order. Both arrays have the shape ``[largest group, *groups]``."""

    #: Contracted symbol -> its value, as the author counts it, in each entry.
    positions: Mapping[str, np.ndarray]
    #: False where a group has fewer entries than the largest one.
    admitted: np.ndarray


def build_relation(
    lowering: Lowering, node: ExprNode, ranges: Mapping[str, IndexRange], scope: Scope
) -> RelationTable:
    """The combinations of the contracted indices of ``node`` that its joins,
    overlaps, ragged ranges and equality filters admit, for each combination of
    its output indices. The keys must be build-time data."""
    lowering.refuse("a join or a ragged range cannot be lowered")
