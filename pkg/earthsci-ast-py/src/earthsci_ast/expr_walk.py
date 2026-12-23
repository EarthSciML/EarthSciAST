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

from collections.abc import Iterator
from dataclasses import replace
from typing import Any, Callable

from .esm_types import EXPR_CHILD_SPEC, Expr, ExprNode
from .json_walk import iter_child_values

__all__ = ["iter_children", "iter_free_names", "any_child", "map_children", "walk", "fresh_loops"]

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


def iter_free_names(expr: Expr | dict[str, Any]) -> Iterator[str]:
    """Yield every variable reference in ``expr`` that no enclosing node binds,
    once per occurrence. The binders are a ``faq`` / ``makearray`` loop symbol
    (``output_idx``, a ``ranges`` key) and an ``integral``'s integration
    variable; a node that binds a name shadows it for its whole subtree.
    Raw expressions are accepted for structural validation before parsing."""
    yield from _free_names(expr, frozenset())


def _free_names(expr: Expr | dict[str, Any], bound: frozenset[str]) -> Iterator[str]:
    if isinstance(expr, str):
        if expr not in bound:
            yield expr
        return
    if isinstance(expr, dict) and "op" in expr and expr["op"] != "enum":
        output_idx, ranges, var = expr.get("output_idx"), expr.get("ranges"), expr.get("var")
        children = (child for _, child in iter_child_values(expr))
    elif isinstance(expr, ExprNode) and expr.op != "enum":
        output_idx, ranges, var = expr.output_idx, expr.ranges, expr.var
        children = iter_children(expr)
    else:
        return
    binds = [*(output_idx or []), *(ranges or {})]
    if var is not None:
        binds.append(var)
    inner = bound.union(b for b in binds if isinstance(b, str)) if binds else bound
    for child in children:
        yield from _free_names(child, inner)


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


def walk(expr: Any) -> Iterator[Any]:
    """Pre-order walk over an expression tree, yielding every node —
    the root first, including ``str`` leaves and numeric literals."""
    yield expr
    if isinstance(expr, ExprNode):
        for child in iter_children(expr):
            yield from walk(child)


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
