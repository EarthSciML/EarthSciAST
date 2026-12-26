"""The power-lowering document pass (esm-libraries-spec §2.5.14, "Power lowering").

A ``^`` node whose exponent is a numeric literal ``c`` with ``2c`` an integer
and ``1 <= |2c| <= 8`` (``c`` one of ±1/2, ±1, ±3/2, …, ±4) is replaced by
multiplications, a division, a square root and an absolute value, in one fixed
form per exponent. Every operation of the form is correctly rounded and an
n-ary ``*`` is the left fold of its operands (esm-spec §4.2), so every backend
of every binding computes the same bits for the rewritten tree.

With ``m = |c|``, ``n = floor(m)``, ``r = x`` when ``c > 0`` and ``r = 1/x``
when ``c < 0``, and ``P`` the product of ``n`` copies of ``r`` (``r`` itself when
``n = 1``)::

    integer c        P
    c = n + 1/2      abs(P * sqrt(x)), or abs(sqrt(x)) when n = 0
    c = -(n + 1/2)   abs(P / sqrt(x)), or abs(1 / sqrt(x)) when n = 0

The pass runs on the flattened system a build evaluates
(:func:`lower_flattened`); :func:`lower_powers` is the same rewrite over a
document's JSON, which the conformance corpus
(``tests/conformance/power_lowering/``) pins.
"""

from __future__ import annotations

import copy
import math
from dataclasses import replace
from typing import Any

from .esm_types import NODE_ANNOTATION_KEYS, ExprNode, ParameterUpdate
from .expr_walk import any_child, map_children

__all__ = ["lower_powers", "lowers_exponent", "lower_flattened"]

# The largest ``|2c|`` the pass rewrites: ``|c| <= 4``.
_MAX_TWICE = 8.0


def _form(c: Any) -> tuple[bool, int, bool] | None:
    """``(reciprocal, n, half)`` for ``x ^ c``, or None when the pass leaves it."""
    if isinstance(c, bool) or not isinstance(c, (int, float)):
        return None
    twice = 2.0 * float(c)
    if not math.isfinite(twice) or twice != math.trunc(twice) or twice == 0.0:
        return None
    if abs(twice) > _MAX_TWICE:
        return None
    m = abs(float(c))
    return (c < 0, int(math.trunc(m)), m != math.trunc(m))


def lowers_exponent(c: float) -> bool:
    """Whether the pass rewrites a power whose exponent is the literal ``c``."""
    return _form(c) is not None


def _is_const_array(x: Any) -> bool:
    if isinstance(x, ExprNode):
        return x.op == "const" and isinstance(x.value, (list, tuple))
    return isinstance(x, dict) and x.get("op") == "const" and isinstance(x.get("value"), list)


def _build(x: Any, form: tuple[bool, int, bool], op, one, const_one) -> Any:
    if form == (False, 1, False) and _is_const_array(x):
        # Canonicalization retains the const node as a product operand.
        return op("*", [x, const_one()])
    reciprocal, n, half = form
    r = op("/", [one(), x]) if reciprocal else x
    integer_part = None if n == 0 else r if n == 1 else op("*", [r] * n)
    if not half:
        return integer_part
    root = op("sqrt", [x])
    if integer_part is None:
        joined = op("/", [one(), root]) if reciprocal else root
    else:
        joined = op("/" if reciprocal else "*", [integer_part, root])
    return op("abs", [joined])


def _typed_op(name: str, args: list) -> ExprNode:
    return ExprNode(op=name, args=list(args))


def _repeats_base(form: tuple[bool, int, bool]) -> bool:
    _, n, half = form
    return n > 1 or (half and n > 0)


def _has_id(e: Any, seen: set[int]) -> bool:
    if not isinstance(e, ExprNode) or id(e) in seen:
        return False
    seen.add(id(e))
    return e.id is not None or any_child(e, lambda child: _has_id(child, seen))


def _json_has_id(v: Any) -> bool:
    if isinstance(v, dict):
        return ("op" in v and "id" in v) or any(_json_has_id(x) for x in v.values())
    return isinstance(v, list) and any(_json_has_id(x) for x in v)


def _lower_expr(e: Any, memo: dict, fired: list[int]) -> Any:
    """``e`` with every power the pass rewrites rewritten, innermost first. A
    node object that occurs again is rewritten once and its powers are counted
    at every occurrence, so the count does not depend on what is shared."""
    if not isinstance(e, ExprNode):
        return e
    hit = memo.get(id(e))
    if hit is not None and hit[0] is e:
        fired[0] += hit[2]
        return hit[1]
    before = fired[0]
    mapped = map_children(e, lambda c: _lower_expr(c, memo, fired))
    out = mapped
    if (
        mapped.op == "^"
        and len(mapped.args) == 2
        and not mapped.substituted_exponent
        and mapped.id is None
        and mapped.expect_cadence is None
    ):
        base, exponent = mapped.args
        form = _form(exponent)
        if form is not None and (not _repeats_base(form) or not _has_id(e.args[0], set())):
            fired[0] += 1
            share = _repeats_base(form) and isinstance(base, ExprNode)
            if share:
                base = replace(base, shared_operand=True)
            out = _build(base, form, _typed_op, lambda: 1, lambda: ExprNode(op="const", value=1))
            if share:
                out.share_operands = True
            if mapped.template_origin is not None:
                if not isinstance(out, ExprNode):
                    out = _typed_op("+", [out])
                out = replace(
                    out,
                    template_origin=mapped.template_origin,
                    template_call=mapped.template_call,
                    template_dead_shapes=mapped.template_dead_shapes,
                )
    memo[id(e)] = (e, out, fired[0] - before)
    return out


def lower_powers(doc: Any) -> tuple[Any, int]:
    """The pass over a document's JSON: every ``^`` node of ``doc``, wherever it
    sits, whose exponent is a literal the pass rewrites, replaced by its
    rewritten form, innermost first. Returns the rewritten document and how many
    powers were rewritten. ``doc`` is not changed."""
    fired = [0]
    return _lower_json(doc, fired), fired[0]


def _lower_json(v: Any, fired: list[int]) -> Any:
    if isinstance(v, list):
        return [_lower_json(x, fired) for x in v]
    if not isinstance(v, dict):
        return v
    mapped = {k: _lower_json(x, fired) for k, x in v.items()}
    args = mapped.get("args")
    if (
        mapped.get("op") == "^"
        and isinstance(args, list)
        and len(args) == 2
        and NODE_ANNOTATION_KEYS.isdisjoint(mapped)
    ):
        form = _form(args[1])
        if form is not None and (not _repeats_base(form) or not _json_has_id(v["args"][0])):
            fired[0] += 1
            return _build(
                args[0],
                form,
                lambda name, a: {"op": name, "args": [copy.deepcopy(x) for x in a]},
                lambda: 1,
                lambda: {"op": "const", "args": [], "value": 1},
            )
    return mapped


def lower_flattened(flat: Any) -> int:
    """Rewrite every expression of the flattened system ``flat`` in place, and
    the body of every operator definition of its template registry. Returns how
    many powers were rewritten."""
    memo: dict = {}
    fired = [0]

    def f(e: Any) -> Any:
        return _lower_expr(e, memo, fired)

    # Rewritten alike, and not counted twice: an equation's contributions, which
    # are its right-hand side's terms, and the conversion of a data-fed
    # parameter, which its loader field also holds.
    uncounted = [0]
    of_fields = {id(field.unit_conversion) for field in flat.loader_fields}

    def conversion(e: Any) -> Any:
        return _lower_expr(e, memo, uncounted if id(e) in of_fields else fired)

    def update(rule: Any) -> Any:
        if isinstance(rule, ParameterUpdate):
            binding = rule.from_source
            return replace(
                rule,
                when=f(rule.when),
                expression=f(rule.expression),
                from_source=(
                    replace(binding, unit_conversion=conversion(binding.unit_conversion))
                    if binding is not None
                    else None
                ),
            )
        return _lower_json(rule, fired) if isinstance(rule, dict) else rule

    for field in flat.loader_fields:
        field.unit_conversion = f(field.unit_conversion)

    for eq in list(flat.equations) + list(flat.initialization_equations):
        eq.lhs = f(eq.lhs)
        eq.rhs = f(eq.rhs)
        eq.contributions = [
            replace(c, expr=_lower_expr(c.expr, memo, uncounted)) for c in eq.contributions
        ]
    flat.field_ics = [(name, f(rhs)) for name, rhs in flat.field_ics]
    flat.guesses = {k: f(g) for k, g in flat.guesses.items()}
    for ev in flat.continuous_events:
        ev.conditions = [f(c) for c in ev.conditions]
        for a in list(ev.affects) + list(ev.affect_neg or []):
            a.rhs = f(a.rhs)
    for ev in flat.discrete_events:
        if ev.trigger.type == "condition":
            ev.trigger.value = f(ev.trigger.value)
        for a in ev.affects:
            a.rhs = f(a.rhs)
    seen: set[int] = set()
    for table in (
        flat.state_variables,
        flat.parameters,
        flat.observed_variables,
        flat.algebraic_variables,
        flat.brownian_parameters,
        flat.discrete_parameters,
    ):
        for var in table.values():
            if id(var) in seen:
                continue
            seen.add(id(var))
            if isinstance(var.update, list):
                var.update = [update(rule) for rule in var.update]
            else:
                var.update = update(var.update)
            for side in ("lb", "ub"):
                bound = getattr(var, side)
                if isinstance(bound, ExprNode):
                    setattr(var, side, f(bound))
    flat.template_registry = {
        name: _lower_json(body, fired) for name, body in flat.template_registry.items()
    }
    return fired[0]
