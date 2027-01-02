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

import contextlib
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass, replace
from graphlib import CycleError, TopologicalSorter
from typing import TYPE_CHECKING, Any

from .classification import _args, _op, _slot
from .error_handling import OUTPUT_INDEX_WITHOUT_RANGE, REPEATED_OUTPUT_INDEX
from .esm_types import ExprNode
from .expr_walk import walk_once
from .index_alignment import ELEMENTWISE_OPS
from .index_ranges import makearray_extents

if TYPE_CHECKING:
    from .flatten import FlattenedSystem, FlattenedVariable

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


@dataclass(frozen=True)
class OutputIndexFault:
    """What is wrong with the ``output_idx`` of a ``faq`` (esm-spec §4.3.1)."""

    code: str
    message: str
    details: dict[str, Any]


def output_index_faults(node: Any) -> Iterator[OutputIndexFault]:
    """What is wrong with the ``output_idx`` of the ``faq`` ``node``: a symbol it names
    twice, and the first one with no range, which a value invention may have."""
    outputs = _outputs(node)
    shown = f"output_idx [{', '.join(map(str, outputs))}] names the symbol"

    def fault(code: str, sym: str, problem: str) -> OutputIndexFault:
        details = {"output_idx": outputs, "symbol": sym}
        return OutputIndexFault(code, f"{shown} '{sym}'{problem} (esm-spec §4.3.1)", details)

    repeated = first_repeated(outputs)
    if repeated is not None:
        yield fault(
            REPEATED_OUTPUT_INDEX,
            repeated,
            " more than once; a symbol names one loop, so each output axis needs its own",
        )
    if (
        _slot(node, "distinct", "distinct") is True
        or _slot(node, "key", "key") is not None
        or _op(_slot(node, "expr", "expr")) == "distinct"
    ):
        return
    ranges = _slot(node, "ranges", "ranges") or {}
    missing = next((s for s in outputs if isinstance(s, str) and s not in ranges), None)
    if missing is not None:
        yield fault(
            OUTPUT_INDEX_WITHOUT_RANGE,
            missing,
            ", which has no `ranges` entry; give the range of every output axis",
        )


def output_index_fault(expr: Any) -> OutputIndexFault | None:
    """The first of :func:`output_index_faults` in ``expr``."""
    faqs = (node for node in walk_once(expr) if _op(node) == "faq")
    return next((fault for node in faqs for fault in output_index_faults(node)), None)


class ForeignSetError(ValueError):
    """An aggregation ranges over an index set the target does not have."""

    def __init__(self, sets: list[str], foreign: str) -> None:
        super().__init__(foreign)
        self.sets = sets
        self.foreign = foreign


def positional_extents(
    node: Any, sizes: dict[str, int], shapes: Mapping[str, Sequence[str]] | None = None
) -> list[int | None] | None:
    """The extents of an array without named axes, ``None`` where one is not a
    count: an array written out in place (:func:`assembled_extents`), a concrete reshape, an
    aggregation with an output index over an inline interval, or a ``transpose`` or
    ``concat`` of arrays of known extents, a variable's from the index sets ``shapes``
    gives it (:func:`operand_shapes`). ``None`` for any other node."""
    op = _op(node)
    if op == "reshape":
        shape = _slot(node, "shape", "shape")
        return list(shape) if shape and all(type(n) is int and n >= 0 for n in shape) else None
    if op in ("transpose", "concat"):
        found = _Extents(sizes, shapes or {}).of(node)
        return list(found.extents) if found else None
    assembled = assembled_extents(node)
    if assembled is not None:
        return list(assembled)
    if op != "faq" or not _outputs(node) or _named_sets(node) is not None:
        return None
    ranges = _slot(node, "ranges", "ranges") or {}
    spans = [_span(sym, ranges, sizes, False) for sym in _outputs(node)]
    if not any(isinstance(ranges.get(sym), (list, tuple)) for sym in _outputs(node)):
        return None
    return [
        1 if isinstance(span, str) else None if span is None else max(span[1] - span[0] + 1, 0)
        for span in spans
    ]


@dataclass(frozen=True)
class _Known:
    """The extents of an operand, and the index sets its axes name, if any."""

    extents: tuple[int, ...]
    sets: tuple[str, ...] = ()


class _Extents:
    """The extents of the operands of a ``transpose`` or ``concat`` (esm-spec
    §4.3.5), ``None`` where they are not known here or do not fit together."""

    def __init__(self, sizes: dict[str, int], shapes: Mapping[str, Sequence[str]]) -> None:
        self.sizes = sizes
        self.shapes = shapes
        self.memo: dict[int, _Known | None] = {}  # by node object: a shared one is read once

    def of(self, e: Any) -> _Known | None:
        if isinstance(e, str):
            return self._over(self.shapes.get(e))
        op = _op(e)
        if op is None:
            return _Known(()) if isinstance(e, (int, float)) else None
        if id(e) not in self.memo:
            self.memo[id(e)] = self._of_node(e, op)
        return self.memo[id(e)]

    def _over(self, sets: Sequence[str] | None) -> _Known | None:
        if sets is None:
            return None
        extents = tuple(self.sizes[s] for s in sets if s in self.sizes)
        return _Known(extents, tuple(sets)) if len(extents) == len(sets) else None

    def _of_node(self, e: Any, op: str) -> _Known | None:
        if op in ("transpose", "concat") or op in ELEMENTWISE_OPS:
            operands = [self.of(arg) for arg in _args(e)]
            known = [a for a in operands if a is not None]
            if not known or len(known) != len(operands):
                return None
            if op == "transpose":
                return _transposed(known, _slot(e, "perm", "perm"))
            if op == "concat":
                return _concatenated([a.extents or (1,) for a in known], _slot(e, "axis", "axis"))
            return _broadcast(known)
        if op == "index" and _args(e):
            base = self.of(_args(e)[0])
            return _Known(base.extents[len(_args(e)) - 1 :]) if base else None
        if op == "faq":
            if not _outputs(e):
                return _Known(())
            if (sets := _named_sets(e)) is not None:
                return self._over(sets)
        if op == "const" and not isinstance(_slot(e, "value", "value"), (list, tuple)):
            return _Known(())
        found = positional_extents(e, self.sizes, self.shapes)
        known_extents = tuple(n for n in found or () if n is not None)
        return _Known(known_extents) if found and len(known_extents) == len(found) else None


def _transposed(operands: list[_Known], perm: list[int] | None) -> _Known | None:
    extents = operands[0].extents
    order = list(range(len(extents)))[::-1] if perm is None else list(perm)
    if len(operands) != 1 or sorted(order) != list(range(len(extents))):
        return None
    return _Known(tuple(extents[d] for d in order))


def _concatenated(operands: list[tuple[int, ...]], axis: int | None) -> _Known | None:
    axis = axis or 0
    first = operands[0]
    if not 0 <= axis < len(first):
        return None
    before, after = first[:axis], first[axis + 1 :]
    if any(len(n) != len(first) or n[:axis] + n[axis + 1 :] != before + after for n in operands):
        return None
    return _Known((*before, sum(n[axis] for n in operands), *after))


def _broadcast(operands: list[_Known]) -> _Known | None:
    """Aligned by position (esm-spec §4.3.4 rule 2); operands over different index
    sets align by name, which is not read here."""
    if len({a.sets for a in operands if a.sets}) > 1:
        return None
    out: list[int] = []
    for d in range(max(len(a.extents) for a in operands)):
        seen = {a.extents[d] for a in operands if d < len(a.extents)} - {1}
        if len(seen) > 1:
            return None
        out.append(seen.pop() if seen else 1)
    return _Known(tuple(out), next((a.sets for a in operands if a.sets), ()))


def operand_shapes(
    flat: FlattenedSystem, sizes: dict[str, int], shapes: Mapping[str, Any]
) -> dict[str, Any]:
    """``shapes``, the index sets of the shaped variables of ``flat``, with an empty
    entry for each variable without a declared shape that is known to be a scalar:
    the independent variable, a parameter that no data source feeds and whose default
    is no array, an unknown integrated as a whole, and one whose definition gives a
    scalar. Any other stays out: its extents are not known (esm-spec §4.3.4). None is
    added when nothing in ``flat`` joins or transposes arrays, which is all these are
    read for."""
    seen: set[int] = set()
    if not any(
        _op(node) in ("transpose", "concat")
        for eq in flat.equations
        for node in walk_once(eq.rhs, seen)
    ):
        return dict(shapes)
    known = {name: axes for name, axes in shapes.items() if axes}
    scalars = set(flat.independent_variables)
    for name, var in flat.parameters.items():
        array = isinstance(var.default, (list, tuple)) or getattr(var.default, "ndim", 0)
        if not array and not is_data_fed(var):
            scalars.add(name)
    definitions: dict[str, Any] = {}
    for eq in flat.equations:
        if isinstance(eq.lhs, str):
            definitions[eq.lhs] = eq.rhs
        elif _op(eq.lhs) == "D" and isinstance(_args(eq.lhs)[0], str):
            scalars.add(_args(eq.lhs)[0])
    for table in (flat.parameters, flat.state_variables, flat.observed_variables):
        scalars.update(name for name, var in table.items() if var.shape == [])
    known.update((name, []) for name in scalars if name not in known)
    order = TopologicalSorter(
        {
            name: {n for n in walk_once(rhs) if isinstance(n, str) and n in definitions}
            for name, rhs in definitions.items()
            if name not in known
        }
    )
    with contextlib.suppress(CycleError):
        order.prepare()  # what a cycle of definitions leaves unread stays unknown
    while order.is_active() and (ready := order.get_ready()):
        for name in ready:
            if name not in known:
                found = _Extents(sizes, known).of(definitions[name])
                if found is not None and not found.extents:
                    known[name] = []
        order.done(*ready)
    return known


def is_data_fed(var: FlattenedVariable) -> bool:
    """True iff ``var`` carries a ``kind: "data"`` update with a ``from``
    binding (esm-spec §5.4) -- the rule :func:`.flatten._loader_fields` lowers to a
    :class:`.flatten.LoaderField`, so the two agree on which parameters are data-fed."""
    updates = var.update if isinstance(var.update, list) else [var.update]
    return any(
        getattr(u, "kind", None) == "data" and getattr(u, "from_source", None) is not None
        for u in updates
        if u is not None
    )


def anonymous_extent_mismatch(
    name: str,
    extents: Sequence[int],
    value: Any,
    sizes: dict[str, int],
    shapes: Mapping[str, Sequence[str]],
) -> str | None:
    """Why ``value``, the right-hand side of an equation writing cells of ``name``
    over ``extents``, has no element for some cell, or no cell for some element: it
    is, or combines elementwise, an array without named axes
    (:func:`positional_extents`) with more axes, or with an extent that is neither
    the cells' nor 1. ``None`` when it has none."""
    # An expression may hold one object many times; it is asked about once.
    seen: set[int] = set()
    stack = [value]
    while stack:
        node = stack.pop()
        if id(node) in seen:
            continue
        seen.add(id(node))
        produced = positional_extents(node, sizes, shapes)
        if produced is None:
            if _op(node) in ELEMENTWISE_OPS:
                stack.extend(reversed(_args(node)))
        elif None not in produced and (
            len(produced) > len(extents)
            or any(n not in (1, want) for n, want in zip(produced, extents))
        ):
            return (
                f"array_shape_mismatch: an equation for '{name}' writes cells over extents "
                f"{list(extents)}, but its right-hand side reads an array of extents {produced} "
                f"(esm-spec §4.3.4)"
            )
    return None


def with_trailing_axes(
    node: ExprNode,
    rank: int,
    sizes: dict[str, int] | None = None,
    shapes: Mapping[str, Sequence[str]] | None = None,
) -> ExprNode:
    """An array without named axes that leaves out trailing axes of a result
    of ``rank`` axes, with one element on each of them, along which it repeats
    (esm-spec §4.3.4 rule 2)."""
    own = positional_extents(node, sizes or {}, shapes)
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


def place_in_frame(
    expr: Any,
    axes: list[str],
    *,
    by_name: bool = True,
    sizes: dict[str, int] | None = None,
    shapes: Mapping[str, Sequence[str]] | None = None,
) -> Any:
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
    target repeats along them (§4.3.4 rule 2); ``sizes`` and ``shapes`` are those of
    :func:`positional_extents`."""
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
                    placed[key] = in_frame(with_trailing_axes(arg, len(axes), sizes, shapes))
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
