"""Whether what defines an arrayed unknown covers its declared shape (esm-spec
§6.3 ``shape``, §4.3.1, §11.4.3), and whether an ``output_idx`` names each of
its symbols once (§4.3.1).

:mod:`.region_cover` reads the left-hand sides of the equations writing an
unknown and counts a whole-variable one (``u``, ``D(u)``) as covering
everything. This module reads the right-hand side of such an equation: an array
it builds has extents of its own, and they must be the declared ones. Called at
flatten, which every evaluator goes through, and by ``validate``. It also puts
an aggregation on the axes its index sets name, and repeats it along the ones a
singleton output index stands for (:func:`place_in_frame`). Mirrors Rust's
``shape_cover``.
"""

from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass, replace
from typing import Any

from .classification import _args, _op, _slot
from .esm_types import ExprNode
from .expr_walk import walk_once
from .index_alignment import ELEMENTWISE_OPS
from .index_ranges import makearray_extents

#: What a right-hand side gives values to: every element of the unknown (a
#: definition, or ``D(u)``), or the elements an initial condition sets, which
#: may be some of them (esm-spec §11.4.3).
WHOLE = "whole"
INITIAL = "initial"

#: The span of a singleton output index (``1``), which repeats along its axis.
REPEATS = "repeats"

#: The inclusive positions an array covers on one axis, :data:`REPEATS`, or
#: ``None`` when its range has no extent at flatten.
Span = tuple[int, int] | str | None


@dataclass(frozen=True)
class Mismatch:
    """An array whose extents are not the declared ones."""

    declared: tuple[int, ...]
    covered: tuple[tuple[int, int], ...]

    def message(self, name: str, shape: list[str], target: str) -> str:
        """The refusal's text for the unknown shown as ``name`` over ``shape``."""
        covered = ", ".join(f"{lo}:{hi}" for lo, hi in self.covered)
        if target == WHOLE:
            what = "the right-hand side defining it"
            rule = (
                "a right-hand side has the declared extent or one element on each axis "
                "(esm-spec §6.3, §4.3.4)"
            )
        else:
            what = "its initial condition"
            rule = (
                "an initial condition sets elements of its declared shape only (esm-spec §11.4.3)"
            )
        return (
            f"'{name}' declares shape [{', '.join(shape)}] with extents {list(self.declared)}, "
            f"but {what} covers [{covered}]; {rule}"
        )

    def details(self, name: str, shape: list[str]) -> dict[str, Any]:
        """The refusal's ``details`` payload."""
        return {
            "variable": name,
            "result_shape": list(shape),
            "declared_extents": list(self.declared),
            "covered": [list(span) for span in self.covered],
        }


def _outputs(node: Any) -> list:
    return list(_slot(node, "output_idx", "output_idx") or [])


def _is_singleton(sym: Any) -> bool:
    return type(sym) is int and sym == 1


def _named_sets(node: Any) -> list[str] | None:
    """The index sets the output indices range over, or ``None`` when one
    ranges over something else (an inline interval, a singleton)."""
    ranges = _slot(node, "ranges", "ranges") or {}
    sets = []
    for sym in _outputs(node):
        spec = ranges.get(sym) if isinstance(sym, str) else None
        if not isinstance(spec, dict) or not isinstance(spec.get("from"), str):
            return None
        sets.append(spec["from"])
    return sets


def _span(sym: Any, ranges: dict, extents: dict[str, int], cells: bool) -> Span:
    """The positions output index ``sym`` covers. A stepped range has one element
    per value, numbered ``1..n`` (esm-spec §4.3.1); with ``cells``, the whole
    right-hand side of an initial condition, it sets the cells its values name."""
    if _is_singleton(sym):
        return REPEATS
    spec = ranges.get(sym) if isinstance(sym, str) else None
    if isinstance(spec, (list, tuple)):
        if any(not isinstance(b, int) or isinstance(b, bool) for b in spec):
            return None
        if len(spec) == 2:
            return spec[0], spec[1]
        if len(spec) != 3 or spec[1] == 0:
            return None
        start, step, stop = spec
        if step == 1:
            return start, stop
        values = range(start, stop + (1 if step > 0 else -1), step)
        if cells and values:
            return min(values[0], values[-1]), max(values[0], values[-1])
        return 1, len(values)
    if isinstance(spec, dict) and isinstance(spec.get("from"), str) and not spec.get("of"):
        extent = extents.get(spec["from"])
        return None if extent is None else (1, extent)
    return None


def _aggregation_spans(
    node: Any, shape: list[str], extents: dict[str, int], cells: bool
) -> list[Span] | None:
    outputs = _outputs(node)
    # A value-invention node's extent is the count of the values it finds.
    if (
        not outputs
        or _slot(node, "distinct", "distinct") is True
        or _op(_slot(node, "expr", "expr")) == "distinct"
        or first_repeated(outputs) is not None
    ):
        return None
    sets = _named_sets(node)
    if (
        sets is not None
        and len(set(sets)) == len(sets)
        and (len(set(shape)) == len(shape) or set(sets) <= set(shape))
    ):
        return None  # placed by name, where an index set the shape lacks is refused
    ranges = _slot(node, "ranges", "ranges") or {}
    return [_span(sym, ranges, extents, cells) for sym in outputs]


def _literal_extents(value: Any) -> list[int] | None:
    """The extents of a literal array's nested lists, ``None`` when ragged."""
    if not isinstance(value, (list, tuple)):
        return []
    inner = [_literal_extents(item) for item in value]
    if any(ext is None or ext != inner[0] for ext in inner):
        return None
    return [len(value), *(inner[0] or [] if inner else [])]


def assembled_extents(node: Any) -> list[int] | None:
    """The extents of an array written out in place, a ``makearray`` (esm-spec
    §4.3.2) or a literal array: it covers ``1 … n`` on each axis. ``None`` for
    any other node, a scalar literal, and extents that are not known yet."""
    op = _op(node)
    if op == "makearray":
        regions = _slot(node, "regions", "regions") or []
        if any(type(b) is not int for region in regions for pair in region for b in pair):
            return None
        return makearray_extents(regions) or None
    return _literal_extents(_slot(node, "value", "value")) or None if op == "const" else None


def _arrays(
    rhs: Any, shape: list[str], extents: dict[str, int], target: str
) -> Iterator[tuple[list[Span], bool]]:
    """Each array placed by position on the value path of ``rhs`` (itself, or
    the operands of its elementwise operators), as its spans and whether it is
    an operand. A node object that occurs again is met once."""
    stack = [(rhs, False)]
    seen: set[int] = set()
    while stack:
        node, operand = stack.pop()
        if id(node) in seen:
            continue
        seen.add(id(node))
        op = _op(node)
        if op == "faq":
            cells = target != WHOLE and not operand
            spans = _aggregation_spans(node, shape, extents, cells)
            if spans is not None:
                yield spans, operand
        elif (extents_here := assembled_extents(node)) is not None:
            yield [(1, n) for n in extents_here], operand
        elif op in ELEMENTWISE_OPS:
            stack.extend((arg, True) for arg in reversed(_args(node)))


def mismatch(rhs: Any, shape: Any, target: str, extents: dict[str, int]) -> Mismatch | None:
    """The first array on the value path of ``rhs`` whose extents are not those
    of the declared ``shape`` (``extents`` gives each index set's); ``None``
    when there is none or an extent is unknown.

    An aggregation over distinct index sets is placed by name (esm-spec §4.3.4
    rule 1), so it covers the shape in any order and repeats along the axes it
    leaves out; one the shape lacks is refused where it is placed. Any other
    array, a ``makearray`` and a literal one included, is placed by position: it
    has the declared extent or one element on each axis and may leave out trailing
    axes (§4.3.4 rule 2). As the whole of an initial condition it lies within the
    declared extents instead, a singleton output index repeating along its axis.
    """
    if not isinstance(shape, (list, tuple)) or not shape:
        return None
    if not all(isinstance(axis, str) for axis in shape):
        return None
    axes = list(shape)
    declared = [extents.get(axis) for axis in axes]
    for spans, operand in _arrays(rhs, axes, extents, target):
        by_position = operand or target == WHOLE
        shorter = by_position and len(spans) < len(axes)
        if (len(spans) == len(axes) or shorter) and not any(
            _differs(span, want, by_position) for span, want in zip(spans, declared, strict=False)
        ):
            continue
        wanted = tuple(n for n in declared if n is not None)
        covered = tuple(
            (1, 1) if isinstance(span, str) else span for span in spans if span is not None
        )
        if len(wanted) == len(declared) and len(covered) == len(spans):
            return Mismatch(wanted, covered)
    return None


def _differs(span: Span, want: int | None, by_position: bool) -> bool:
    if span is None or want is None or isinstance(span, str):
        return False
    lo, hi = span
    extent = max(hi - lo + 1, 0)
    if by_position:
        return extent not in (want, 1)
    return extent > 0 and (lo < 1 or hi > want)


def first_repeated(outputs: list) -> str | None:
    """The first symbol ``outputs`` names twice (``1`` is a singleton axis, not
    a symbol)."""
    seen: set[str] = set()
    for sym in outputs:
        if isinstance(sym, str):
            if sym in seen:
                return sym
            seen.add(sym)
    return None


def repeated_output_index(expr: Any) -> tuple[list, str] | None:
    """The first ``output_idx`` in ``expr`` that names a symbol twice, with the
    symbol."""
    for node in walk_once(expr):
        outputs = _outputs(node) if _op(node) == "faq" else []
        sym = first_repeated(outputs)
        if sym is not None:
            return outputs, sym
    return None


def repeated_message(outputs: list, sym: str) -> str:
    """The refusal's text for the symbol ``sym`` of ``outputs``."""
    return (
        f"output_idx [{', '.join(map(str, outputs))}] names the symbol '{sym}' more than once; "
        "a symbol names one loop, so each output axis needs its own (esm-spec §4.3.1)"
    )


class ForeignSetError(ValueError):
    """An aggregation ranges over an index set the target does not have."""

    def __init__(self, sets: list[str], foreign: str) -> None:
        super().__init__(foreign)
        self.sets = sets
        self.foreign = foreign


def positional_extents(node: Any, sizes: dict[str, int]) -> list[int | None] | None:
    """The extents of an array without named axes, ``None`` where one is not a
    count: an array written out in place (:func:`assembled_extents`), a concrete reshape, or an
    aggregation with an output index over an inline interval. ``None`` for any
    other node."""
    if _op(node) == "reshape":
        shape = _slot(node, "shape", "shape")
        return list(shape) if shape and all(type(n) is int and n >= 0 for n in shape) else None
    found = assembled_extents(node)
    if found is not None:
        return list(found)
    if _op(node) != "faq" or not _outputs(node) or _named_sets(node) is not None:
        return None
    ranges = _slot(node, "ranges", "ranges") or {}
    spans = [_span(sym, ranges, sizes, False) for sym in _outputs(node)]
    if not any(isinstance(ranges.get(sym), (list, tuple)) for sym in _outputs(node)):
        return None
    return [
        1 if isinstance(span, str) else None if span is None else max(span[1] - span[0] + 1, 0)
        for span in spans
    ]


def with_trailing_axes(node: ExprNode, rank: int) -> ExprNode:
    """An array without named axes that leaves out trailing axes of a result
    of ``rank`` axes, with one element on each of them, along which it repeats
    (esm-spec §4.3.4 rule 2)."""
    own = positional_extents(node, {})
    if own is None or len(own) >= rank:
        return node
    missing = rank - len(own)
    if node.op == "faq":
        return replace(node, output_idx=[*_outputs(node), *[1] * missing])
    if node.op == "const":

        def nested(value: Any, depth: int) -> Any:
            if depth:
                return [nested(item, depth - 1) for item in value]
            for _ in range(missing):
                value = [value]
            return value

        return replace(node, value=nested(node.value, len(own)))
    syms = [f"_{d}" for d in range(1, len(own) + 1)]
    return ExprNode(
        op="faq",
        args=[],
        output_idx=[*syms, *[1] * missing],
        ranges={sym: [1, n] for sym, n in zip(syms, own, strict=True)},
        expr=ExprNode(op="index", args=[node, *syms]),
    )


def place_in_frame(expr: Any, axes: list[str], *, by_name: bool = True) -> Any:
    """``expr`` with each aggregation on its value path put in the frame of a
    target over ``axes``.

    With ``by_name``, one that ranges over named index sets gets one output
    index per target axis, in the target's order: its own where it ranges over
    that index set, a fresh one otherwise, along which it repeats (esm-spec
    §4.3.4 rule 1). One that names an index set twice keeps its own frame, and
    one that names a set the target lacks raises :class:`ForeignSetError`.

    One with as many output indices as the target has axes gets a fresh index
    over the target's axis for each singleton ``1``, along which it repeats
    (§4.3.1). An operand without named axes that leaves out trailing axes of the
    target repeats along them (§4.3.4 rule 2)."""
    placed: dict[int, Any] = {}  # by node object, so a shared operand stays shared

    def in_frame(node: ExprNode) -> ExprNode:
        if node.op == "faq":
            return _in_frame(node, axes, by_name)
        if node.op not in ELEMENTWISE_OPS or not node.args:
            return node
        args = []
        for arg in node.args:
            if isinstance(arg, ExprNode):
                key = id(arg)
                if key not in placed:
                    placed[key] = in_frame(with_trailing_axes(arg, len(axes)))
                arg = placed[key]
            args.append(arg)
        if all(new is old for new, old in zip(args, node.args, strict=True)):
            return node
        return replace(node, args=args)

    return in_frame(expr) if isinstance(expr, ExprNode) else expr


def _in_frame(node: ExprNode, axes: list[str], by_name: bool) -> ExprNode:
    outputs = _outputs(node)
    sets = _named_sets(node)
    if any(_is_singleton(sym) for sym in outputs) and len(outputs) == len(axes):
        placed = [None if _is_singleton(sym) else sym for sym in outputs]
    elif by_name and sets and sets != axes and len(set(sets)) == len(sets) == len(outputs):
        if len(set(axes)) != len(axes):
            return node
        for name in sets:
            if name not in axes:
                raise ForeignSetError(sets, name)
        own = dict(zip(sets, outputs, strict=True))
        placed = [own.get(axis) for axis in axes]
    else:
        return node
    used: set[str] = set()
    for n in walk_once(node):
        if isinstance(n, str):
            used.add(n)
        else:
            used.update(s for s in _outputs(n) if isinstance(s, str))
            used.update(_slot(n, "ranges", "ranges") or {})
    ranges = dict(node.ranges or {})
    output_idx = []
    for axis, sym in zip(axes, placed, strict=True):
        if sym is None:
            sym = f"_{axis}"
            while sym in used:
                sym = f"_{sym}"
            used.add(sym)
            ranges[sym] = {"from": axis}
        output_idx.append(sym)
    return replace(node, output_idx=output_idx, ranges=ranges)


def cells_set(value: Any, axes: list[str], extents: dict[str, int]) -> Any:
    """``value``, the whole right-hand side of an initial condition, as an
    aggregation over the cells it covers when it is an array written out in
    place (:func:`assembled_extents`) that is shorter than ``axes``: it sets
    those cells (esm-spec §11.4.3), as an aggregation over inline intervals
    does."""
    covered = assembled_extents(value) if isinstance(value, ExprNode) else None
    if covered is None or len(covered) != len(axes):
        return value
    if all(n >= extents.get(axis, n) for n, axis in zip(covered, axes, strict=True)):
        return value
    syms = [f"_{d}_{axis}" for d, axis in enumerate(axes, start=1)]
    return ExprNode(
        op="faq",
        args=[],
        output_idx=list(syms),
        ranges={sym: [1, n] for sym, n in zip(syms, covered, strict=True)},
        expr=ExprNode(op="index", args=[value, *syms]),
    )
