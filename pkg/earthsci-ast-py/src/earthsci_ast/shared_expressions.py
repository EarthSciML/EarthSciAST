"""One object for each distinct expression.

A document can write the same subexpression out many times: a template that uses
its argument twice doubles it at every level. Lowering remembers its results by
the identity of the node, so equal nodes are made one node first. The work is then
one pass over what was written, and lowering of each distinct node.
"""

from __future__ import annotations

from collections.abc import Hashable
from dataclasses import fields
from typing import Any, overload

from .esm_types import Expr, ExprNode
from .expr_walk import map_children

#: The fields that make a node equal to another. The others say where it came from.
_COMPARED = frozenset(f.name for f in fields(ExprNode) if f.compare)


class SharedExpressions:
    """Gives equal expressions as one object."""

    def __init__(self) -> None:
        # The nodes are kept so that their identities stay theirs.
        self._found: dict[int, tuple[ExprNode, ExprNode]] = {}
        self._nodes: dict[Hashable, ExprNode] = {}

    @overload
    def of(self, e: ExprNode) -> ExprNode: ...
    @overload
    def of(self, e: Expr) -> Expr: ...
    def of(self, e: Expr) -> Expr:
        """The object that stands for ``e``. Its operands are such objects too."""
        if not isinstance(e, ExprNode):
            return e
        if id(e) not in self._found:
            key = self._key(e)
            node = self._nodes.get(key)
            if node is None:
                node = self._nodes[key] = map_children(e, self.of)
                self._found[id(node)] = node, node
            self._found[id(e)] = e, node
        return self._found[id(e)][1]

    def _key(self, e: ExprNode) -> Hashable:
        # The fields are always set, and in one order.
        return tuple(
            (
                name,
                id(value) if name == "value" and isinstance(value, list) else self._frozen(value),
            )
            for name, value in vars(e).items()
            if value is not None and name in _COMPARED
        )

    def _frozen(self, value: Any) -> Hashable:
        """``value`` as a key that tells 1, 1.0 and True apart, and 0.0 and -0.0."""
        if value is None or isinstance(value, str):
            return value
        if isinstance(value, ExprNode):
            return ExprNode, id(self.of(value))
        if isinstance(value, dict):
            return dict, tuple((key, self._frozen(item)) for key, item in value.items())
        if isinstance(value, (list, tuple)):
            return list, tuple(self._frozen(item) for item in value)
        return type(value).__name__, repr(value)
