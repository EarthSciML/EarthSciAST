"""Resolves the ``ranges`` of a node to the index values they list."""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Any

import numpy as np

from ..esm_types import ExprNode
from ..index_ranges import expand_range
from ..simulation_array import _resolve_index_set_shape
from .expressions import Lowering
from .nodes import Affine, AxisPosition
from .scope import Scope


@dataclass(frozen=True)
class SteppedRange:
    """The values ``start``, ``start + step``, ... of an index symbol, as the
    author counts them."""

    start: int
    step: int
    count: int

    def along(self, axis: int) -> Affine:
        """The symbol's value at each position along an axis of a box."""
        return Affine.of(self.start, [(AxisPosition(axis), self.step)])

    def at(self, position: Affine) -> Affine:
        """The symbol's value at a one-based position in the range."""
        return Affine.of(
            self.start + self.step * (position.constant - 1),
            ((term, c * self.step) for term, c in position.terms),
        )

    def reversed(self) -> SteppedRange:
        """The same values from the last to the first."""
        return SteppedRange(self.start + self.step * (self.count - 1), -self.step, self.count)

    def ascending(self) -> SteppedRange:
        return self.reversed() if self.step < 0 else self


@dataclass(frozen=True)
class RaggedRange:
    """The values 1 to ``lengths[parents]``, one length for each combination of
    the values of the parent symbols."""

    name: str
    parents: tuple[str, ...]
    #: The variables that hold the lengths and, if any, the members.
    offsets: str
    values: str | None

    def length(self) -> ExprNode:
        """The length of the row the parent symbols are at."""
        return ExprNode(op="index", args=[self.offsets, *self.parents])


IndexRange = SteppedRange | RaggedRange


def resolve_range(lowering: Lowering, spec: Any) -> IndexRange:
    """The range of one ``ranges`` entry: ``[start, stop]``,
    ``[start, step, stop]`` or a reference to an index set."""
    prepared = lowering.prepared
    if isinstance(spec, Mapping):
        name = str(spec.get("from"))
        entry = prepared.flat.index_sets.get(name)
        if entry is not None and entry.get("kind") == "ragged":
            held = prepared.factor_scope
            offsets, values = str(entry["offsets"]), entry.get("values")
            return RaggedRange(
                name,
                tuple(spec.get("of") or entry.get("of") or ()),
                held.get(offsets, offsets),
                held.get(values, values),
            )
        shape = _resolve_index_set_shape([name], prepared.flat.index_sets, prepared.derived_extents)
        if shape is None:
            lowering.refuse(f"the index set '{name}' has no extent")
        return SteppedRange(1, 1, shape[0])
    if not isinstance(spec, Sequence) or not all(type(bound) is int for bound in spec):
        lowering.refuse(f"the range {spec!r} has a bound that is not an integer")
    count = len(expand_range(list(spec)))
    return SteppedRange(spec[0], spec[1] if len(spec) == 3 else 1, count)


def longest_row(lowering: Lowering, ragged: RaggedRange) -> int:
    """The greatest length of a ragged range, which must be build-time data."""
    entry = lowering.names.resolve(ragged.offsets)
    name = ragged.offsets if entry is None else entry.name
    definition = lowering.names.definitions.get(name)
    if entry is not None and entry.kind == "array":
        lengths = lowering.prepared.input_arrays[name]
    elif isinstance(definition, ExprNode) and definition.op == "const":
        lengths = np.asarray(definition.value, dtype=float)
    else:
        lengths = lowering.constant_value(name, Scope())
    return max(0, round(float(np.max(lengths, initial=0.0))))
