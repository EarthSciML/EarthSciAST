"""The region cover of an arrayed unknown (esm-spec §4.9.4 item 2, Q-149).

An arrayed unknown counts as one unknown, and the equations that write it as
one equation, when the regions their left-hand sides write cover its index
space exactly once. This module reads the region one left-hand side writes
(:func:`lhs_region`), the index space a declared shape gives
(:func:`declared_space`), and checks a set of regions against a space
(:func:`cover_defect`) without enumerating elements: a bounding-box tree prunes overlap queries,
arithmetic on starts and steps decides whether two stepped axes share an index,
and counts of written elements locate a gap.

A region is :data:`WHOLE` (the whole variable), a box (one :data:`Axis` per
axis), or ``None`` when the left-hand side is of a form the spec does not
analyse, in which case the cover is not checked.
"""

from __future__ import annotations

import math
from dataclasses import dataclass
from itertools import pairwise
from typing import Any

from .classification import _args, _field, _is_time_derivative, _op, _slot
from .esm_types import ExprNode
from .expr_walk import walk_once
from .substitute import substitute

#: The indices ``lo, lo + step, …, hi`` along one axis: ``hi`` is one of them,
#: ``step`` is positive, and it is 1 when there is a single index. Empty when
#: ``hi < lo``.
Axis = tuple[int, int, int]
Box = tuple[Axis, ...]

#: The region of a whole-variable left-hand side (``u``, ``D(u)``).
WHOLE = "whole"


def _int_literal(x: Any) -> bool:
    return isinstance(x, int) and not isinstance(x, bool)


def _strip_time_derivative(node: Any) -> Any:
    if _is_time_derivative(node):
        args = _args(node)
        return args[0] if len(args) == 1 else None
    return node


def writes_elementwise(lhs: Any) -> bool:
    """A left-hand side containing ``index`` or ``faq``: its target is arrayed
    even when it declares no ``shape`` (esm-spec §4.9.4 item 2)."""
    return any(_op(node) in ("index", "faq") for node in walk_once(lhs))


def lhs_region(lhs: Any, index_sets: dict[str, Any]) -> Box | str | None:
    """The region ``lhs`` writes, or ``None`` when it is unanalysable.

    ``u`` and ``D(u)`` write the whole variable; ``index(u, k…)`` (or its
    ``D``) with integer-literal subscripts writes one element; a ``faq`` over
    such a target whose subscripts are distinct output indices ``s``, ``s + c``
    or ``s - c``, each ranging over ``[start, stop]``, ``[start, step, stop]`` or
    ``{"from": <interval>}``, writes a box. Every other form is unanalysable.
    """
    target = _strip_time_derivative(lhs)
    if isinstance(target, str):
        return WHOLE
    if _op(target) == "index":
        args = _args(target)
        if len(args) < 2 or not isinstance(args[0], str):
            return None
        if not all(_int_literal(k) for k in args[1:]):
            return None
        return tuple((k, k, 1) for k in args[1:])
    if _op(target) == "faq":
        return _faq_box(target, index_sets)
    return None


def _faq_box(node: Any, index_sets: dict[str, Any]) -> Box | None:
    if _args(node) or any(
        _slot(node, name, name) is not None for name in ("filter", "join", "key", "reduce")
    ):
        return None
    inner = _strip_time_derivative(_slot(node, "expr", "expr"))
    if _op(inner) != "index":
        return None
    args = _args(inner)
    if len(args) < 2 or not isinstance(args[0], str):
        return None
    output_idx = _slot(node, "output_idx", "output_idx") or []
    if not all(isinstance(s, str) for s in output_idx) or len(set(output_idx)) != len(output_idx):
        return None
    ranges = _slot(node, "ranges", "ranges") or {}
    used: list[str] = []
    box: list[Axis] = []
    for sub in args[1:]:
        shifted = _shifted_index(sub)
        if shifted is None or shifted[0] not in output_idx:
            return None
        name, offset = shifted
        extent = _range_extent(ranges.get(name), index_sets)
        if extent is None:
            return None
        used.append(name)
        lo, hi, step = extent
        box.append((lo + offset, hi + offset, step))
    if sorted(used) != sorted(output_idx):
        return None
    return tuple(box)


def _shifted_index(sub: Any) -> tuple[str, int] | None:
    """``s`` → ``(s, 0)``; ``s + c`` / ``c + s`` → ``(s, c)``; ``s - c`` →
    ``(s, -c)``; anything else ``None``."""
    if isinstance(sub, str):
        return sub, 0
    args = _args(sub)
    if len(args) != 2:
        return None
    a, b = args
    if _op(sub) == "+":
        if isinstance(a, str) and _int_literal(b):
            return a, b
        if isinstance(b, str) and _int_literal(a):
            return b, a
    if _op(sub) == "-" and isinstance(a, str) and _int_literal(b):
        return a, -b
    return None


def _interval_size(entry: Any) -> int | None:
    if _field(entry, "kind") != "interval":
        return None
    size = _field(entry, "size")
    return size if _int_literal(size) else None


def _stepped(start: int, step: int, stop: int) -> Axis | None:
    """The indices of ``[start, step, stop]``, or ``None`` for a zero step."""
    if step == 0:
        return None
    count = max((stop - start) // step + 1, 0)
    last = start + (count - 1) * step
    if count <= 1:
        return start, last if count else start - 1, 1
    return min(start, last), max(start, last), abs(step)


def _range_extent(spec: Any, index_sets: dict[str, Any]) -> Axis | None:
    if isinstance(spec, (list, tuple)):
        if not all(_int_literal(v) for v in spec):
            return None
        if len(spec) == 2:
            return _stepped(spec[0], 1, spec[1])
        return _stepped(*spec) if len(spec) == 3 else None
    if isinstance(spec, dict) and set(spec) == {"from"} and isinstance(spec["from"], str):
        size = _interval_size(index_sets.get(spec["from"]))
        return None if size is None else (1, size, 1)
    return None


def with_own_loops(lhs: Any, rhs: Any) -> Any:
    """``lhs`` with its loops written on it, or ``None`` when it has none to
    write. The subscripts of a bare-index definition ``index(u, k…) ~ faq{k…}(…)``
    are bound by its right-hand side (esm-spec §6.3.1), so its left-hand side alone
    is ``faq{k…}(index(u, k…))``. Any other form is already complete, unless a
    subscript reads a loop symbol, a name with no dot, that nothing binds this way."""
    args = _args(lhs)
    if _op(lhs) != "index" or not any(
        isinstance(node, str) and "." not in node for sub in args[1:] for node in walk_once(sub)
    ):
        return lhs
    ranges = _slot(rhs, "ranges", "ranges") or {}
    if (
        _op(rhs) != "faq"
        or not isinstance(args[0], str)
        or args[1:] != list(_slot(rhs, "output_idx", "output_idx") or [])
        or not all(isinstance(s, str) and s in ranges for s in args[1:])
    ):
        return None
    return ExprNode(
        op="faq",
        args=[],
        output_idx=list(args[1:]),
        ranges={s: ranges[s] for s in args[1:]},
        expr=lhs,
    )


def same_cells(a: Any, b: Any, shape: list[str] | None, index_sets: dict[str, Any]) -> bool:
    """Whether two left-hand sides write the same elements of one variable in
    the same loops, so their right-hand sides add element by element
    (esm-libraries-spec §4.7.1 step 3).

    Both name the same variable, whose declared ``shape`` is given when it has
    one. Equal left-hand sides do, and two whole-variable ones. A whole-variable
    and a per-cell one do when the per-cell one runs over the whole variable,
    one loop per axis in axis order. Two per-cell ones do when, pairing their
    output indices in order, the ranges visit the same indices in the same order
    and the subscripts are equal. A form this cannot decide does not."""
    whole_a, whole_b = (isinstance(_strip_time_derivative(lhs), str) for lhs in (a, b))
    if a == b or (whole_a and whole_b):
        return True
    cells_a, cells_b = _cells(a), _cells(b)
    if whole_a or whole_b:
        cells = cells_b if whole_a else cells_a
        return cells is not None and _whole_variable(cells, shape, index_sets)
    if cells_a is None or cells_b is None or len(cells_a.loops) != len(cells_b.loops):
        return False
    paired = dict(zip(cells_b.loops, cells_a.loops, strict=True))
    if len(cells_a.subscripts) != len(cells_b.subscripts) or not all(
        _same_subscript(x, substitute(y, paired))
        for x, y in zip(cells_a.subscripts, cells_b.subscripts, strict=True)
    ):
        return False
    return all(
        _same_range(cells_a.ranges[s], _renamed_range(cells_b.ranges[t], paired), axis, index_sets)
        for t, s in paired.items()
        for axis in [_axis_set(cells_a, s, shape)]
    )


@dataclass(frozen=True)
class _Cells:
    """A per-cell left-hand side: the output indices of its ``faq`` (none for
    ``index(u, …)``), their ranges, and the subscripts of the variable."""

    loops: list[str]
    ranges: dict[str, Any]
    subscripts: list[Any]


def _cells(lhs: Any) -> _Cells | None:
    """``lhs`` read as a per-cell write, or ``None`` when it is not one or its
    ``faq`` does more than range over its output indices."""
    node = _strip_time_derivative(lhs)
    loops: list[str] = []
    ranges: dict[str, Any] = {}
    if _op(node) == "faq":
        if any(_slot(node, name, name) is not None for name in ("filter", "join", "key")):
            return None
        loops = list(_slot(node, "output_idx", "output_idx") or [])
        ranges = dict(_slot(node, "ranges", "ranges") or {})
        node = _strip_time_derivative(_slot(node, "expr", "expr"))
        if not all(isinstance(s, str) for s in loops) or sorted(loops) != sorted(ranges):
            return None
    args = _args(node)
    if _op(node) != "index" or len(args) < 2 or not isinstance(args[0], str):
        return None
    return _Cells(loops, ranges, args[1:])


def _whole_variable(cells: _Cells, shape: list[str] | None, index_sets: dict[str, Any]) -> bool:
    if [_shifted_index(s) for s in cells.subscripts] != [(s, 0) for s in cells.loops]:
        return False
    if shape and len(shape) != len(cells.loops):
        return False
    for axis, s in enumerate(cells.loops):
        spec = cells.ranges[s]
        if shape:
            if not _same_range({"from": shape[axis]}, spec, shape[axis], index_sets):
                return False
        elif _set_name(spec) is None:
            # No declared extent: a range that starts at 1 may be all of it.
            visited = _visited(spec, None, index_sets)
            if visited is None or (visited.start, visited.step) != (1, 1):
                return False
    return True


def _axis_set(cells: _Cells, loop: str, shape: list[str] | None) -> str | None:
    """The index set ``shape`` names on the axis ``loop`` subscripts."""
    if not shape or len(shape) != len(cells.subscripts):
        return None
    for axis, sub in enumerate(cells.subscripts):
        if (_shifted_index(sub) or (None,))[0] == loop:
            return shape[axis]
    return None


def _same_subscript(a: Any, b: Any) -> bool:
    shifted = _shifted_index(a)
    return a == b or (shifted is not None and shifted == _shifted_index(b))


def _renamed_range(spec: Any, names: dict[str, str]) -> Any:
    if isinstance(spec, dict) and spec.get("of"):
        return {**spec, "of": [names.get(s, s) for s in spec["of"]]}
    return spec


def _set_name(spec: Any) -> str | None:
    """The index set of a ``{"from": <set>}`` range without ``of``."""
    if isinstance(spec, dict) and set(spec) == {"from"} and isinstance(spec["from"], str):
        return spec["from"]
    return None


def _same_range(a: Any, b: Any, axis: str | None, index_sets: dict[str, Any]) -> bool:
    """Two ranges visit the same indices in the same order. Two that both name
    an index set name the same one: a ``faq`` aligns by the names of its sets
    (esm-spec §4.3.4), not by their sizes."""
    if isinstance(a, dict) and isinstance(b, dict):
        return a == b
    visited = _visited(a, axis, index_sets)
    return visited is not None and visited == _visited(b, axis, index_sets)


def _visited(spec: Any, axis: str | None, index_sets: dict[str, Any]) -> range | None:
    """The indices a range visits, in order. A ``{"from": <set>}`` range is read
    only when ``set`` is the axis's own, or the axis has none."""
    name = _set_name(spec)
    if name is not None:
        size = _interval_size(index_sets.get(name))
        return None if size is None or axis not in (None, name) else range(1, size + 1)
    if not isinstance(spec, (list, tuple)) or not all(_int_literal(v) for v in spec):
        return None
    if len(spec) not in (2, 3) or (len(spec) == 3 and spec[1] == 0):
        return None
    start, step, stop = (spec[0], 1, spec[1]) if len(spec) == 2 else spec
    visited = range(start, stop + (1 if step > 0 else -1), step)
    return visited if len(visited) != 1 else range(start, start + 1)


def declared_space(shape: list[str] | None, index_sets: dict[str, Any]) -> Box | None:
    """``[1, size]`` per axis of a declared ``shape`` whose every index set is
    an ``interval`` with a ``size``; ``None`` otherwise."""
    if not shape:
        return None
    sizes = [_interval_size(index_sets.get(axis)) for axis in shape]
    if any(size is None for size in sizes):
        return None
    return tuple((1, size, 1) for size in sizes)  # type: ignore[misc]


@dataclass(frozen=True)
class CoverDefect:
    """Why a set of regions does not cover a space exactly once: ``kind`` is
    ``"gap"``, ``"overlap"`` or ``"outside"``, ``element`` the one element it
    names and ``regions`` the indices of the regions involved."""

    kind: str
    element: tuple[int, ...] | None
    regions: tuple[int, ...] = ()


def cover_defect(
    regions: list[Box | str], space: Box | None, shape_axes: int | None = None
) -> CoverDefect | None:
    """The first way ``regions`` fail to cover ``space`` exactly once, or
    ``None`` when they do.

    ``space`` is the declared index space, or ``None`` for the smallest box
    containing every element written (on each axis, from the smallest index
    written to the largest, so an undeclared array may start anywhere and
    nothing lies outside it); ``shape_axes`` is the
    declared rank when one is known. Boxes whose rank differs from the space's
    (or from each other's) are not analysable together, and are not refused:
    the result is then ``None`` as well.
    """
    ranks = {len(r) for r in regions if r != WHOLE}
    if space is not None:
        ranks.add(len(space))
    elif shape_axes:
        ranks.add(shape_axes)
    if len(ranks) > 1:
        return None
    nonempty = [
        (i, r) for i, r in enumerate(regions) if r == WHOLE or all(lo <= hi for lo, hi, _ in r)
    ]
    if space is None:
        if not ranks:
            # Only whole-variable regions and no known rank: one covers it.
            wholes = [i for i, _ in nonempty]
            return CoverDefect("overlap", None, tuple(wholes[:2])) if len(wholes) > 1 else None
        rank = ranks.pop()
        written = [r for _, r in nonempty if r != WHOLE]
        space = tuple(
            (
                min([r[axis][0] for r in written] or [1]),
                max([r[axis][1] for r in written] or [1]),
                1,
            )
            for axis in range(rank)
        )
    for i, r in nonempty:
        outside = None if r == WHOLE else _outside_element(r, space)
        if outside is not None:
            return CoverDefect("outside", outside, (i,))
    resolved = [(i, space if r == WHOLE else r) for i, r in nonempty]
    if _strips_cover(resolved, space):
        return None
    overlap = _first_overlap(resolved)
    if overlap is not None:
        return overlap
    if sum(_volume(b) for _, b in resolved) < _volume(space):
        return CoverDefect("gap", _first_uncovered([b for _, b in resolved], space))
    return None


def _strips_cover(boxes: list[tuple[int, Box]], space: Box) -> bool:
    """Certify an exact strip partition by chaining projected intervals."""
    if len(boxes) < 2:
        return False
    axis = next((d for d, extent in enumerate(space) if boxes[0][1][d] != extent), None)
    if axis is None:
        return False
    stride = None
    ends: dict[int, int] = {}
    for _, box in boxes:
        if any(d != axis and box[d] != extent for d, extent in enumerate(space)):
            return False
        lo, hi, step = box[axis]
        # A singleton has no spacing and can join any residue chain.
        if lo != hi:
            if stride is not None and step != stride:
                return False
            stride = step
        if lo in ends:
            return False
        ends[lo] = hi
    stride = stride or 1
    start, stop, _ = space[axis]
    # Each residue class must form one unbroken chain. A missing
    # start fails immediately, so even a large stride costs O(boxes).
    for first in range(start, min(start + stride, stop + 1)):
        while first <= stop:
            end = ends.pop(first, None)
            if end is None:
                return False
            first = end + stride
    return not ends


def _outside_element(box: Box, space: Box) -> tuple[int, ...] | None:
    if all(lo >= slo and hi <= shi for (lo, hi, _), (slo, shi, _) in zip(box, space, strict=True)):
        return None
    return tuple(
        lo if lo < slo else (hi if hi > shi else lo)
        for (lo, hi, _), (slo, shi, _) in zip(box, space, strict=True)
    )


def _count(axis: Axis, upto: int | None = None) -> int:
    """How many indices the axis holds, up to ``upto`` when given."""
    lo, hi, step = axis
    if upto is not None:
        hi = min(hi, upto)
    return (hi - lo) // step + 1 if hi >= lo else 0


def _volume(box: Box) -> int:
    return math.prod(map(_count, box))


def _intersects(a: Box, b: Box) -> bool:
    """The boxes' extents meet; when neither has a step, so do the boxes."""
    return all(lo <= ohi and olo <= hi for (lo, hi, _), (olo, ohi, _) in zip(a, b, strict=True))


def _common_index(a: Axis, b: Axis) -> int | None:
    """The smallest index two axes share. ``a``'s indices are ``lo + step * k``;
    the ones ``b``'s step also reaches recur every ``lcm`` of the two steps."""
    (lo, hi, step), (olo, ohi, ostep) = a, b
    divisor = math.gcd(step, ostep)
    if (olo - lo) % divisor:
        return None
    period = ostep // divisor
    k = (olo - lo) // divisor * pow(step // divisor, -1, period) % period
    index = lo + k * step
    lcm = step * period
    start = max(lo, olo)
    index += -((index - start) // lcm) * lcm
    return index if index <= min(hi, ohi) else None


def _common_element(a: Box, b: Box) -> tuple[int, ...] | None:
    element = tuple(_common_index(x, y) for x, y in zip(a, b, strict=True))
    return None if None in element else element  # type: ignore[return-value]


def _is_dense(box: Box) -> bool:
    return all(step == 1 for _, _, step in box)


@dataclass
class _BoxIndex:
    """Balanced k-d tree over both endpoints of each box axis.

    An overlap is an orthogonal query in 2d endpoint dimensions. Nodes
    wholly inside it contribute their minimum sweep rank without descent,
    bounding visits by O(n^(1 - 1/(2d))) for fixed box rank d. That shortcut
    needs every box in the node to be ``dense`` (no step): two stepped boxes can
    interleave, so those are compared one by one.
    """

    bounds: Box
    inner: Box
    earliest: int
    dense: bool
    children: tuple[_BoxIndex, ...] = ()

    @classmethod
    def build(cls, boxes: list[tuple[int, Box]], depth: int = 0) -> _BoxIndex:
        if len(boxes) == 1:
            rank, box = boxes[0]
            return cls(box, box, rank, _is_dense(box))
        rank = len(boxes[0][1])
        axis, end = depth % rank, (depth // rank) % 2
        boxes.sort(key=lambda rb: rb[1][axis][end])
        mid = len(boxes) // 2
        left, right = cls.build(boxes[:mid], depth + 1), cls.build(boxes[mid:], depth + 1)
        bounds = tuple(
            (min(lo, olo), max(hi, ohi), 1)
            for (lo, hi, _), (olo, ohi, _) in zip(left.bounds, right.bounds, strict=True)
        )
        inner = tuple(
            (max(lo, olo), min(hi, ohi), 1)
            for (lo, hi, _), (olo, ohi, _) in zip(left.inner, right.inner, strict=True)
        )
        return cls(
            bounds,
            inner,
            min(left.earliest, right.earliest),
            left.dense and right.dense,
            (left, right),
        )

    def first_before(self, box: Box, before: int) -> int:
        if self.earliest >= before or not _intersects(self.bounds, box):
            return before
        if self.dense and _is_dense(box) and _intersects(self.inner, box):
            return self.earliest
        if not self.children:
            return before if _common_element(self.bounds, box) is None else self.earliest
        for child in self.children:
            before = child.first_before(box, before)
        return before


def _first_overlap(boxes: list[tuple[int, Box]]) -> CoverDefect | None:
    """Find the first intersecting pair in first-axis sweep order."""
    ordered = sorted(boxes, key=lambda ib: ib[1][0][0])
    if all(a[0][1] < b[0][0] for (_, a), (_, b) in pairwise(ordered)):
        return None
    index = _BoxIndex.build([(rank, box) for rank, (_, box) in enumerate(ordered)])
    for rank, (i, box) in enumerate(ordered):
        other_rank = index.first_before(box, rank)
        if other_rank < rank:
            j, other = ordered[other_rank]
            return CoverDefect("overlap", _common_element(box, other), tuple(sorted((j, i))))
    return None


def _first_uncovered(boxes: list[Box], space: Box) -> tuple[int, ...]:
    """The first element of ``space`` that none of the disjoint ``boxes`` inside
    it writes, when there is one. The shortfall of the slabs up to an index only
    grows with the index, so bisection finds the first slab with a gap on each
    axis in turn, however long the axis is."""
    element = []
    for d, (lo, hi, _) in enumerate(space):
        target = _volume(space[d + 1 :])
        projected = [(box[d], _volume(box[d + 1 :])) for box in boxes]
        first = lo
        while lo < hi:
            mid = (lo + hi) // 2
            written = sum(_count(axis, mid) * volume for axis, volume in projected)
            if written < (mid - first + 1) * target:
                hi = mid
            else:
                lo = mid + 1
        element.append(lo)
        boxes = [box for box in boxes if _common_index(box[d], (lo, lo, 1)) is not None]
    return tuple(element)


def show_element(name: str, element: tuple[int, ...]) -> str:
    return f"{name}[{', '.join(str(k) for k in element)}]"


def show_region(name: str, region: Box | str) -> str:
    """``u`` for the whole variable, ``u[2..9, 1]`` for a box, ``u[1..9 step 2]``
    for a stepped one."""
    if region == WHOLE:
        return f"{name} (whole)"
    axes = (
        str(lo) if lo == hi else f"{lo}..{hi}" + (f" step {step}" if step != 1 else "")
        for lo, hi, step in region
    )
    return f"{name}[{', '.join(axes)}]"
