"""What part of the domain a program computes, and how it finds the rest.

A target says which program is wanted. Its plan answers the questions lowering
asks about it, so nothing else needs to know whether a program covers the whole
domain, one tile of it or a set of lanes.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from typing import TYPE_CHECKING, Literal, Protocol, Union, cast

import numpy as np

from ..simulation_array import _const_array_observed_names
from .nodes import Affine, AxisPosition, Outside, ProgramError, Shape
from .scope import Scope, affine_bounds, shift_affine

if TYPE_CHECKING:
    from ..prepared_system import PreparedSystem

#: One-based inclusive ranges, one per axis.
GlobalBox = tuple[tuple[int, int], ...]


@dataclass(frozen=True)
class WholeDomain:
    """Every cell."""


@dataclass(frozen=True)
class TileAxis:
    """One decomposed index set. The ranges are one-based and inclusive."""

    index_set: str
    owned: tuple[int, int]
    storage: tuple[int, int]
    period: int | None = None


@dataclass(frozen=True)
class TileTarget:
    """The owned box of one tile, read from its storage box."""

    axes: tuple[TileAxis, ...]


@dataclass(frozen=True)
class LaneTarget:
    """Some of the cells of ``sets``, given at run time, ``capacity`` at a time."""

    sets: tuple[str, ...]
    capacity: int
    times: Literal["shared", "per_lane"] = "shared"


Target = Union[WholeDomain, TileTarget, LaneTarget]


class TargetPlan(Protocol):
    """The answers lowering needs. ``axis`` arguments are zero-based."""

    def variable_box(self, name: str) -> GlobalBox:
        """The global range of each axis over which ``name`` is stored or
        computed."""

    def computed(self, name: str, shape: Shape) -> None:
        """Note the extents the definition of the observed ``name`` gave it. They
        can be smaller than the inferred ones, which cover every read of it."""

    def output_box(self, state: str) -> GlobalBox:
        """The global range of each axis whose derivatives are written."""

    def output_symbols(self, state: str) -> Mapping[int, Affine]:
        """The one-based global position along each axis of the output box."""

    def locate(
        self, name: str, axis: int, subscript: Affine, scope: Scope
    ) -> tuple[Affine, Outside]:
        """Where ``subscript``, a one-based global position, sits along an axis of
        the array held for ``name``, zero-based, and what a position outside that
        axis reads."""

    def whole_axis(self, name: str, axis: int) -> None:
        """Raise when the array held for ``name`` does not span the axis."""


class WholeDomainPlan:
    """The plan of :class:`WholeDomain`: every array is held whole."""

    def __init__(self, prepared: PreparedSystem) -> None:
        self._prepared = prepared
        self._computed: dict[str, Shape] = {}
        self._fixed = prepared.const_input_names | _const_array_observed_names(
            prepared.ordered_observed
        )

    def computed(self, name: str, shape: Shape) -> None:
        self._computed[name] = shape

    def _shape(self, name: str) -> Shape:
        if name in self._computed:
            return self._computed[name]
        held = self._prepared.input_arrays.get(name)
        return self._prepared.shapes.get(name, ()) if held is None else np.shape(held)

    def variable_box(self, name: str) -> GlobalBox:
        return tuple((1, extent) for extent in self._shape(name))

    def output_box(self, state: str) -> GlobalBox:
        return self.variable_box(state)

    def output_symbols(self, state: str) -> Mapping[int, Affine]:
        rank = len(self._shape(state))
        return {axis: Affine.of(1, [(AxisPosition(axis), 1)]) for axis in range(rank)}

    def locate(
        self, name: str, axis: int, subscript: Affine, scope: Scope
    ) -> tuple[Affine, Outside]:
        position = shift_affine(subscript, -1)
        bounds = affine_bounds(position, scope.box)
        if bounds is not None and 0 <= bounds[0] and bounds[1] < self._shape(name)[axis]:
            return position, "inside"
        if scope.sweep is not None and scope.sweep.name == name:
            return position, "error"
        if name in self._fixed:
            policies = self._prepared.const_array_boundaries.get(name)
            return position, cast(Outside, policies[axis]) if policies else "error"
        return position, "ghost"

    def whole_axis(self, name: str, axis: int) -> None:
        return None


def plan_target(target: Target, prepared: PreparedSystem) -> TargetPlan:
    """The plan of ``target`` for one system."""
    if isinstance(target, WholeDomain):
        return WholeDomainPlan(prepared)
    raise ProgramError(f"no plan for {type(target).__name__}")
