"""Lowers an observed that reads itself at earlier positions to an ordered
loop."""

from __future__ import annotations

from dataclasses import dataclass

from ..esm_types import Expr
from .expressions import Lowering
from .nodes import ValueId


@dataclass(frozen=True)
class RecurrencePlan:
    """How one self-reading observed is computed. Axes are those of the observed."""

    name: str
    #: The axis the loop runs along, and whether it runs from the top down.
    sweep_axis: int
    descending: bool
    #: The axis of a stacked group's members, computed one after another within
    #: a pass, or ``None``.
    member_axis: int | None
    #: The axes computed all at once within a pass.
    independent_axes: tuple[int, ...]


def plan_recurrence(lowering: Lowering, name: str, definition: Expr) -> RecurrencePlan:
    """Choose the axes. Refuses a self-read that is not well founded."""
    lowering.refuse(f"'{name}' reads itself, which cannot be lowered")


def lower_recurrence(lowering: Lowering, name: str, definition: Expr) -> ValueId:
    """The whole value of the observed ``name``, whose definition reads it."""
    plan_recurrence(lowering, name, definition)
    raise AssertionError("unreachable: the plan refuses")
