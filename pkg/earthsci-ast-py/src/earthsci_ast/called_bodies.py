"""What the body of a called definition does with the call (esm-spec §9.6.3
constraint 5): the three uses that are refused.

"Captured names". A name a body spells that is neither a parameter nor a loop
symbol the body binds is read in the component where the call stands. When that
component declares it, and a node around the call binds it as a loop symbol, the
expansion would read the loop index where the body names the variable. Such a
document is refused with ``operator_free_name_captured``. A free name that is
not declared is the loop index of the caller, which a body may read.

"Captured arguments". The reverse: a call passes a variable of its component for
a parameter that the body reads inside a loop of that name, so the expansion
would read the loop index where the call names the variable. Such a document is
refused with ``operator_argument_captured``. A name that a loop around the call
binds is that loop's index, which a call may pass.

"Calls in scalar fields". A parameter fills a scalar field when the body spells
it there, or passes it on to a parameter that does. A call or any other
expression node bound to it is refused with ``operator_field_bound_to_call``: the
field takes a literal, and a node is none, whatever its value.
"""

from __future__ import annotations

from collections.abc import Collection
from typing import Any

from .captured_arguments import CapturedArguments
from .error_handling import (
    OPERATOR_ARGUMENT_CAPTURED,
    OPERATOR_FIELD_BOUND_TO_CALL,
    OPERATOR_FREE_NAME_CAPTURED,
)
from .json_walk import APPLY_OP, ExpressionTemplateError, _is_array, _is_object
from .lower_expression_templates import (
    _bound_children,
    _BodyView,
    _Lowering,
    _match,
    _only_op_args,
    _rewrite_to_fixpoint,
    _rule_reference,
    _tpl_free_leaves,
)
from .template_instances import _is_apply, _structural_params

#: The loop and the name it captures. The loop is ``None`` when it has that
#: name, else the parameter of the definition that gives the loop its name.
_Capture = tuple[str | None, str]


class _Reads:
    """What the calls in a tree read: ``free`` — each name some body spells that
    no loop of the tree binds, with the definition whose body it is;
    ``captured`` — each such name a loop of the tree does bind; ``fields`` — the
    parameters of the body the tree is that fill a scalar field; ``calls`` — the
    references of the tree, each with the loop symbols around it."""

    __slots__ = ("free", "captured", "fields", "calls")

    def __init__(self) -> None:
        self.free: dict[str, str] = {}
        self.captured: dict[_Capture, str] = {}
        self.fields: set[str] = set()
        self.calls: list[tuple[dict, frozenset[str]]] = []


def _possible_leaf(node: dict, lowering: _Lowering, view: _BodyView | None, bound: frozenset[str]):
    """Before instantiation, any matching definition might win. Follow a
    parameter body through its captured operand, but never inline a reference."""
    if _is_apply(node):
        return node
    calls = lowering.call_rules.get(node.get("op"), ()) if _only_op_args(node) else ()
    for rule in (*calls, *lowering.match_rules):
        if _is_object(rule.body) or _is_array(rule.body):
            continue
        bindings = _match(rule.pattern, node, rule.params, view, bound, set())
        if bindings is None:
            continue
        value = _rule_reference(rule, bindings)
        if _is_object(value):
            value = _possible_leaf(value, lowering, view, bound)
        if not _is_object(value):
            return value
    return node


class CalledBodies:
    """Checks the calls that ``definitions``, the registry of the component
    ``owner``, resolve. What a definition's body reads is computed once."""

    def __init__(
        self,
        definitions: dict[str, Any],
        owner: str,
        lowering: _Lowering | None = None,
        *,
        fields_only: bool = False,
    ) -> None:
        self._fields_only = fields_only
        self._definitions = definitions
        self._owner = owner
        self._bodies: dict[str, _Reads] = {}
        self._arguments = CapturedArguments(definitions)
        self._lowering = lowering

    def check_definitions(self) -> None:
        """Refuse an expression node in the body of any definition, called or
        not, that is bound to a parameter which fills a scalar field."""
        fields = CalledBodies(self._definitions, self._owner, self._lowering, fields_only=True)
        for name in self._definitions:
            fields._body(name)

    def check(self, tree: Any, declared: Collection[str], scope: str) -> None:
        """Refuse ``tree``, an expression or a field of a component that
        declares ``declared``, when a loop captures a declared name, whether the
        body or the call spells it, or when an expression node is bound to a
        parameter which fills a scalar field."""
        reads = self._scan(tree, frozenset(), scope)
        hits = sorted(
            (n, d) for (loop, n), d in reads.captured.items() if loop is None and n in declared
        )
        if hits:
            name, definition = hits[0]
            raise ExpressionTemplateError(
                OPERATOR_FREE_NAME_CAPTURED,
                f"{scope}: the body of definition '{definition}' reads the variable '{name}', and "
                f"a loop over '{name}' is around the call, so the body would read the loop index. "
                "Rename the loop, or pass the variable as a parameter "
                "(esm-spec §9.6.3 constraint 5)",
            )
        for call, bound in reads.calls:
            hit = self._arguments.find(call, bound, declared)
            if hit is not None:
                name, definition, param = hit
                raise ExpressionTemplateError(
                    OPERATOR_ARGUMENT_CAPTURED,
                    f"{scope}: the variable '{name}' is passed for the parameter '{param}' of "
                    f"definition '{definition}', whose body reads '{param}' inside a loop over "
                    f"'{name}', so the body would read the loop index. Rename the loop or the "
                    "variable (esm-spec §9.6.3 constraint 5)",
                )

    def _body(self, name: str) -> _Reads:
        reads = self._bodies.get(name)
        if reads is None:
            decl = self._definitions[name]
            params = frozenset(decl.get("params", ()))
            reads = self._scan(decl.get("body"), params, f"{self._owner}.operators.{name}")
            reads.fields |= _structural_params(decl.get("body"), params, dense_bounds=False)
            if not self._fields_only:
                for n in _tpl_free_leaves(decl.get("body")):
                    if n not in params and "." not in n:
                        reads.free[n] = name
            self._bodies[name] = reads
        return reads

    def _scan(self, tree: Any, params: frozenset[str], scope: str) -> _Reads:
        """What the references in ``tree``, a body with ``params`` or a
        component's field, read through the definitions they name."""
        out = _Reads()
        view = _BodyView(set(params), {}, {}) if params else None
        seen: set[tuple[int, frozenset[str]]] = set()

        def reference(node: dict, bound: frozenset[str]) -> None:
            if node.get("name") not in self._definitions:
                return
            out.calls.append((node, bound))
            inner = self._body(node["name"])
            bindings = node.get("bindings") or {}
            for param, given in bindings.items():
                if param not in inner.fields:
                    continue
                # An operator in an uninstantiated body may rewrite to a literal.
                if _is_object(given) and not _is_apply(given) and self._lowering is not None:
                    if self._fields_only:
                        given = _possible_leaf(given, self._lowering, view, bound)
                    else:
                        given, _ = _rewrite_to_fixpoint(given, self._lowering, scope, view)
                if _is_object(given):
                    what = (
                        f"a call of '{given.get('name')}'"
                        if _is_apply(given)
                        else f"an expression ('{given.get('op')}')"
                    )
                    raise ExpressionTemplateError(
                        OPERATOR_FIELD_BOUND_TO_CALL,
                        f"{scope}: {what} is bound to the parameter "
                        f"'{param}' of definition '{node['name']}', which fills a scalar field, "
                        "where only a literal may stand. Write the literal in its place "
                        "(esm-spec §9.6.3 constraint 5)",
                    )
                if isinstance(given, str) and given in params:
                    out.fields.add(given)
            for name, definition in inner.free.items():
                if name not in bound or name in params:
                    out.free.setdefault(name, definition)
                else:
                    out.captured.setdefault((None, name), definition)
                for loop in bound & params:
                    out.captured.setdefault((loop, name), definition)
            for (loop, name), definition in inner.captured.items():
                if loop is not None:
                    loop = bindings.get(loop)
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
