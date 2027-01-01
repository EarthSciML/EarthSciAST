"""Arrays defined in pieces, and arrays read at the cells of an indexed derivative.

An arrayed unknown may be defined by several equations whose left-hand sides
cover it exactly once (esm-spec §4.9.4, §6.3.1): ``w[1] ~ a`` beside
``faq{k in 2..5}(w[k]) ~ b``. :func:`combine_piecewise_definitions` rewrites
them as the one whole-array definition they denote, so every later stage sees a
single ``w ~ …``:

* pieces that do not read ``w`` become one ``makearray``;
* pieces that do, or that range over an index set sized at build time, become
  one ``faq`` over ``w`` whose body selects the piece by the cell's index. A
  self-reading one is then an ordinary recurrence (esm-spec §4.3.1.1).

:func:`read_arrays_at_cells` does the per-cell reading alone, for an indexed
derivative ``faq(D(w[k])) ~ rhs`` whose right-hand side combines an array: the
array aligns with the cells the left-hand side names, by index set or by
position (esm-spec §4.3.4). It then does the same for every array that the body
of a ``faq`` combines, whose cells are those of that ``faq``.

Mirrors ``piecewise_definitions.jl`` and ``piecewise_definitions.rs``.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, replace
from functools import cached_property
from typing import Any

from .classification import index_set_extent
from .errors import SimulationError
from .esm_types import Expr, ExprNode, is_aggregate_op
from .expr_walk import (
    fresh_loops,
    iter_children,
    iter_free_names,
    loop_symbols,
    map_children,
    mentions_free,
    renamed_range,
    walk_once,
)
from .expression import UnsupportedConstructError
from .flatten import (
    Contribution,
    EquationCountMismatchError,
    FlattenedEquation,
    FlattenedSystem,
    _union_origins,
)
from .index_alignment import ELEMENTWISE_OPS, promoted_axes
from .region_cover import Axis, Box, _shifted_index, _stepped, cover_defect, show_element
from .shape_cover import operand_shapes, positional_extents
from .substitute import substitute

_EVALUATOR = "Python array interpreter"


@dataclass(frozen=True)
class _Loop:
    """What one left-hand side writes along one axis of its unknown: the indices
    ``cells``, or ``None`` for the whole of the index set ``source``, sized at
    build time. The cell of output index ``symbol`` is ``symbol + offset``, the
    first one visited is ``first`` and ``step`` leads to the next; ``symbol`` is
    ``None`` for a literal subscript."""

    cells: Axis | None
    first: int
    step: int = 1
    symbol: str | None = None
    offset: int = 0
    source: str | None = None

    @property
    def count(self) -> int | None:
        if self.cells is None:
            return None
        lo, hi, step = self.cells
        return (hi - lo) // step + 1 if hi >= lo else 0

    @property
    def dense(self) -> bool:
        return self.cells is not None and self.cells[2] == 1


@dataclass(frozen=True)
class _Piece:
    """One equation writing some cells: a loop per axis of the unknown, and
    ``frame``, the axis each output index of the left-hand side names, in
    ``output_idx`` order. A right-hand array aligns with the frame."""

    eq: FlattenedEquation
    loops: tuple[_Loop, ...]
    frame: tuple[int, ...]

    def cell(self) -> list[Expr]:
        """The cell written, a subscript per axis, in the left-hand side's symbols."""
        return [_shift(a.symbol, a.offset) if a.symbol else a.first for a in self.loops]

    def box(self) -> Box:
        """The cells written, along the axes of known extent."""
        return tuple(a.cells for a in self.loops if a.cells is not None)


def _node(op: str, *args: Expr) -> ExprNode:
    return ExprNode(op=op, args=list(args))


def _shift(z: Expr, by: int) -> Expr:
    if by == 0:
        return z
    if isinstance(z, int):
        return z + by
    if isinstance(z, ExprNode) and z.op in ("+", "-") and len(z.args) == 2:
        base, shift = z.args
        if isinstance(base, str) and type(shift) is int:
            return _shift(base, by + (shift if z.op == "+" else -shift))
    return _node("+", z, by) if by > 0 else _node("-", z, -by)


def _range_loop(spec: Any, offset: int, symbol: str, index_sets: Mapping[str, Any]) -> _Loop | None:
    if isinstance(spec, dict):
        source = spec.get("from")
        if spec.get("of") or not isinstance(source, str) or source not in index_sets:
            return None
        n = index_set_extent(index_sets[source])
        cells = None if n is None else (1 + offset, n + offset, 1)
        return _Loop(cells, 1 + offset, 1, symbol, offset, source)
    if not isinstance(spec, (list, tuple)) or any(type(b) is not int for b in spec):
        return None
    if len(spec) not in (2, 3):
        return None
    start, step, stop = spec if len(spec) == 3 else (spec[0], 1, spec[1])
    visited = _stepped(start, step, stop)
    if visited is None:
        return None
    lo, hi, stride = visited
    return _Loop((lo + offset, hi + offset, stride), start + offset, step, symbol, offset)


def _piece(
    eq: FlattenedEquation, lhs: Expr, name: str, index_sets: Mapping[str, Any]
) -> _Piece | None:
    """The cells ``lhs``, the left-hand side of ``eq`` without its derivative,
    writes, or ``None`` when it is not an ``index`` with literal subscripts, or a
    ``faq`` over one whose subscripts are literals and its output indices, each
    once and shifted by a literal."""
    if not isinstance(lhs, ExprNode):
        return None
    gather, ranges, outputs = lhs, {}, []
    if is_aggregate_op(lhs.op):
        if any(v is not None for v in (lhs.filter, lhs.join, lhs.key)) or lhs.distinct:
            return None
        gather, ranges, outputs = lhs.expr, lhs.ranges or {}, list(lhs.output_idx or [])
    elif isinstance(eq.rhs, ExprNode) and is_aggregate_op(eq.rhs.op):
        # ``index(w, k) ~ faq{k}(…)``: the right-hand side binds the range.
        outputs = [s for s in lhs.args[1:] if isinstance(s, str)]
        if outputs and outputs != list(eq.rhs.output_idx or []):
            return None
        ranges = {s: r for s, r in (eq.rhs.ranges or {}).items() if s in outputs}
    if not (isinstance(gather, ExprNode) and gather.op == "index" and gather.args[0] == name):
        return None
    loops: list[_Loop] = []
    for sub in gather.args[1:]:
        if type(sub) is int:
            loops.append(_Loop((sub, sub, 1), sub))
            continue
        shifted = _shifted_index(sub)
        loop = (
            _range_loop(ranges[shifted[0]], shifted[1], shifted[0], index_sets)
            if shifted is not None and shifted[0] in ranges
            else None
        )
        if loop is None:
            return None
        loops.append(loop)
    where = {a.symbol: d for d, a in enumerate(loops) if a.symbol is not None}
    named = sum(a.symbol is not None for a in loops)
    if not loops or named != len(outputs) or not (where.keys() == set(outputs) == set(ranges)):
        return None
    cellwise = cell_expression(lhs, eq.rhs)
    if cellwise is not None:
        eq = replace(eq, rhs=cellwise)
    return _Piece(eq, tuple(loops), tuple(where[s] for s in outputs))


# ---------------------------------------------------------------------------
# The cover of the pieces
# ---------------------------------------------------------------------------


def _check_cover(name: str, pieces: list[_Piece], extents: list[int | None] | None) -> list[int]:
    """The extents of ``name``, whose cells ``pieces`` must write exactly once
    (esm-spec §4.9.4, "At build"). An axis sized at build time must be written
    whole by every piece; its extent is given as 0."""

    def refuse(message: str) -> None:
        raise EquationCountMismatchError(
            1,
            1,
            [],
            {},
            cover=f"The equations defining the arrayed unknown {name} must cover it exactly "
            f"once: {message}",
        )

    ranks = {len(p.loops) for p in pieces} | ({len(extents)} if extents else set())
    if len(ranks) != 1:
        raise SimulationError(
            f"array_shape_mismatch: the equations defining '{name}' subscript it with "
            f"different numbers of axes, {sorted(ranks)} (esm-spec §4.9.4)"
        )
    rank = ranks.pop()
    unsized = {d for p in pieces for d, a in enumerate(p.loops) if a.cells is None}
    for d in unsized:
        first = pieces[0].loops[d]
        if any(
            (a.source, a.offset, a.cells) != (first.source, 0, None)
            for a in (p.loops[d] for p in pieces)
        ):
            raise UnsupportedConstructError(
                "indexed definition",
                f"of '{name}' in pieces that split an axis whose extent is only known at build",
                _EVALUATOR,
            )
    space: list[Axis] = []
    for d in range(rank):
        if d in unsized:
            continue
        written = [p.loops[d].cells for p in pieces]
        declared = extents[d] if extents else None
        lo = 1 if declared is not None else min(c[0] for c in written)  # type: ignore[index]
        if lo != 1:
            raise UnsupportedConstructError(
                "indexed definition",
                f"of '{name}', an array without a declared shape whose first index is {lo},",
                _EVALUATOR,
            )
        space.append((1, declared or max(c[1] for c in written), 1))  # type: ignore[index]
    if space:
        defect = cover_defect([p.box() for p in pieces], tuple(space))
        if defect is not None:
            element = name if unsized else show_element(name, defect.element or ())
            refuse(
                {
                    "gap": f"no equation writes {element}",
                    "overlap": f"{element} is written twice",
                    "outside": f"{element} lies outside its index space",
                }[defect.kind]
            )
    elif len(pieces) > 1:
        refuse(f"{name} is written twice")
    sizes = iter(space)
    return [0 if d in unsized else next(sizes)[1] for d in range(rank)]


# ---------------------------------------------------------------------------
# A right-hand side, one cell at a time
# ---------------------------------------------------------------------------


def _named_axes(node: ExprNode) -> list[str] | None:
    """The index sets a ``faq`` names, one per output index, or ``None``."""
    if not is_aggregate_op(node.op) or not node.output_idx:
        return None
    specs = [(node.ranges or {}).get(s) for s in node.output_idx]
    if not all(isinstance(r, dict) and r.get("from") and not r.get("of") for r in specs):
        return None
    return [r["from"] for r in specs]  # type: ignore[index]


def _is_array(node: Expr) -> bool:
    if not isinstance(node, ExprNode):
        return False
    if is_aggregate_op(node.op):
        return bool(node.output_idx)
    if node.op == "const":
        return isinstance(node.value, (list, tuple))
    return node.op in ("makearray", "reshape", "transpose", "concat")


def _arrays(expr: Expr) -> list[ExprNode]:
    """The array nodes ``expr`` is, or combines elementwise."""
    found: list[ExprNode] = []
    seen: set[int] = set()
    stack = [expr]
    while stack:
        node = stack.pop()
        if not isinstance(node, ExprNode) or id(node) in seen:
            continue
        seen.add(id(node))
        if _is_array(node):
            found.append(node)
        elif node.op in ELEMENTWISE_OPS:
            stack.extend(node.args)
    return found


def cell_expression(lhs: Expr, rhs: Expr) -> Expr | None:
    """The right-hand side ``e`` of ``faq{k}(w[k]) ~ e`` that flattening put in the
    left-hand side's frame, ``faq{k}(e)``, because it reads ``k``
    (:func:`~.classification.in_left_hand_frame`), when ``e`` is or combines an
    array, whose element at the cell is meant; ``None`` for every other ``rhs``."""
    if not (isinstance(lhs, ExprNode) and isinstance(rhs, ExprNode)):
        return None
    if not (is_aggregate_op(lhs.op) and is_aggregate_op(rhs.op)) or rhs.join or rhs.distinct:
        return None
    if rhs.filter is not None or rhs.key is not None or not lhs.output_idx:
        return None
    if rhs.output_idx != lhs.output_idx or rhs.ranges != lhs.ranges:
        return None
    return rhs.expr if _arrays(rhs.expr) else None  # type: ignore[arg-type]


class _CellReader:
    """Reads the right-hand side of one piece at a cell of its unknown."""

    def __init__(
        self,
        name: str,
        piece: _Piece,
        system: _System,
        over: list[str | None] | None = None,
    ) -> None:
        self.name = name
        self.loops = piece.loops
        self.frame = piece.frame
        self.system = system
        shape = system.shapes.get(name)
        # The index set each axis is over: the one the left-hand side names, else
        # the one the unknown declares, unless ``over`` gives them.
        self.sets = over or [
            a.source or (shape[d] if shape else None) for d, a in enumerate(self.loops)
        ]
        self.symbols = {a.symbol for a in self.loops if a.symbol is not None}

    def placement(self, array: ExprNode) -> list[tuple[int | None, int, bool]]:
        """For each axis of ``array``, its extent, the axis of the unknown it lies
        along, and whether it is read there by the index set's own coordinate: an
        array over index sets the unknown has lies along those, any other along
        the axes at its positions in the left-hand side's frame (esm-spec §4.3.4)."""
        named = _named_axes(array)
        frame_sets = [self.sets[d] for d in self.frame]
        if named is not None:
            if (along := self._axes_along(named)) is not None:
                return [(self.loops[d].count, d, self.loops[d].source is None) for d in along]
            if None not in frame_sets and named != frame_sets:
                raise self.mismatch(
                    f"writes cells over the index sets {frame_sets}, but reads a faq over {named}"
                )
        extents = self._extents(array, named)
        if extents is None:
            raise UnsupportedConstructError(
                "equation",
                f"for some cells of '{self.name}' that reads a `{array.op}` whose extents are "
                "not static",
                _EVALUATOR,
            )
        written = [self.loops[d].count for d in self.frame]
        if len(extents) > len(written) or any(
            n not in (1, want) for n, want in zip(extents, written)
        ):
            raise self.mismatch(
                f"writes cells over extents {written}, but its right-hand side reads an array "
                f"of extents {extents}"
            )
        return [(n, d, False) for n, d in zip(extents, self.frame)]

    def _axes_along(self, sets: list[str]) -> list[int] | None:
        """The axis of the unknown each of ``sets``, the index sets of an array, lies
        along; ``None`` where they do not name distinct ones. Axes over one set are
        told apart by their order, which only an array over the same sets has."""
        if sets == self.sets:
            return list(range(len(sets)))
        if any(self.sets.count(s) != 1 or sets.count(s) != 1 for s in sets):
            return None
        return [self.sets.index(s) for s in sets]

    def mismatch(self, detail: str) -> SimulationError:
        return SimulationError(
            f"array_shape_mismatch: an equation for '{self.name}' {detail} (esm-spec §4.3.4)"
        )

    def _extents(self, array: ExprNode, named: list[str] | None) -> list[int | None] | None:
        sizes = self.system.sizes
        if named:
            found: list[int | None] | None = [sizes.get(s) for s in named]
        else:
            found = positional_extents(array, sizes, self.system.operands)
        return found if found and None not in found else None

    def has_element_per_cell(self, placed: list[tuple[int | None, int, bool]]) -> bool:
        """Whether an array placed so has one element per cell written, visited in
        ascending order along each axis."""
        return len(placed) == len(self.frame) and all(
            n == self.loops[d].count and self.loops[d].step > 0 and (not named or self.is_whole(d))
            for n, d, named in placed
        )

    def is_whole(self, d: int) -> bool:
        """Whether the piece writes axis ``d`` from end to end."""
        n = self.system.sizes.get(self.sets[d] or "")
        return n is not None and self.loops[d].cells == (1, n, 1)

    def position(self, d: int, z: Expr) -> Expr:
        """The 1-based position, among the cells axis ``d`` visits, of the cell ``z``."""
        loop = self.loops[d]
        if loop.count == 1:
            return 1
        if loop.step == 1:
            return _shift(z, 1 - loop.first)
        return _node("+", 1, _node("/", _shift(z, -loop.first), loop.step))

    def element(self, array: ExprNode, cell: list[Expr]) -> Expr:
        """``array``'s element at ``cell``."""
        return _node(
            "index",
            array,
            *(
                cell[d] if named else 1 if n == 1 else self.position(d, cell[d])
                for n, d, named in self.placement(array)
            ),
        )

    def varies_with_cell(self, expr: Expr) -> bool:
        """Whether an array ``expr`` combines reads a symbol of the left-hand side,
        which names the cell written there too (esm-spec §6.3.1), so that no one
        array holds the elements of every cell."""
        seen: set[tuple[int, frozenset[str]]] = set()
        return bool(self.symbols) and any(
            name in self.symbols
            for array in _arrays(expr)
            for name in iter_free_names(array, seen=seen)
        )

    def inlined(
        self, array: ExprNode, cell: list[Expr], *, reshape: ExprNode | None = None
    ) -> Expr | None:
        """The element of ``array`` at ``cell`` as the body of the ``faq`` it is,
        with the coordinates of ``cell`` for its output indices, and for the
        left-hand side's symbols where the ``faq`` does not bind them; ``None``
        when ``array`` is not a ``faq`` over plain ranges. ``cell`` is in terms of
        names ``array`` does not bind."""
        if not is_aggregate_op(array.op) or array.expr is None:
            return None
        if not array.output_idx or array.join:
            return None
        ranges = array.ranges or {}
        values = {s: v for s, v in self.renamed(cell).items() if s not in ranges}
        own: set[str] = set()
        for symbol, (n, d, named) in zip(array.output_idx, self.placement(reshape or array)):
            if not isinstance(symbol, str):
                continue
            read = _range_loop(ranges.get(symbol), 0, symbol, self.system.index_sets)
            if read is None:
                return None
            own.add(symbol)
            written = self.loops[d]
            if named:
                values[symbol] = cell[d]
            elif n == 1 and written.count != 1:
                values[symbol] = read.first
            elif n == 1 or read.step == written.step:
                values[symbol] = _shift(cell[d], read.first - written.first)
            else:
                position = self.position(d, cell[d])
                values[symbol] = _node("+", read.first - read.step, _node("*", read.step, position))
        kept = {s: r for s, r in ranges.items() if s not in own}
        parents = {
            p
            for r in kept.values()
            if isinstance(r, dict)
            for p in r.get("of") or ()
            if p in values
        }
        if not all(isinstance(values[p], str) for p in parents):
            return None
        kept = {s: renamed_range(r, {p: values[p] for p in parents}) for s, r in kept.items()}
        body = substitute(array.expr, values)
        if not kept and array.filter is None:
            return body
        keep = None if array.filter is None else substitute(array.filter, values)
        # What the cells share is built once around them, not here.
        return replace(
            array, output_idx=[], ranges=kept, expr=body, filter=keep, share_operands=False
        )

    def renamed(self, cell: list[Expr]) -> dict[str, Expr]:
        """What the left-hand side's symbols are at ``cell``."""
        return {
            a.symbol: _shift(z, -a.offset) for a, z in zip(self.loops, cell) if a.symbol is not None
        }

    def value_at(self, rhs: Expr, cell: list[Expr]) -> Expr:
        """``rhs`` at ``cell``, in terms of ``cell`` alone, whose names occur
        nowhere in ``rhs``. An array that reads the unknown is inlined, so that the
        self-read stands in the recurrence's own frame, and so is one that reads the
        left-hand side's symbols."""
        done: dict[int, Expr] = {}
        for array in _arrays(rhs):
            reads = _reads(array, self.name)
            independent = not reads and not self.varies_with_cell(array)
            element = None if independent and array is not rhs else self.inlined(array, cell)
            if element is not None:
                done[id(array)] = element
            elif independent:
                # The subscript changes at each sweep cell, but its base does not.
                done[id(array)] = self.element(replace(array, shared_operand=True), cell)
            else:
                what = f"'{self.name}'" if reads else "the left-hand side's symbols"
                raise UnsupportedConstructError(
                    "indexed definition",
                    f"of '{self.name}', whose right-hand side reads {what} inside a "
                    f"`{array.op}` that is not a `faq` over plain ranges,",
                    _EVALUATOR,
                )
        return self._read(rhs, cell, done, self.renamed(cell))

    def read(self, expr: Expr, cell: list[Expr]) -> Expr:
        """``expr`` at ``cell``, a subscript per axis, with every array it combines
        elementwise replaced by its element there. The left-hand side's symbols
        are left as they are."""
        return self._read(expr, cell, {}, {})

    def _read(
        self, expr: Expr, cell: list[Expr], done: dict[int, Expr], renamed: dict[str, Expr]
    ) -> Expr:
        if isinstance(expr, str):
            if expr in self.symbols:
                return renamed.get(expr, expr)
            shape = self.system.shapes.get(expr)
            if not shape:
                return expr
            along = self._axes_along(shape)
            if along is None:
                raise self.mismatch(
                    f"reads '{expr}' over {shape}, which are not axes of '{self.name}'"
                )
            return _node("index", expr, *(cell[d] for d in along))
        if not isinstance(expr, ExprNode):
            return expr
        if id(expr) in done:
            return done[id(expr)]
        out = expr
        if _is_array(expr):
            out = self.element(expr, cell)
        elif expr.op in ELEMENTWISE_OPS:
            args = [self._read(a, cell, done, renamed) for a in expr.args]
            if any(a is not b for a, b in zip(args, expr.args)):
                out = replace(expr, args=args)
        elif renamed:
            out = substitute(expr, renamed)
        done[id(expr)] = out
        return out

    def is_cellwise(self, expr: Expr) -> bool:
        """Whether every array ``expr`` combines elementwise is one array, filling
        the cells written in the order of the left-hand side's frame. One whose
        extents are not known here is left to the evaluation."""
        if self.varies_with_cell(expr):
            return False
        seen: set[int] = set()
        stack = [expr]
        while stack:
            node = stack.pop()
            if isinstance(node, str):
                if node in self.system.shapes and node not in self.symbols:
                    return False
            elif not isinstance(node, ExprNode) or id(node) in seen:
                continue
            elif _is_array(node):
                seen.add(id(node))
                named = _named_axes(node)
                if named is None and self._extents(node, None) is None:
                    continue
                placed = self.placement(node)
                if [d for _, d, _ in placed] != list(self.frame):
                    return False
                if not self.has_element_per_cell(placed):
                    return False
            elif node.op in ELEMENTWISE_OPS:
                seen.add(id(node))
                stack.extend(node.args)
        return True


def _region_value(piece: _Piece, reader: _CellReader) -> Expr:
    """``piece``'s right-hand side as the value of its ``makearray`` region: a
    scalar, or a ``faq`` with an output index per axis of the unknown."""
    rhs = piece.eq.rhs
    slots: list[str | int] = [1] * len(piece.loops)
    if reader.varies_with_cell(rhs):
        cell = fresh_loops([rhs], len(piece.loops))
        return ExprNode(
            op="faq",
            args=[],
            output_idx=list(cell),
            ranges={z: list(a.cells[:2]) for z, a in zip(cell, piece.loops)},  # type: ignore[index]
            expr=reader.value_at(rhs, list(cell)),
        )
    if isinstance(rhs, ExprNode) and is_aggregate_op(rhs.op) and rhs.output_idx:
        placed = reader.placement(rhs)
        if reader.has_element_per_cell(placed):
            # One element per cell: its axes, in the unknown's order.
            for symbol, (_, d, _) in zip(rhs.output_idx, placed):
                slots[d] = symbol
            return replace(rhs, output_idx=slots)
    body = reader.read(rhs, piece.cell())
    symbols = [a.symbol for a in piece.loops if a.symbol is not None]
    if not symbols or (body is rhs and not any(mentions_free(rhs, s) for s in symbols)):
        return body
    ranges = {}
    for d, a in enumerate(piece.loops):
        if a.symbol is not None and a.cells is not None:
            slots[d] = a.symbol
            ranges[a.symbol] = [a.cells[0] - a.offset, a.cells[1] - a.offset]
    return ExprNode(op="faq", args=[], output_idx=slots, ranges=ranges, expr=body)


# ---------------------------------------------------------------------------
# Selecting the piece a cell belongs to
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class _Part:
    """A box of the index space (``None`` along an axis sized at build time) and
    the pieces that cover it between them. With ``cut = (axis, last)``, ``halves``
    are the parts up to ``last`` and past it along ``axis``."""

    box: tuple[tuple[int, int] | None, ...]
    pieces: tuple[int, ...]
    cut: tuple[int, int] | None = None
    halves: tuple[_Part, ...] = ()

    def leaves(self) -> list[_Part]:
        return [leaf for half in self.halves for leaf in half.leaves()] if self.cut else [self]


def _partition(
    box: tuple[tuple[int, int] | None, ...], members: tuple[int, ...], pieces: list[_Piece]
) -> _Part:
    """``box`` cut between its pieces, near the middle, for as long as a cut
    splits none of them. What stays together are ranges whose steps interleave."""
    for d, bounds in enumerate(box):
        if bounds is None or len(members) < 2:
            continue
        spans = sorted((*pieces[i].loops[d].cells[:2], i) for i in members)  # type: ignore[index]
        reach, cuts = spans[0][1], []
        for at, (lo, hi, _) in enumerate(spans[1:], start=1):
            if reach < lo:
                cuts.append((abs(2 * at - len(spans)), at, reach))
            reach = max(reach, hi)
        if cuts:
            _, at, last = min(cuts)
            parts = ((bounds[0], last), spans[:at]), ((last + 1, bounds[1]), spans[at:])
            return _Part(
                box,
                members,
                (d, last),
                tuple(
                    _partition((*box[:d], b, *box[d + 1 :]), tuple(i for *_, i in s), pieces)
                    for b, s in parts
                ),
            )
    return _Part(box, members)


def _membership(piece: _Piece, cell: list[str], box: tuple[tuple[int, int] | None, ...]) -> Expr:
    """Whether ``cell``, a cell of ``box``, is one ``piece`` writes."""
    tests: list[Expr] = []
    for a, z, bounds in zip(piece.loops, cell, box):
        if a.cells is None or bounds is None:
            continue
        lo, hi, step = a.cells
        if lo == hi != bounds[1] or lo == hi != bounds[0]:
            tests.append(_node("==", z, lo))
            continue
        if lo > bounds[0]:
            tests.append(_node(">=", z, lo))
        if hi < bounds[1]:
            tests.append(_node("<=", z, hi))
        if step != 1:
            from_start = _shift(z, -lo)
            steps = _node("floor", _node("/", from_start, step))
            tests.append(_node("==", _node("*", step, steps), from_start))
    test = tests[0]
    for t in tests[1:]:
        test = _node("and", test, t)
    return test


def _selected(part: _Part, pieces: list[_Piece], values: dict[int, Expr], cell: list[str]) -> Expr:
    """The value at ``cell`` of ``part``: a tree of ``ifelse`` over its cuts."""
    if part.cut is not None:
        axis, last = part.cut
        halves = (_selected(half, pieces, values, cell) for half in part.halves)
        return _node("ifelse", _node("<=", cell[axis], last), *halves)
    # One piece per residue of a common stride. Exact coverage guarantees
    # that each residue occurs once when the first period is fully populated.
    stride = len(part.pieces)
    for d, z in enumerate(cell):
        if stride <= 2 or not all(abs(pieces[i].loops[d].step) == stride for i in part.pieces):
            continue
        ordered = {pieces[i].loops[d].first % stride: i for i in part.pieces}
        if len(ordered) != stride:
            continue
        residue = _node("-", z, _node("*", stride, _node("floor", _node("/", z, stride))))

        # Literal arms form a single constant operand. Keep expressions lazy:
        # an unselected arm may read a recurrence cell that is not ready yet.
        entries = [values[ordered[k]] for k in range(stride)]
        if all(isinstance(v, (int, float)) for v in entries):
            table = ExprNode(op="const", args=[], value=entries, shared_operand=True)
            return _node("index", table, _shift(residue, 1))

        def select(lo: int, hi: int) -> Expr:
            if hi == lo + 1:
                return values[ordered[lo]]
            mid = (lo + hi) // 2
            return _node("ifelse", _node("<", residue, mid), select(lo, mid), select(mid, hi))

        return select(0, stride)
    *others, final = part.pieces
    body = values[final]  # the pieces cover the part, so the last needs no test
    for i in reversed(others):
        body = _node("ifelse", _membership(pieces[i], cell, part.box), values[i], body)
    return body


def _reads(expr: Expr, name: str) -> bool:
    return any(e == name for e in walk_once(expr))


def _combined(name: str, pieces: list[_Piece], system: _System) -> Expr:
    """The one right-hand side of ``name`` that ``pieces`` make up."""
    shape = system.shapes.get(name)
    extents = _check_cover(name, pieces, [system.sizes.get(s) for s in shape] if shape else None)
    pieces = [p for p in pieces if all(a.count != 0 for a in p.loops)]
    readers = [_CellReader(name, p, system) for p in pieces]
    sized = all(a.cells is not None for a in pieces[0].loops)
    as_one_loop = not sized or any(_reads(p.eq.rhs, name) for p in pieces)
    if len(pieces) == 1 and not as_one_loop and len(pieces[0].frame) == len(extents):
        return _region_value(pieces[0], readers[0])
    space = tuple((1, n) if n else None for n in extents)
    cell = fresh_loops([p.eq.rhs for p in pieces], len(extents))

    def loop(part: _Part, ranges: list[Any]) -> ExprNode:
        values = {i: readers[i].value_at(pieces[i].eq.rhs, list(cell)) for i in part.pieces}
        return ExprNode(
            op="faq",
            args=[],
            output_idx=list(cell),
            ranges=dict(zip(cell, ranges, strict=True)),
            expr=_selected(part, pieces, values, cell),
        )

    members = tuple(range(len(pieces)))
    if not as_one_loop and all(a.dense for p in pieces for a in p.loops):
        whole = _Part(space, members)
    else:
        whole = _partition(space, members, pieces)
    if as_one_loop:
        sources = shape or [a.source for a in pieces[0].loops]
        return loop(whole, [{"from": s} if s else [1, n] for s, n in zip(sources, extents)])
    regions: list[list[list[int]]] = []
    values: list[Expr] = []
    for part in whole.leaves():
        if all(a.dense for i in part.pieces for a in pieces[i].loops):
            for i in part.pieces:
                regions.append([list(a.cells[:2]) for a in pieces[i].loops])  # type: ignore[index]
                values.append(_region_value(pieces[i], readers[i]))
        else:
            box = [list(bounds) for bounds in part.box if bounds is not None]
            regions.append(box)
            values.append(loop(part, box))
    return ExprNode(op="makearray", args=[], regions=regions, values=values)


# ---------------------------------------------------------------------------
# The two rewrites
# ---------------------------------------------------------------------------


class _System:
    """What the rewrites read of a flattened system: its index sets, their known
    extents, the declared shape of every array, and what is known of a joined operand."""

    def __init__(self, flat: FlattenedSystem) -> None:
        self.index_sets: Mapping[str, Any] = flat.index_sets or {}
        self.sizes = {
            name: n
            for name, entry in self.index_sets.items()
            if (n := index_set_extent(entry)) is not None
        }
        self.shapes = {
            name: list(var.shape)
            for part in (flat.parameters, flat.state_variables, flat.observed_variables)
            for name, var in part.items()
            if var.shape
        }
        self._flat = flat

    @cached_property
    def operands(self) -> Mapping[str, Sequence[str]]:
        """:func:`.shape_cover.operand_shapes` of the system."""
        return operand_shapes(self._flat, self.sizes, promoted_axes(self._flat))


def _written_cells(eq: FlattenedEquation) -> tuple[str, ExprNode, bool] | None:
    """The unknown ``eq`` writes some cells of, its left-hand side without the
    derivative, and whether it is one; ``None`` for a whole-variable equation."""
    lhs = eq.lhs
    if not isinstance(lhs, ExprNode):
        return None
    gather = lhs.expr if is_aggregate_op(lhs.op) else lhs
    derivative = isinstance(gather, ExprNode) and gather.op == "D" and bool(gather.args)
    if derivative:
        gather = gather.args[0]  # type: ignore[union-attr]
        lhs = replace(lhs, expr=gather) if is_aggregate_op(lhs.op) else gather
    if not (isinstance(gather, ExprNode) and gather.op == "index" and gather.args):
        return None
    name = gather.args[0]
    if not isinstance(name, str) or any(
        isinstance(node, ExprNode) and node.op == "ic" for node in walk_once(eq.rhs)
    ):
        return None
    return name, lhs, derivative  # type: ignore[return-value]


def _is_value_invention(rhs: Expr) -> bool:
    return any(
        isinstance(e, ExprNode) and (e.distinct or e.op == "distinct") for e in walk_once(rhs)
    )


def _starts_past_one_unsized(piece: _Piece, name: str, system: _System) -> bool:
    """Whether an axis of no known extent is written from an index past 1, which
    leaves no cover to check."""
    shape = system.shapes.get(name) or [None] * len(piece.loops)
    return any(a.first != 1 and s not in system.sizes for a, s in zip(piece.loops, shape))


def combine_piecewise_definitions(flat: FlattenedSystem) -> FlattenedSystem:
    """Rewrite the equations that define an arrayed unknown in pieces as one
    whole-array definition (see the module docstring), and one equation that
    writes the whole array in another axis order or from another origin as the
    definition it is. ``flat`` itself when there are none.

    Raises :class:`~earthsci_ast.flatten.EquationCountMismatchError` when the
    pieces leave a cell unwritten or write one twice.
    """
    written: dict[str, list[tuple[int, ExprNode]]] = {}
    integrated: set[str] = set()
    for i, eq in enumerate(flat.equations):
        found = _written_cells(eq)
        if found is None:
            continue
        name, lhs, derivative = found
        if derivative:
            integrated.add(name)
        elif not _is_value_invention(eq.rhs):
            written.setdefault(name, []).append((i, lhs))
    system: _System | None = None
    combined: dict[int, FlattenedEquation] = {}
    dropped: set[int] = set()
    for name, sides in written.items():
        if name in integrated:
            continue
        if len(sides) == 1 and sides[0][1].op == "index":
            if any(type(s) is not int for s in sides[0][1].args[1:]):
                continue  # the bare-index form of esm-spec §6.3.1
        system = system or _System(flat)
        eqs = [flat.equations[i] for i, _ in sides]
        pieces = [_piece(eq, lhs, name, system.index_sets) for eq, (_, lhs) in zip(eqs, sides)]
        if None in pieces:
            if len(eqs) == 1:
                continue
            raise UnsupportedConstructError(
                "indexed definition",
                f"of '{name}' in pieces, one of which has a left-hand side that is neither an "
                "element nor a box of cells,",
                _EVALUATOR,
            )
        if len(eqs) == 1 and _starts_past_one_unsized(pieces[0], name, system):  # type: ignore[arg-type]
            continue
        rhs = _combined(name, pieces, system)  # type: ignore[arg-type]
        origins = _union_origins([c for eq in eqs for c in eq.contributions])
        first, *others = (i for i, _ in sides)
        combined[first] = replace(
            eqs[0], lhs=name, rhs=rhs, contributions=[Contribution(rhs, origins)], lifted=False
        )
        dropped.update(others)
    if not combined:
        return flat
    return replace(
        flat,
        equations=[combined.get(i, eq) for i, eq in enumerate(flat.equations) if i not in dropped],
        _infer_shapes_cache=None,
    )


def _derivative_value(rhs: Expr, lhs: ExprNode, piece: _Piece, reader: _CellReader) -> ExprNode:
    """``rhs`` as a ``faq`` over the ranges of ``lhs`` that reads its arrays at the
    cell. Its loops are fresh names where an array reads the symbols of ``lhs``."""
    outputs, ranges = list(lhs.output_idx or []), dict(lhs.ranges or {})
    if reader.varies_with_cell(rhs):
        fresh = dict(zip(outputs, fresh_loops([rhs, lhs], len(outputs))))
        cell = [_shift(fresh[a.symbol], a.offset) if a.symbol else a.first for a in piece.loops]
        body = reader.value_at(rhs, cell)
        outputs, ranges = list(fresh.values()), {fresh[s]: r for s, r in ranges.items()}
    else:
        body = reader.read(rhs, piece.cell())
    return ExprNode(op="faq", args=[], output_idx=outputs, ranges=ranges, expr=body)


def _body_arrays(node: Expr) -> list[ExprNode]:
    """The arrays that the body and filter of the ``faq`` ``node`` combine."""
    if not isinstance(node, ExprNode) or not is_aggregate_op(node.op):
        return []
    return [a for e in (node.expr, node.filter) if e is not None for a in _arrays(e)]


def _holds_nested_array(expr: Expr, seen: dict[int, bool]) -> bool:
    if not isinstance(expr, ExprNode):
        return False
    found = seen.get(id(expr))
    if found is None:
        found = bool(_body_arrays(expr)) or any(
            _holds_nested_array(child, seen) for child in iter_children(expr)
        )
        seen[id(expr)] = found
    return found


def _read_nested_arrays(flat: FlattenedSystem) -> FlattenedSystem:
    """``flat`` with every array that the body of a ``faq`` combines read at that
    ``faq``'s cell."""
    seen: dict[int, bool] = {}
    system: _System | None = None

    def reader(lhs: Expr) -> Callable[[Expr], Expr]:
        name = next((e for e in walk_once(lhs) if isinstance(e, str)), "?")
        derivative = any(isinstance(e, ExprNode) and e.op == "D" for e in walk_once(lhs))
        # An array that reads the unknown being defined differs between its cells too.
        scope = frozenset() if derivative else frozenset({name})
        memo: dict[tuple[int, frozenset[str]], Expr] = {}

        def read(expr: Expr) -> Expr:
            nonlocal system
            if not _holds_nested_array(expr, seen):
                return expr
            system = system or _System(flat)
            return _read_nested(expr, name, system, scope, memo)

        return read

    def equation(eq: FlattenedEquation) -> FlattenedEquation:
        if not _holds_nested_array(eq.rhs, seen):
            return eq
        read = reader(eq.lhs)
        contributions = [replace(c, expr=read(c.expr)) for c in eq.contributions]
        lhs, rhs = eq.lhs, read(eq.rhs)
        if isinstance(lhs, ExprNode) and lhs.op == "index" and is_aggregate_op(eq.rhs.op):
            # A bare-index left-hand side names the output indices of its ``faq``.
            old, new = eq.rhs.output_idx or [], rhs.output_idx or []
            lhs = substitute(lhs, {a: b for a, b in zip(old, new) if a != b})
        return replace(eq, lhs=lhs, rhs=rhs, contributions=contributions)

    equations = [equation(eq) for eq in flat.equations]
    initial = [equation(eq) for eq in flat.initialization_equations]
    values = [(name, reader(name)(value)) for name, value in flat.field_ics]
    if system is None:
        return flat
    return replace(
        flat,
        equations=equations,
        initialization_equations=initial,
        field_ics=values,
        _infer_shapes_cache=None,
    )


def _read_nested(
    expr: Expr,
    name: str,
    system: _System,
    scope: frozenset[str],
    memo: dict[tuple[int, frozenset[str]], Expr],
) -> Expr:
    """``expr``, in an equation for ``name``, with every array that the body of a
    ``faq`` combines read at that ``faq``'s cell, innermost first. ``scope`` holds
    the names whose value differs between cells: the loop symbols bound around ``expr``."""
    if not isinstance(expr, ExprNode):
        return expr
    key = (id(expr), scope)
    if key not in memo:
        inner = scope | set(loop_symbols(expr))
        out = map_children(expr, lambda e: _read_nested(e, name, system, inner, memo))
        if out.output_idx and (arrays := _body_arrays(out)):
            out = _read_body(out, arrays, name, system, inner)
        memo[key] = out
    return memo[key]


def _operand_axis(node: ExprNode, symbol: str, system: _System) -> str | None:
    """The unique operand axis indexed by an unshadowed output symbol."""
    axes: set[str] = set()
    seen: set[int] = set()

    def visit(e: Expr) -> None:
        if not isinstance(e, ExprNode) or id(e) in seen or symbol in loop_symbols(e):
            return
        seen.add(id(e))
        if e.op == "index" and e.args and isinstance(e.args[0], str):
            shape = system.operands.get(e.args[0], ())
            axes.update(axis for idx, axis in zip(e.args[1:], shape) if idx == symbol)
        for child in iter_children(e):
            visit(child)

    visit(node.expr)
    visit(node.filter)
    return next(iter(axes)) if len(axes) == 1 else None


def _read_body(
    node: ExprNode, arrays: list[ExprNode], name: str, system: _System, scope: frozenset[str]
) -> ExprNode:
    """The ``faq`` ``node`` with ``arrays``, which its body combines, read at its
    cell: the axes they align with are its output axes (esm-spec §4.3.4). One that
    reads no name of ``scope`` is the same at every cell, so it is built once; any
    other is inlined."""

    def refusal(why: str) -> UnsupportedConstructError:
        return UnsupportedConstructError(
            "faq",
            f"in an equation for '{name}', that reads an array at its cells {why},",
            _EVALUATOR,
        )

    if node.distinct or node.key is not None:
        raise refusal("while it invents them")
    ranges = node.ranges or {}
    loops: list[_Loop] = []
    for slot in node.output_idx or []:
        if isinstance(slot, int):
            loops.append(_Loop((slot, slot, 1), slot))
            continue
        if slot not in ranges and (axis := _operand_axis(node, slot, system)):
            ranges = {**ranges, slot: {"from": axis}}
        loop = _range_loop(ranges.get(slot), 0, slot, system.index_sets)
        if loop is None:
            raise refusal(f"over a range of '{slot}' that is not static")
        loops.append(loop)
    piece = _Piece(None, tuple(loops), tuple(range(len(loops))))  # type: ignore[arg-type]
    reader = _CellReader(name, piece, system, over=[a.source for a in loops])
    outputs = reader.symbols
    reader.symbols = outputs | scope
    cell = piece.cell()
    varying = [a for a in arrays if _reads_loop(a, scope)]
    fresh: dict[str, Expr] = {}
    if varying:
        # The names of the cell must occur nowhere in what is inlined.
        if node.join:
            raise refusal("that depends on the cell beside a join")
        names = [a.symbol for a in loops if a.symbol is not None]
        fresh = dict(zip(names, fresh_loops([node], len(names))))
        cell = [z if a.symbol is None else fresh[a.symbol] for a, z in zip(loops, cell)]
    done: dict[int, Expr] = {}
    for array in arrays:
        done[id(array)] = reader.element(replace(array, shared_operand=True), cell)
    for array in varying:
        # Dropping literal singleton axes preserves positions. Inline the
        # producer with the reshape's positional frame, keeping outer reads local.
        if (
            array.op == "reshape"
            and array.args
            and isinstance(source := array.args[0], ExprNode)
            and source.op == "faq"
            and source.output_idx
            and (sizes := reader._extents(source, _named_axes(source)))
            and [n for s, n in zip(source.output_idx, sizes) if s != 1] == array.shape
        ):
            squeezed = replace(source, output_idx=[s for s in source.output_idx if s != 1])
            element = reader.inlined(squeezed, cell, reshape=array)
            if element is not None:
                done[id(array)] = element
                continue
        if array.op in ("reshape", "transpose", "concat"):
            # Index the transformed array inside the loop, without sharing it across cells.
            done[id(array)] = substitute(reader.element(array, cell), fresh)
            continue
        element = reader.inlined(array, cell)
        if element is None:
            raise refusal(
                f"where a `{array.op}` that is not a `faq` over plain ranges depends on it"
            )
        done[id(array)] = element

    def read(expr: Expr) -> Expr:
        return reader._read(expr, cell, done, fresh)

    return replace(
        node,
        output_idx=[fresh.get(s, s) for s in node.output_idx or []],
        ranges={fresh.get(s, s): renamed_range(r, fresh) for s, r in ranges.items()},
        expr=read(node.expr),
        filter=None if node.filter is None else read(node.filter),
        share_operands=True,
    )


def _names_parent(expr: Expr, names: set[str] | frozenset[str]) -> bool:
    """Whether a ragged range in ``expr`` has a symbol of ``names``, bound outside
    ``expr``, for its parent."""
    seen: set[tuple[int, frozenset[str]]] = set()

    def held(e: Expr, names: frozenset[str]) -> bool:
        if not isinstance(e, ExprNode) or (id(e), names) in seen:
            return False
        seen.add((id(e), names))
        ranges = e.ranges or {}
        names -= {*ranges, *map(str, e.output_idx or ())}
        return any(
            isinstance(r, dict) and not names.isdisjoint(r.get("of") or ()) for r in ranges.values()
        ) or any(held(child, names) for child in iter_children(e))

    return held(expr, frozenset(names))


def _reads_loop(array: ExprNode, scope: frozenset[str]) -> bool:
    """Whether ``array`` reads a symbol of ``scope``, by name or as the parent of a
    ragged range."""
    free = iter_free_names(array, seen=set())
    return not scope.isdisjoint(free) or _names_parent(array, scope)


def read_arrays_at_cells(flat: FlattenedSystem) -> FlattenedSystem:
    """Rewrite each ``faq(D(w[k])) ~ rhs`` whose ``rhs`` is or combines an array,
    other than one with an element per cell in the left-hand side's order, as a
    ``faq`` over the same cells that reads the array's element at each; then read
    every array in the body of a ``faq`` at that ``faq``'s cell."""
    return _read_nested_arrays(_read_derivatives_at_cells(flat))


def _read_derivatives_at_cells(flat: FlattenedSystem) -> FlattenedSystem:
    system: _System | None = None
    equations: list[FlattenedEquation] = []
    changed = False
    for eq in flat.equations:
        new = eq
        found = _written_cells(eq)
        if found is not None and found[2] and is_aggregate_op(found[1].op):
            system = system or _System(flat)
            name, lhs, _ = found
            piece = _piece(eq, lhs, name, system.index_sets)
            reader = _CellReader(name, piece, system) if piece is not None else None
            if reader is not None and (
                piece.eq is not eq or not reader.is_cellwise(eq.rhs)  # type: ignore[union-attr]
            ):
                rhs = _derivative_value(piece.eq.rhs, lhs, piece, reader)  # type: ignore[arg-type]
                origins = _union_origins(eq.contributions)
                new = replace(eq, rhs=rhs, contributions=[Contribution(rhs, origins)])
                changed = True
        equations.append(new)
    return replace(flat, equations=equations, _infer_shapes_cache=None) if changed else flat
