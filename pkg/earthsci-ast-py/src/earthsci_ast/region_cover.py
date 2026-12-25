"""The region cover of an arrayed unknown (esm-spec §4.9.4 item 2, Q-149).

An arrayed unknown counts as one unknown, and the equations that write it as
one equation, when the regions their left-hand sides write cover its index
space exactly once. This module reads the region one left-hand side writes
(:func:`lhs_region`), the index space a declared shape gives
(:func:`declared_space`), and checks a set of regions against a space
(:func:`cover_defect`) without enumerating elements: a bounding-box tree prunes overlap queries,
and slab volumes locate a gap.

A region is :data:`WHOLE` (the whole variable), a box (one inclusive
``(start, stop)`` pair per axis), or ``None`` when the left-hand side is of a
form the spec does not analyse, in which case the cover is not checked.
"""

from __future__ import annotations

from dataclasses import dataclass
from itertools import pairwise
from typing import Any

from .classification import _args, _field, _is_time_derivative, _op, _slot
from .expr_walk import walk_once

Box = tuple[tuple[int, int], ...]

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
    or ``s - c``, each ranging over ``[start, stop]``, ``[start, 1, stop]`` or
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
        return tuple((k, k) for k in args[1:])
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
    box: list[tuple[int, int]] = []
    for sub in args[1:]:
        shifted = _shifted_index(sub)
        if shifted is None or shifted[0] not in output_idx:
            return None
        name, offset = shifted
        extent = _range_extent(ranges.get(name), index_sets)
        if extent is None:
            return None
        used.append(name)
        box.append((extent[0] + offset, extent[1] + offset))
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


def _range_extent(spec: Any, index_sets: dict[str, Any]) -> tuple[int, int] | None:
    if isinstance(spec, (list, tuple)):
        if not all(_int_literal(v) for v in spec):
            return None
        if len(spec) == 2:
            return spec[0], spec[1]
        if len(spec) == 3 and spec[1] == 1:
            return spec[0], spec[2]
        return None
    if isinstance(spec, dict) and set(spec) == {"from"} and isinstance(spec["from"], str):
        size = _interval_size(index_sets.get(spec["from"]))
        return None if size is None else (1, size)
    return None


def declared_space(shape: list[str] | None, index_sets: dict[str, Any]) -> Box | None:
    """``[1, size]`` per axis of a declared ``shape`` whose every index set is
    an ``interval`` with a ``size``; ``None`` otherwise."""
    if not shape:
        return None
    sizes = [_interval_size(index_sets.get(axis)) for axis in shape]
    if any(size is None for size in sizes):
        return None
    return tuple((1, size) for size in sizes)  # type: ignore[misc]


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
        (i, r) for i, r in enumerate(regions) if r == WHOLE or all(lo <= hi for lo, hi in r)
    ]
    if space is None:
        if not ranks:
            # Only whole-variable regions and no known rank: one covers it.
            wholes = [i for i, _ in nonempty]
            return CoverDefect("overlap", None, tuple(wholes[:2])) if len(wholes) > 1 else None
        rank = ranks.pop()
        written = [r for _, r in nonempty if r != WHOLE]
        space = tuple(
            (min([r[axis][0] for r in written] or [1]), max([r[axis][1] for r in written] or [1]))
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
        return CoverDefect("gap", _uncovered_element([b for _, b in resolved], space))
    return None


def _strips_cover(boxes: list[tuple[int, Box]], space: Box) -> bool:
    """Certify an exact strip partition by chaining projected intervals."""
    if len(boxes) < 2:
        return False
    axis = next((d for d, extent in enumerate(space) if boxes[0][1][d] != extent), None)
    if axis is None:
        return False
    ends: dict[int, int] = {}
    for _, box in boxes:
        if any(d != axis and box[d] != extent for d, extent in enumerate(space)):
            return False
        lo, hi = box[axis]
        if lo in ends:
            return False
        ends[lo] = hi
    start, stop = space[axis]
    for i in range(len(boxes)):
        end = ends.get(start)
        if end is None:
            return False
        if end == stop:
            return i == len(boxes) - 1
        start = end + 1
    return False


def _outside_element(box: Box, space: Box) -> tuple[int, ...] | None:
    if all(lo >= slo and hi <= shi for (lo, hi), (slo, shi) in zip(box, space, strict=True)):
        return None
    return tuple(
        lo if lo < slo else (hi if hi > shi else lo)
        for (lo, hi), (slo, shi) in zip(box, space, strict=True)
    )


def _volume(box: Box) -> int:
    volume = 1
    for lo, hi in box:
        volume *= hi - lo + 1
    return volume


def _intersects(a: Box, b: Box) -> bool:
    return all(lo <= ohi and olo <= hi for (lo, hi), (olo, ohi) in zip(a, b, strict=True))


@dataclass
class _BoxIndex:
    """Balanced k-d tree over both endpoints of each box axis.

    An overlap is an orthogonal query in 2d endpoint dimensions. Nodes
    wholly inside it contribute their minimum sweep rank without descent,
    bounding visits by O(n^(1 - 1/(2d))) for fixed box rank d.
    """

    bounds: Box
    inner: Box
    earliest: int
    children: tuple[_BoxIndex, ...] = ()

    @classmethod
    def build(cls, boxes: list[tuple[int, Box]], depth: int = 0) -> _BoxIndex:
        if len(boxes) == 1:
            rank, box = boxes[0]
            return cls(box, box, rank)
        rank = len(boxes[0][1])
        axis, end = depth % rank, (depth // rank) % 2
        boxes.sort(key=lambda rb: rb[1][axis][end])
        mid = len(boxes) // 2
        left, right = cls.build(boxes[:mid], depth + 1), cls.build(boxes[mid:], depth + 1)
        bounds = tuple(
            (min(lo, olo), max(hi, ohi))
            for (lo, hi), (olo, ohi) in zip(left.bounds, right.bounds, strict=True)
        )
        inner = tuple(
            (max(lo, olo), min(hi, ohi))
            for (lo, hi), (olo, ohi) in zip(left.inner, right.inner, strict=True)
        )
        return cls(bounds, inner, min(left.earliest, right.earliest), (left, right))

    def first_before(self, box: Box, before: int) -> int:
        if self.earliest >= before or not _intersects(self.bounds, box):
            return before
        if _intersects(self.inner, box):
            return self.earliest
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
            element = tuple(max(lo, olo) for (lo, _), (olo, _) in zip(box, other, strict=True))
            return CoverDefect("overlap", element, tuple(sorted((j, i))))
    return None


def _uncovered_element(boxes: list[Box], space: Box) -> tuple[int, ...] | None:
    """Find the first deficient slab by tracking projected volumes at its
    boundaries, then search only that slab on the remaining axes."""
    if not space:
        return None
    (lo, hi), rest = space[0], space[1:]
    events = {lo: 0}
    for box in boxes:
        start, end = box[0]
        volume = _volume(box[1:])
        events[start] = events.get(start, 0) + volume
        if end < hi:
            events[end + 1] = events.get(end + 1, 0) - volume
    target = _volume(rest)
    covered = 0
    for at, delta in sorted(events.items()):
        covered += delta
        if covered < target:
            if not rest:
                return (at,)
            slab = [box[1:] for box in boxes if box[0][0] <= at <= box[0][1]]
            inner = _uncovered_element(slab, rest)
            if inner is not None:
                return (at, *inner)
    return None


def show_element(name: str, element: tuple[int, ...]) -> str:
    return f"{name}[{', '.join(str(k) for k in element)}]"


def show_region(name: str, region: Box | str) -> str:
    """``u`` for the whole variable, ``u[2..9, 1]`` for a box."""
    if region == WHOLE:
        return f"{name} (whole)"
    axes = (str(lo) if lo == hi else f"{lo}..{hi}" for lo, hi in region)
    return f"{name}[{', '.join(axes)}]"
