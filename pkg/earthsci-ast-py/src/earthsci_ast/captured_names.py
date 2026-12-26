"""The free names of definition bodies that a loop around a call captures
(esm-spec §9.6.3 constraint 5, "Captured names").

A name a body spells that is neither a parameter nor a loop symbol the body
binds is read in the component where the call stands. When that component
declares it, and a node around the call binds it as a loop symbol, the
expansion would read the loop index where the body names the variable. Such a
document is refused with ``operator_free_name_captured``. A free name that is
not declared is the loop index of the caller, which a body may read.
"""

from __future__ import annotations

from collections.abc import Collection
from typing import Any

from .error_handling import OPERATOR_FREE_NAME_CAPTURED
from .json_walk import APPLY_OP, ExpressionTemplateError, _is_array, _is_object
from .lower_expression_templates import (
    _bound_children,
    _BodyView,
    _tpl_free_leaves,
)

#: The loop and the name it captures. The loop is ``None`` when it has that
#: name, else the parameter of the definition that gives the loop its name.
_Capture = tuple[str | None, str]


class _Reads:
    """What the calls in a tree read: ``free`` — each name some body spells that
    no loop of the tree binds, with the definition whose body it is;
    ``captured`` — each such name a loop of the tree does bind."""

    __slots__ = ("free", "captured")

    def __init__(self) -> None:
        self.free: dict[str, str] = {}
        self.captured: dict[_Capture, str] = {}


class CapturedNames:
    """Checks the calls that ``definitions``, one component's registry, resolve.
    What a definition's body reads is computed once."""

    def __init__(self, definitions: dict[str, Any]) -> None:
        self._definitions = definitions
        self._bodies: dict[str, _Reads] = {}

    def check(self, tree: Any, declared: Collection[str], scope: str) -> None:
        """Refuse ``tree``, an expression or a field of a component that
        declares ``declared``, when a loop captures a declared name."""
        captured = self._scan(tree, frozenset()).captured
        hits = sorted((n, d) for (loop, n), d in captured.items() if loop is None and n in declared)
        if hits:
            name, definition = hits[0]
            raise ExpressionTemplateError(
                OPERATOR_FREE_NAME_CAPTURED,
                f"{scope}: the body of definition '{definition}' reads the variable '{name}', and "
                f"a loop over '{name}' is around the call, so the body would read the loop index. "
                "Rename the loop, or pass the variable as a parameter "
                "(esm-spec §9.6.3 constraint 5)",
            )

    def _body(self, name: str) -> _Reads:
        reads = self._bodies.get(name)
        if reads is None:
            decl = self._definitions[name]
            params = frozenset(decl.get("params", ()))
            reads = self._scan(decl.get("body"), params)
            for n in _tpl_free_leaves(decl.get("body")):
                if n not in params and "." not in n:
                    reads.free[n] = name
            self._bodies[name] = reads
        return reads

    def _scan(self, tree: Any, params: frozenset[str]) -> _Reads:
        """What the references in ``tree``, a body with ``params`` or a
        component's field, read through the definitions they name."""
        out = _Reads()
        view = _BodyView(set(params), {}, {}) if params else None
        seen: set[tuple[int, frozenset[str]]] = set()

        def reference(node: dict, bound: frozenset[str]) -> None:
            if node.get("name") not in self._definitions:
                return
            inner = self._body(node["name"])
            for name, definition in inner.free.items():
                if name not in bound or name in params:
                    out.free.setdefault(name, definition)
                else:
                    out.captured.setdefault((None, name), definition)
                for loop in bound & params:
                    out.captured.setdefault((loop, name), definition)
            for (loop, name), definition in inner.captured.items():
                if loop is not None:
                    loop = (node.get("bindings") or {}).get(loop)
                    if not isinstance(loop, str) or (loop not in params and loop != name):
                        continue
                    loop = loop if loop in params else None
                out.captured.setdefault((loop, name), definition)

        def walk(x: Any, bound: frozenset[str]) -> None:
            if not (_is_array(x) or _is_object(x)) or (id(x), bound) in seen:
                return
            seen.add((id(x), bound))
            if _is_array(x):
                for v in x:
                    walk(v, bound)
                return
            if x.get("op") == APPLY_OP:
                reference(x, bound)
            for _, v, inner in _bound_children(x, bound, view):
                walk(v, inner)

        walk(tree, frozenset())
        return out
