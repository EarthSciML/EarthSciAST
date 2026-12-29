"""Arrays in the body of a ``faq`` (esm-spec §4.3.1).

The ``expr`` and ``filter`` of a ``faq`` have one value per index tuple. Where one
combines a computed or literal array elementwise, the array stands for its
element at the cell the output indices name: by index set when it names its axes,
otherwise by position (§4.3.4). A contracted index names no cell, so a ``faq``
without output indices has no such element and is refused.

:func:`read_body_arrays` writes each such read as an explicit ``index``, once, on
the system every array compiler starts from, so no compiler meets the array itself.
A shaped variable read by bare name is ``faq_bare_array_operand``, reported before.

Mirrors ``cell_read.jl`` and ``faq_body_arrays.rs``.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import replace
from typing import Any

from .error_handling import FAQ_ARRAY_BODY
from .errors import SimulationError
from .esm_types import Expr, ExprNode
from .expr_walk import iter_children, map_children
from .flatten import FlattenedSystem
from .index_alignment import ELEMENTWISE_OPS, axis_sizes, promoted_axes
from .index_ranges import expand_range
from .shape_cover import _named_sets, _outputs, positional_extents


def read_body_arrays(flat: FlattenedSystem) -> FlattenedSystem:
    """``flat`` with every array in a ``faq``'s ``expr`` or ``filter`` read at the
    cell; ``flat`` itself when there is none."""
    sides = [
        *(eq.rhs for eq in flat.equations),
        *(rhs for _, rhs in flat.field_ics),
        *(side for eq in flat.initialization_equations for side in (eq.lhs, eq.rhs)),
    ]
    if not _has_body_array(sides):
        return flat
    read = _BodyReader(axis_sizes(flat.index_sets), promoted_axes(flat, include_anonymous=True)).at

    def in_equation(eq: Any) -> Any:
        contributions = [replace(c, expr=read(c.expr)) for c in eq.contributions]
        return replace(eq, lhs=read(eq.lhs), rhs=read(eq.rhs), contributions=contributions)

    return replace(
        flat,
        equations=[in_equation(eq) for eq in flat.equations],
        field_ics=[(name, read(rhs)) for name, rhs in flat.field_ics],
        initialization_equations=[in_equation(eq) for eq in flat.initialization_equations],
    )


def _is_array(node: ExprNode) -> bool:
    """Whether ``node`` itself makes an array, whatever its number of elements."""
    if node.op == "faq":
        return bool(node.output_idx)
    if node.op == "const":
        return isinstance(node.value, (list, tuple))
    return node.op in ("makearray", "reshape", "transpose", "concat")


def _has_body_array(exprs: list[Expr]) -> bool:
    """Whether a ``faq`` in ``exprs`` combines an array elementwise."""
    outside: set[int] = set()
    inside: set[int] = set()
    # Each node with whether it is on the value path of a ``faq``'s body.
    stack = [(expr, False) for expr in exprs]
    while stack:
        node, in_body = stack.pop()
        if not isinstance(node, ExprNode):
            continue
        seen = inside if in_body else outside
        if id(node) in seen:
            continue
        seen.add(id(node))
        if in_body and _is_array(node):
            return True
        if node.op in ELEMENTWISE_OPS:
            stack.extend((arg, in_body) for arg in node.args or [])
        elif node.op == "faq":
            body = (node.expr, node.filter)
            stack.extend((c, any(c is b for b in body)) for c in iter_children(node))
        elif id(node) not in (outside if in_body else inside):
            stack.extend((c, False) for c in iter_children(node))
    return False


def _body_arrays(faq: ExprNode) -> list[ExprNode]:
    """The arrays the ``expr`` and ``filter`` of ``faq`` combine elementwise."""
    found: list[ExprNode] = []
    seen: set[int] = set()
    stack = [faq.filter, faq.expr]
    while stack:
        node = stack.pop()
        if not isinstance(node, ExprNode) or id(node) in seen:
            continue
        seen.add(id(node))
        if _is_array(node):
            found.append(node)
        elif node.op in ELEMENTWISE_OPS:
            stack.extend(reversed(node.args or []))
    return found


class _BodyReader:
    """Reads body arrays at the cell, a shared node object once."""

    def __init__(self, sizes: dict[str, int], shapes: Mapping[str, Sequence[str]]) -> None:
        self.sizes = sizes
        self.shapes = shapes
        self.done: dict[int, tuple[ExprNode, Expr]] = {}

    def at(self, expr: Expr) -> Expr:
        if not isinstance(expr, ExprNode):
            return expr
        if id(expr) not in self.done:
            # The key's node is held, so that its address is not reused.
            self.done[id(expr)] = (expr, self._rebuilt(expr))
        return self.done[id(expr)][1]

    def _rebuilt(self, node: ExprNode) -> ExprNode:
        new = map_children(node, self.at)
        if all(a is b for a, b in zip(iter_children(new), iter_children(node), strict=True)):
            new = node
        if new.op != "faq" or not (arrays := _body_arrays(new)):
            return new
        if not new.output_idx:
            raise _array_body(arrays[0])
        reads = {id(a): ExprNode(op="index", args=[a, *self._cell(new, a)]) for a in arrays}
        placed: dict[int, Expr] = {}

        def place(expr: Expr) -> Expr:
            if not isinstance(expr, ExprNode):
                return expr
            if id(expr) in reads:
                return reads[id(expr)]
            if expr.op not in ELEMENTWISE_OPS:
                return expr
            if id(expr) not in placed:
                placed[id(expr)] = map_children(expr, place)
            return placed[id(expr)]

        return replace(new, expr=place(new.expr), filter=place(new.filter))

    def _cell(self, faq: ExprNode, array: ExprNode) -> list[Expr]:
        """The position of the element of ``array`` at the cell of ``faq``, one
        subscript per axis of ``array`` (esm-spec §4.3.4)."""
        loops = _outputs(faq)
        frame = [_index_set(faq, sym) for sym in loops]
        named = _named_sets(array) if array.op == "faq" else None
        if named is not None and any(s is not None for s in frame):
            if named == frame:
                return list(loops)
            if any(named.count(s) != 1 or frame.count(s) != 1 for s in named):
                raise _mismatch(
                    f"reads a faq over {named} in its body, whose element the output axes "
                    f"{[s or 'an inline range' for s in frame]} do not identify"
                )
            return [loops[frame.index(s)] for s in named]
        extents = [self.sizes.get(s) for s in named] if named else self._extents(array)
        cells = [self._count(faq, sym) for sym in loops]
        if (
            extents is None
            or len(extents) > len(cells)
            or any(n is None or n not in (1, want) for n, want in zip(extents, cells))
        ):
            raise _mismatch(
                f"has cells over extents {cells}, but its body reads a `{array.op}` of extents "
                f"{extents if extents is not None else 'that are not known here'}"
            )
        return [1 if n == 1 else _position(faq, sym) for n, sym in zip(extents, loops)]

    def _extents(self, array: Expr) -> list[int | None] | None:
        """The extents of an array placed by position, a ``transpose`` or ``concat``
        of such arrays or of variables included."""
        if isinstance(array, str):
            axes = self.shapes.get(array)
            return [self.sizes.get(s) for s in axes] if axes else None
        if not isinstance(array, ExprNode):
            return None
        if array.op == "faq" and (named := _named_sets(array)):
            return [self.sizes.get(s) for s in named]
        if array.op == "transpose":
            own = self._extents(array.args[0])
            order = array.perm if array.perm is not None else range(len(own or []))[::-1]
            return [own[d] for d in order] if own else None
        if array.op == "concat":
            parts = [self._extents(a) for a in array.args]
            axis = array.axis or 0
            if any(p is None or len(p) != len(parts[0]) or None in p for p in parts):
                return None
            along = sum(p[axis] for p in parts)
            return [along if d == axis else n for d, n in enumerate(parts[0])]
        return positional_extents(array, self.sizes)

    def _count(self, faq: ExprNode, sym: Any) -> int | None:
        """How many cells ``faq`` has along the output axis ``sym``."""
        if not isinstance(sym, str):
            return 1
        if (index_set := _index_set(faq, sym)) is not None:
            return self.sizes.get(index_set)
        bounds = (faq.ranges or {}).get(sym)
        if isinstance(bounds, (list, tuple)) and all(type(b) is int for b in bounds):
            return len(expand_range(list(bounds)))
        return None


def _index_set(faq: ExprNode, sym: Any) -> str | None:
    """The whole index set the output index ``sym`` ranges over, if it does."""
    spec = (faq.ranges or {}).get(sym) if isinstance(sym, str) else None
    return spec.get("from") if isinstance(spec, dict) and not spec.get("of") else None


def _position(faq: ExprNode, sym: Any) -> Expr:
    """The 1-based position of the value of ``sym`` in its range."""
    bounds = (faq.ranges or {}).get(sym)
    if not isinstance(bounds, (list, tuple)):
        return sym
    first, step = bounds[0], bounds[1] if len(bounds) == 3 else 1
    offset: Expr = sym if first == 0 else ExprNode(op="-", args=[sym, first])
    if step != 1:
        offset = ExprNode(op="/", args=[offset, step])
    elif first == 1:
        return sym
    return ExprNode(op="+", args=[offset, 1])


def _array_body(array: ExprNode) -> SimulationError:
    return SimulationError(
        f"{FAQ_ARRAY_BODY}: a faq with no output index has an array (a `{array.op}`) in its "
        "`expr` or `filter`. The body has one value per index tuple, and with no output index "
        "nothing says which element of the array that is. Read the element through "
        "`index(array, i, …)`, for an array passed to an operator in the argument itself "
        "(esm-spec §4.3.1)"
    )


def _mismatch(detail: str) -> SimulationError:
    return SimulationError(f"array_shape_mismatch: a faq {detail} (esm-spec §4.3.1, §4.3.4)")
