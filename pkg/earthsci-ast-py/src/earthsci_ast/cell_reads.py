"""Subscripts of a value that changes from cell to cell of a whole-box evaluation.

A whole-box tier binds each loop symbol to an array holding one number per cell,
so a number that changes from cell to cell is an array too. In ``index(e, s…)``
only an ``e`` that is the same array at every cell may be read by position. One
that reads a loop symbol has, at each cell, either no axes, which no subscript
can address, or the axes of the arrays it combines. :class:`CellReader` writes
the second as an expression that subscripts those arrays and leaves each
per-cell number the reading cell's own.
"""

from __future__ import annotations

import math
from collections.abc import Callable, Sequence
from dataclasses import dataclass

from .esm_types import Expr, ExprNode
from .index_ranges import is_empty_region, region_value_axes

Shape = tuple[int, ...]


def _node(op: str, *args: Expr) -> ExprNode:
    return ExprNode(op=op, args=list(args))


class UnreadableCellError(Exception):
    """No expression reads this element of an array that changes between cells."""


@dataclass(frozen=True)
class CellReader:
    """Reads elements of expressions over one box.

    ``shape_of`` gives the shape an expression has at one cell, or ``None`` where
    that is not known. ``varies`` says whether an expression reads a loop symbol
    of the box, ``bounds`` the least and greatest value of such a symbol, and
    ``scalar_operator`` the scalar operator an elementwise node applies.
    """

    shape_of: Callable[[Expr], Shape | None]
    varies: Callable[[Expr], bool]
    bounds: Callable[[str], tuple[float, float] | None]
    scalar_operator: Callable[[Expr], str | None]

    def element(self, array: Expr, subscripts: Sequence[Expr]) -> Expr:
        """``array`` at one subscript per axis, and 0 outside its extent, which
        is what a gather of a computed array reads there (esm-spec §4.3.3)."""
        shape = self._shape(array)
        if len(shape) != len(subscripts):
            raise UnreadableCellError(
                f"index got {len(subscripts)} indices for an array of shape {shape}"
            )
        checks: list[Expr] = []
        inside: list[Expr] = []
        for s, n in zip(subscripts, shape):
            if self._within(s, n):
                inside.append(s)
                continue
            # Subscripts round half to even, so n + 0.5 is outside where n is odd.
            checks += [_node(">", s, 0.5), _node("<=" if n % 2 == 0 else "<", s, n + 0.5)]
            inside.append(_node("min", _node("max", s, 1), max(n, 1)))
        if 0 in shape:
            return 0.0
        read = self._read(array, inside)
        return _node("ifelse", _node("and", *checks), read, 0.0) if checks else read

    def _shape(self, e: Expr) -> Shape:
        shape = self.shape_of(e)
        if shape is None:
            raise UnreadableCellError(
                "index reads a value that changes with a loop symbol and whose shape is not known"
            )
        return shape

    def _within(self, subscript: Expr, extent: int) -> bool:
        if isinstance(subscript, str):
            found = self.bounds(subscript)
        elif isinstance(subscript, (int, float)):
            found = (subscript, subscript)
        else:
            found = None
        return found is not None and 1 <= found[0] and found[1] <= extent

    def _read(self, e: Expr, at: list[Expr]) -> Expr:
        """``e``, an array, at subscripts inside its extent."""
        if not isinstance(e, ExprNode) or not self.varies(e) or e.op == "faq":
            return _node("index", e, *at)
        if e.op == "index":
            # Its own subscripts are not known to be inside, so the gather stays whole.
            return _node("index", *e.args, *at)
        if e.op == "Pre":
            return self._read(e.args[0], at)
        if e.op == "transpose":
            return self._read_transpose(e, at)
        by_position = {
            "makearray": self._read_makearray,
            "reshape": self._read_reshape,
            "concat": self._read_concat,
        }.get(e.op)
        if by_position is not None:
            return by_position(e, [_whole(s) for s in at])
        op = self.scalar_operator(e)
        if op is None:
            raise UnreadableCellError(f"index reads a {e.op!r} that changes with a loop symbol")
        left = e.op == "broadcast"
        return _node(op, *(self._read_operand(arg, at, left) for arg in e.args))

    def _read_operand(self, e: Expr, at: list[Expr], left: bool) -> Expr:
        shape = self._shape(e)
        if not shape:
            return e
        own = at[: len(shape)] if left else at[-len(shape) :]
        return self._read(e, [1 if n == 1 else s for s, n in zip(own, shape)])

    def _read_makearray(self, e: ExprNode, at: list[Expr]) -> Expr:
        if e.output_idx and e.output_idx != at:
            raise UnreadableCellError("index reads a lifted makearray that changes between cells")
        result: Expr = 0.0
        for region, value in zip(e.regions or [], e.values or []):
            if is_empty_region(region):
                continue
            shape = self._shape(value)
            if shape:
                singleton = [lo == hi for lo, hi in region]
                axes = region_value_axes(len(shape), singleton)
                value = self._read(value, [_shifted(at[d], 1 - region[d][0]) for d in axes])
            member = [
                _node(op, s, bound)
                for s, (lo, hi) in zip(at, region)
                for op, bound in ((">", lo - 0.5), ("<", hi + 0.5))
            ]
            result = _node("ifelse", _node("and", *member), value, result)
        return result

    def _read_transpose(self, e: ExprNode, at: list[Expr]) -> Expr:
        rank = len(self._shape(e.args[0]))
        if e.perm is None and rank == 1:
            return self._read(e.args[0], at[1:])
        source: list[Expr] = [1] * rank
        for axis, s in zip(e.perm if e.perm is not None else reversed(range(rank)), at):
            source[axis] = s
        return self._read(e.args[0], source)

    def _read_reshape(self, e: ExprNode, at: list[Expr]) -> Expr:
        """Column-major: the elements keep their place in first-axis-fastest order."""
        source, target = self._shape(e.args[0]), self._shape(e)
        if not source or math.prod(source) != math.prod(target):
            raise UnreadableCellError(f"cannot reshape an array of shape {source} into {target}")
        if source == target:
            return self._read(e.args[0], at)
        strides = [math.prod(target[:d]) for d in range(len(target))]
        place = _node("+", *(_node("*", _shifted(s, -1), k) for s, k in zip(at, strides)))
        found: list[Expr] = []
        for d, n in enumerate(source):
            above = _node("floor", _node("/", place, math.prod(source[:d])))
            wraps = _node("floor", _node("/", place, math.prod(source[: d + 1])))
            found.append(_node("+", _node("-", above, _node("*", n, wraps)), 1))
        return self._read(e.args[0], found)

    def _read_concat(self, e: ExprNode, at: list[Expr]) -> Expr:
        axis = (e.axis or 0) % len(at)
        parts, start = [], 0
        for arg in e.args:
            shape = self._shape(arg)
            parts.append((start, arg, shape))
            start += shape[axis] if shape else 1
        result: Expr = 0.0
        for start, arg, shape in reversed(parts):
            stop = start + (shape[axis] if shape else 1)
            here = _node("min", _node("max", _shifted(at[axis], -start), 1), stop - start)
            value = self._read(arg, [*at[:axis], here, *at[axis + 1 :]]) if shape else arg
            result = _node("ifelse", _node("<", at[axis], stop + 0.5), value, result)
        return result


def _shifted(e: Expr, by: int) -> Expr:
    return e if by == 0 else _node("+", e, by)


def _whole(e: Expr) -> Expr:
    """The position the subscript ``e`` names: the nearest, a half to the even."""
    if isinstance(e, (str, int)):
        return e
    up = _node("floor", _node("+", e, 0.5))
    tie = _node("==", _node("-", up, e), 0.5)
    odd = _node("!=", _node("*", 2, _node("floor", _node("/", up, 2))), up)
    return _node("ifelse", _node("and", tie, odd), _shifted(up, -1), up)
