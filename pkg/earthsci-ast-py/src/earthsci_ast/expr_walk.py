"""Canonical ExprNode child traversal.

This module is the ONE definition of which :class:`~.esm_types.ExprNode`
fields carry child expressions. Every AST traversal in this package must go
through :func:`iter_children` / :func:`map_children` / :func:`any_child` /
:func:`walk` rather than enumerating fields by hand — hand-rolled walkers
have historically each covered a different subset and missed variables
hidden in aggregate bodies, ``filter`` predicates, or integral bounds.

Mirrors the Rust binding's ``ExpressionNode::for_each_child`` /
``map_children`` (types.rs), which visits ``args``, ``lower``, ``upper``,
``expr``, ``filter``, then ``values``. Python additionally visits ``key``
(the RFC §5.5 ``distinct`` key expression, parsed as a nested Expression)
between ``filter`` and ``values``.

Note: this enumerates *children* only. ``output_idx``, ``ranges``, and
``wrt`` bind index symbols for the node's body; callers that resolve
variable names decide how to treat bound symbols.
"""

from __future__ import annotations

from collections.abc import Container, Iterable, Iterator
from dataclasses import replace
from typing import Any, Callable

from .esm_types import EXPR_CHILD_SPEC, Expr, ExprNode
from .json_walk import iter_child_values
from .sharing import sharing_is_on

__all__ = [
    "any_child",
    "fresh_loops",
    "index_arg_loop",
    "iter_children",
    "iter_free_names",
    "lift_loops",
    "lift_stencils",
    "loop_symbols",
    "map_changed_children",
    "map_children",
    "walk",
    "walk_once",
]

# The child-bearing ExprNode fields and their codec kinds, in canonical visit
# order — read from the SINGLE ExprNode field declaration (``EXPR_CHILD_SPEC`` in
# esm_types), so a new expression-bearing field is walked automatically. Order:
# ``args``, then the single-expr slots (``lower``/``upper``/``expr``/``filter``/
# ``key``), then ``values``.
_CHILD_SPEC = EXPR_CHILD_SPEC

# Single-child expression slots, in canonical visit order (kind == "expr").
# Preserved as a named constant for the historical reference in
# ``structural_checks`` (the one true single-child-field set).
_SINGLE_CHILD_FIELDS = tuple(name for name, kind in _CHILD_SPEC if kind == "expr")


def iter_children(node: ExprNode) -> Iterator[Expr]:
    """Yield every expression-bearing child of ``node`` in deterministic
    order: ``args``, then ``lower``/``upper``/``expr``/``filter``/``key``,
    then ``values``."""
    for name, kind in _CHILD_SPEC:
        child = getattr(node, name)
        if child is None:
            continue
        if kind == "expr":
            yield child
        elif kind == "expr_list":
            yield from child


def loop_symbols(node: ExprNode | dict[str, Any]) -> list[str]:
    """The symbols ``node`` binds for its children: a ``faq`` / ``makearray``
    loop symbol (``output_idx``, a ``ranges`` key) and an ``integral``'s
    integration variable."""
    if isinstance(node, dict):
        output_idx, ranges, var = node.get("output_idx"), node.get("ranges"), node.get("var")
    else:
        output_idx, ranges, var = node.output_idx, node.ranges, node.var
    return [b for b in (*(output_idx or []), *(ranges or {}), var) if isinstance(b, str)]


def _op_args(node: Any) -> tuple[str | None, list]:
    if isinstance(node, dict):
        return node.get("op"), node.get("args") or []
    return (node.op, node.args or []) if isinstance(node, ExprNode) else (None, [])


def _operator_nodes(expr: Any, seen: set[int]) -> Iterator[Any]:
    """The operator nodes of a raw or parsed tree in pre-order, a shared one once."""
    if not isinstance(expr, (dict, ExprNode)) or id(expr) in seen:
        return
    seen.add(id(expr))
    yield expr
    if isinstance(expr, dict):
        children = [c for name, c in iter_child_values(expr) if name != "regions"]
    else:
        children = list(iter_children(expr))
    for child in children:
        yield from _operator_nodes(child, seen)


def index_arg_loop(expr: Any) -> str | None:
    """The first bare name in a subscript expression (its loop symbol), or
    ``None`` for a constant position."""
    if isinstance(expr, str):
        return expr
    return next((v for a in _op_args(expr)[1] if (v := index_arg_loop(a)) is not None), None)


def lift_stencils(rhs: Any) -> Iterator[Any]:
    """Operator makearrays in a raw or parsed tendency, in traversal order."""
    return (n for n in _operator_nodes(rhs, set()) if _op_args(n)[0] == "makearray")


def lift_loops(rhs: Any, lifted: Container[str]) -> list[str] | None:
    """The loops the pointwise lift (esm-spec §10.5) puts around the whole
    right-hand side ``rhs``, one per grid dimension, or ``None`` if it has none
    to put. They are the subscripts of the first gather of a ``lifted`` state,
    inside an operator ``makearray``, that has a loop symbol in every dimension
    of the first ``makearray``'s regions. ``rhs`` is a raw or a parsed tree."""
    stencils = list(lift_stencils(rhs))
    if not stencils:
        return None
    first = stencils[0]
    regions = first.get("regions") if isinstance(first, dict) else first.regions
    if not regions:
        return None
    seen: set[int] = set()
    for stencil in stencils:
        for node in _operator_nodes(stencil, seen):
            op, args = _op_args(node)
            if op != "index" or len(args) - 1 != len(regions[0]):
                continue
            if isinstance(args[0], str) and args[0] in lifted:
                loops = [index_arg_loop(a) for a in args[1:]]
                if None not in loops:
                    return loops
    return None


def iter_free_names(
    expr: Expr | dict[str, Any],
    bound: Iterable[str] = (),
    *,
    binders: Callable[[ExprNode | dict[str, Any]], Iterable[str]] = loop_symbols,
    seen: set[tuple[int, frozenset[str]]] | None = None,
) -> Iterator[str]:
    """Yield every variable reference in ``expr`` that neither ``bound`` nor an
    enclosing node binds, once per occurrence. ``binders`` gives the names a node
    binds; it shadows them for its whole subtree.
    Raw expressions are accepted for structural validation before parsing.
    With ``seen``, a node object that occurs again under the same bound names is
    skipped, so an expression that shares subtrees is walked once."""
    yield from _free_names(expr, frozenset(bound), binders, seen)


def _free_names(expr, bound: frozenset[str], binders, seen) -> Iterator[str]:
    if isinstance(expr, str):
        if expr not in bound:
            yield expr
        return
    if isinstance(expr, dict) and "op" in expr and expr["op"] != "enum":
        children = (child for _, child in iter_child_values(expr))
    elif isinstance(expr, ExprNode) and expr.op != "enum":
        children = iter_children(expr)
    else:
        return
    if seen is not None:
        key = (id(expr), bound)
        if key in seen:
            return
        seen.add(key)
    inner = bound.union(binders(expr))
    for child in children:
        yield from _free_names(child, inner, binders, seen)


def mentions_free(expr: Expr, name: str) -> bool:
    """Whether ``name`` occurs FREE in ``expr`` (see :func:`iter_free_names`)."""
    return any(n == name for n in iter_free_names(expr))


def any_child(node: ExprNode, predicate: Callable[[Expr], bool]) -> bool:
    """True if ``predicate`` holds for any child of ``node``."""
    return any(predicate(child) for child in iter_children(node))


def map_children(node: ExprNode, fn: Callable[[Expr], Expr]) -> ExprNode:
    """Rebuild ``node`` with ``fn`` applied to every child expression.

    Uses :func:`dataclasses.replace`, so every non-child sidecar field
    (``op``, ``wrt``, ``dim``, ``ranges``, ``regions``, ``reduce``,
    ``semiring``, ``join``, ``distinct``, ``shape``, ``perm``, ``axis``,
    ``fn``, ``id``, ``handler_id``, ``name``, ``value`` — and any field added
    later) is preserved
    automatically. Never rebuild an ExprNode by listing fields by hand.
    """
    updates: dict = {}
    for name, kind in _CHILD_SPEC:
        child = getattr(node, name)
        if child is None:
            continue
        if kind == "expr":
            updates[name] = fn(child)
        elif kind == "expr_list":
            updates[name] = [fn(v) for v in child]
    return replace(node, **updates)


def map_changed_children(node: ExprNode, fn: Callable[[Expr], Expr]) -> ExprNode:
    """:func:`map_children`, or ``node`` itself when ``fn`` changes no child, so
    that an expression that shares subtrees still does."""
    new = map_children(node, fn)
    same = all(a is b for a, b in zip(iter_children(new), iter_children(node), strict=True))
    return node if same else new


def walk(expr: Any, *, all_occurrences: bool = False) -> Iterator[Any]:
    """Visit nodes and leaves in pre-order. During a sharing build, visit
    shared nodes once unless the caller needs to count all occurrences.
    Outside that context always visit every occurrence."""
    if not all_occurrences and sharing_is_on():
        yield from walk_once(expr)
        return
    yield expr
    if isinstance(expr, ExprNode):
        for child in iter_children(expr):
            yield from walk(child, all_occurrences=True)


def walk_once(expr: Any, seen: set[int] | None = None) -> Iterator[Any]:
    """:func:`walk` with a node object that occurs again yielded, with
    everything under it, only the first time; leaves are yielded wherever a
    yielded node holds them. For a question whose answer an equal second
    occurrence cannot change. ``seen`` carries the nodes met across calls."""
    seen = set() if seen is None else seen
    stack = [expr]
    while stack:
        node = stack.pop()
        if isinstance(node, ExprNode):
            if id(node) in seen:
                continue
            seen.add(id(node))
            stack.extend(reversed(list(iter_children(node))))
        yield node


def is_reduction(node: ExprNode) -> bool:
    """Whether ``node`` is a ``faq`` with no output index."""
    return node.op == "faq" and not node.output_idx


def faq_axes(node: ExprNode) -> list[str] | None:
    """The index sets of an array-valued ``faq`` whose every output index ranges
    over a whole one; ``None`` for any other node."""
    if node.op != "faq" or is_reduction(node):
        return None
    return faq_output_axes(node.output_idx, node.ranges)


def faq_output_axes(output_idx: Any, ranges: Any) -> list[str] | None:
    """Named axes of a raw or parsed faq in output order."""
    axes: list[str] = []
    for sym in output_idx or []:
        spec = (ranges or {}).get(sym) if isinstance(sym, str) else None
        if not (isinstance(spec, dict) and isinstance(spec.get("from"), str)) or spec.get("of"):
            return None
        axes.append(spec["from"])
    return axes


def is_anonymous_array(node: ExprNode) -> bool:
    """Whether ``node`` is an array with no index sets, or not one for each axis: a
    ``const`` array literal, a ``reshape`` result, or an array-valued ``faq`` with
    an output index over an inline interval (dense or stepped, whatever part of an
    index set it covers) or a singleton ``1`` (esm-spec §4.3.4 rule 2)."""
    if node.op == "faq":
        ranges = node.ranges or {}
        return not is_reduction(node) and any(
            not isinstance(s, str) or isinstance(ranges.get(s), (list, tuple))
            for s in node.output_idx or []
        )
    return node.op == "reshape" or (node.op == "const" and isinstance(node.value, list))


def fresh_loops(exprs: list[Expr], n: int) -> list[str]:
    """``_p0 … _p{n-1}``, each with one more ``_`` prefixed until none is a name
    ``exprs`` read or bind in any field (esm-spec §9.6.11): a variable, a loop
    symbol, a ``ranges`` key, an ``of`` parent, an ``integral``'s ``var``, a
    ``wrt`` or a ``dim``."""
    used: set[str] = set()
    seen: set[int] = set()
    stack: list[Expr] = list(exprs)
    while stack:
        node = stack.pop()
        if isinstance(node, str):
            used.add(node)
        if not isinstance(node, ExprNode) or id(node) in seen:
            continue
        seen.add(id(node))
        used.update(s for s in (node.output_idx or []) if isinstance(s, str))
        for symbol, spec in (node.ranges or {}).items():
            used.add(symbol)
            if isinstance(spec, dict):
                used.update(spec.get("of") or ())
        used.update(name for name in (node.wrt, node.dim, node.var) if name)
        stack.extend(iter_children(node))
    prefix = "_p"
    while True:
        loops = [f"{prefix}{d}" for d in range(n)]
        if used.isdisjoint(loops):
            return loops
        prefix = "_" + prefix
