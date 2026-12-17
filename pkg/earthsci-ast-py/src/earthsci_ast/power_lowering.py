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

from .esm_types import ExprNode
from .expr_walk import map_children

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


def _build(x: Any, form: tuple[bool, int, bool], op, one) -> Any:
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


def _lower_expr(e: Any, memo: dict, fired: list[int]) -> Any:
    """``e`` with every power the pass rewrites rewritten, innermost first."""
    if not isinstance(e, ExprNode):
        return e
    hit = memo.get(id(e))
    if hit is not None and hit[0] is e:
        return hit[1]
    mapped = map_children(e, lambda c: _lower_expr(c, memo, fired))
    out = mapped
    if mapped.op == "^" and len(mapped.args) == 2:
        form = _form(mapped.args[1])
        if form is not None:
            fired[0] += 1
            out = _build(mapped.args[0], form, _typed_op, lambda: 1)
    memo[id(e)] = (e, out)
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
    if mapped.get("op") == "^" and isinstance(args, list) and len(args) == 2:
        form = _form(args[1])
        if form is not None:
            fired[0] += 1
            return _build(
                args[0],
                form,
                lambda name, a: {"op": name, "args": [copy.deepcopy(x) for x in a]},
                lambda: 1,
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

    # The contributions are the right-hand side's terms: rewritten alike, and
    # not counted twice.
    uncounted = [0]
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
            if isinstance(var.update, (dict, list)):
                var.update = _lower_json(var.update, fired)
            for side in ("lb", "ub"):
                bound = getattr(var, side)
                if isinstance(bound, ExprNode):
                    setattr(var, side, f(bound))
    flat.template_registry = {
        name: _lower_json(body, fired) for name, body in flat.template_registry.items()
    }
    return fired[0]
