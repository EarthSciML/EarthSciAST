"""What an expression is lowered under, and what lowering one gives."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field

from .nodes import Affine, AxisPosition, ElementType, Shape, ValueId


@dataclass(frozen=True)
class SweepScope:
    """The recurrence whose loop body is being lowered."""

    #: The variable that reads itself.
    name: str
    #: The axis of the variable the loop runs along.
    axis: int
    #: The loop's zero-based counter.
    counter: ValueId
    #: The variable's values so far, in its whole shape: NaN where there is none.
    carried: ValueId
    #: The first index value of each axis.
    origin: tuple[int, ...] = ()
    #: Which member of a stacked group is being computed, counted from zero. The
    #: members are the last axis, and each reads those before it at the same cell.
    member: int | None = None


@dataclass(frozen=True)
class Scope:
    """Where an expression is evaluated. Make a new one to change anything:
    lowering remembers its results by the identity of the scope."""

    #: The extents of the axes the expression is evaluated over.
    box: Shape = ()
    #: Index symbol to the value the author gives it, which is one-based.
    symbols: Mapping[str, Affine] = field(default_factory=dict)
    #: The conjunction of the conditions the expression is under, a bool value
    #: that broadcasts to the box.
    guard: ValueId | None = None
    sweep: SweepScope | None = None
    #: The precision arithmetic is done in.
    element_type: ElementType = "float64"

    @property
    def per_cell(self) -> bool:
        """Whether an expression is one number per position of the box. Otherwise
        it may be a whole array, whose axes are its own."""
        return bool(self.box or self.symbols)


@dataclass(frozen=True)
class Lowered:
    """The result of lowering one expression.

    ``value`` is a :data:`ValueId` (an ``int``), an index form whose value is not
    needed yet, or a literal, which is always a ``float``. A value has the shape
    of the scope's box, or rank 0, or, where the box is ``()``, the shape of a
    whole array.
    """

    value: ValueId | Affine | float
    #: The index sets of a whole-array value where they are known, else ``None``.
    axes: tuple[str, ...] | None = None


# --------------------------------------------------------------------------- #
# Arithmetic on index forms
# --------------------------------------------------------------------------- #


def add_affine(a: Affine, b: Affine) -> Affine:
    return Affine.of(a.constant + b.constant, (*a.terms, *b.terms))


def scale_affine(a: Affine, factor: int) -> Affine:
    return Affine.of(a.constant * factor, ((term, c * factor) for term, c in a.terms))


def shift_affine(a: Affine, offset: int) -> Affine:
    return Affine(a.constant + offset, a.terms)


def as_affine(value: ValueId | Affine | float) -> Affine | None:
    """An index form for one, or for a literal integer; ``None`` for the rest."""
    if isinstance(value, Affine):
        return value
    if isinstance(value, float) and value.is_integer():
        return Affine(int(value))
    return None


def affine_bounds(form: Affine, box: Shape) -> tuple[int, int] | None:
    """The least and greatest value of ``form`` over ``box``, or ``None`` when it
    reads a run-time value. An empty box gives an empty interval."""
    if 0 in box:
        return (0, -1)
    low = high = form.constant
    for term, coefficient in form.terms:
        if not isinstance(term, AxisPosition):
            return None
        reach = coefficient * (box[term.axis] - 1)
        low += min(0, reach)
        high += max(0, reach)
    return low, high
