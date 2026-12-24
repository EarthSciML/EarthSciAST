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

from collections.abc import Iterable, Iterator
from dataclasses import replace
from typing import Any, Callable

from .esm_types import EXPR_CHILD_SPEC, Expr, ExprNode
from .json_walk import iter_child_values

__all__ = ["iter_children", "iter_free_names", "loop_symbols", "any_child", "map_children", "walk"]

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


def walk(expr: Any) -> Iterator[Any]:
    """Pre-order walk over an expression tree, yielding every node —
    the root first, including ``str`` leaves and numeric literals."""
    yield expr
    if isinstance(expr, ExprNode):
        for child in iter_children(expr):
            yield from walk(child)
