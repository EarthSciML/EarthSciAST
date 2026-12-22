"""The simplification document pass (esm-libraries-spec §2.5.14, "Simplification").

The pass rewrites expression trees by a fixed table of rules, every one of
which is exact: at every input the rewritten expression evaluates to the bits
the expression as written evaluates to, except that a NaN may come out with
another sign or payload. The rules remove double negations, move negations out
of products, quotients and comparisons (never out of a sum, where
``(-a) - b`` is ``+0`` and ``-(a + b)`` is ``-0`` at ``a = -b``), turn a sum of
a negation into a difference, drop multiplications and divisions by one and
subtractions of ``+0``, fold two literals when binary64 computes the result
without rounding, and decide an ``ifelse`` whose condition is a literal or is
repeated in a branch.

The pass runs on the flattened system a build evaluates
(:func:`simplify_flattened`), after power lowering. :func:`simplify_expressions`
is the same rewrite over a document's JSON, which the conformance corpus
(``tests/conformance/simplification/``) pins.
"""

from __future__ import annotations

from dataclasses import fields, replace
from fractions import Fraction
from typing import Any, Callable

import numpy as np

from .esm_types import EXPR_CHILD_SPEC, ExprNode, ParameterUpdate
from .expr_walk import iter_children
from .flatten import Contribution, _authoritative_contributions, _equation_from
from .op_registry import resolve_alias, scalar_fn_names

__all__ = ["simplify_expressions", "simplify_flattened"]

_COMPARISONS = {"==": "==", "!=": "!=", "<": ">", "<=": ">=", ">": "<", ">=": "<="}
# The operators an expression's value path runs through, and that a
# fault-free condition may hold (with the nullary ``true``/``false``).
_ELEMENTWISE = frozenset(scalar_fn_names() | {"ifelse"})
_FAULT_FREE = _ELEMENTWISE | {"true", "false"}


def _is_literal(x: Any) -> bool:
    return isinstance(x, (int, float)) and not isinstance(x, bool)


def _neg_zero(x: float) -> bool:
    return x == 0 and np.signbit(float(x))


def _binary32(x: float) -> bool:
    with np.errstate(over="ignore"):
        return float(np.float32(x)) == float(x)


def _exact_fold(op: str, a: Any, b: Any) -> Any:
    """The exact fold of literals ``a`` and ``b`` under ``op``, or None."""
    fa, fb = float(a), float(b)
    if not (np.isfinite(fa) and np.isfinite(fb) and _binary32(fa) and _binary32(fb)):
        return None
    if op == "/" and fb == 0:
        return None
    with np.errstate(all="ignore"):
        r = {"+": fa + fb, "-": fa - fb, "*": fa * fb, "/": fa / fb if fb else 0.0}[op]
    if not np.isfinite(r) or _neg_zero(r):
        return None
    qa, qb = Fraction(fa), Fraction(fb)
    exact = {"+": qa + qb, "-": qa - qb, "*": qa * qb, "/": qa / qb if fb else None}[op]
    if exact != Fraction(r):
        return None
    if isinstance(a, int) and isinstance(b, int) and op != "/":
        return int(r)
    return r


class _Tree:
    """How the rules read and build nodes of one representation."""

    def is_node(self, e: Any) -> bool: ...
    def op(self, e: Any) -> str: ...
    def args(self, e: Any) -> list: ...
    def plain(self, e: Any) -> bool: ...
    def make(self, op: str, args: list) -> Any: ...
    def has_id(self, e: Any) -> bool: ...
    def equal(self, a: Any, b: Any) -> bool: ...
    def map_operands(self, e: Any, fn: Callable[[Any, bool], Any]) -> Any:
        """``e`` with ``fn(child, through_args)`` applied to every child."""


def _literal_equal(a: Any, b: Any) -> bool:
    if _is_literal(a) and _is_literal(b):
        return a == b
    return False


class _JsonTree(_Tree):
    def is_node(self, e):
        return isinstance(e, dict) and "op" in e

    def op(self, e):
        return e["op"]

    def args(self, e):
        return e.get("args", [])

    def plain(self, e):
        return (
            isinstance(e, dict) and set(e) <= {"op", "args"} and isinstance(e.get("args", []), list)
        )

    def make(self, op, args):
        return {"op": op, "args": list(args)}

    def has_id(self, e):
        if isinstance(e, dict):
            return ("op" in e and "id" in e) or any(self.has_id(x) for x in e.values())
        return isinstance(e, list) and any(self.has_id(x) for x in e)

    def equal(self, a, b):
        if _is_literal(a) or _is_literal(b):
            return _literal_equal(a, b)
        if isinstance(a, dict) and isinstance(b, dict):
            return a.keys() == b.keys() and all(self.equal(a[k], b[k]) for k in a)
        if isinstance(a, list) and isinstance(b, list):
            return len(a) == len(b) and all(self.equal(x, y) for x, y in zip(a, b))
        return type(a) is type(b) and a == b

    def map_operands(self, e, fn):
        return {
            k: (
                [fn(x, True) for x in v]
                if k == "args" and isinstance(v, list)
                else _map_json(v, lambda x: fn(x, False))
            )
            for k, v in e.items()
        }


def _map_json(v: Any, fn: Callable[[Any], Any]) -> Any:
    """``fn`` applied to every outermost expression node inside ``v``."""
    if isinstance(v, dict):
        if "op" in v:
            return fn(v)
        return {k: _map_json(x, fn) for k, x in v.items()}
    if isinstance(v, list):
        return [_map_json(x, fn) for x in v]
    return v


_NODE_FIELDS = tuple(f.name for f in fields(ExprNode) if f.name not in ("op", "args"))


class _TypedTree(_Tree):
    def is_node(self, e):
        return isinstance(e, ExprNode)

    def op(self, e):
        return resolve_alias(e.op)

    def args(self, e):
        return e.args

    def plain(self, e):
        # Load provenance and sharing markers count as fields too: a node
        # carrying one is left as it is.
        return isinstance(e, ExprNode) and all(getattr(e, n) is None for n in _NODE_FIELDS)

    def make(self, op, args):
        return ExprNode(op=op, args=list(args))

    def has_id(self, e):
        if not isinstance(e, ExprNode):
            return False
        return e.id is not None or any(self.has_id(c) for c in iter_children(e))

    def equal(self, a, b):
        if _is_literal(a) or _is_literal(b):
            return _literal_equal(a, b)
        return type(a) is type(b) and a == b

    def map_operands(self, e, fn):
        updates: dict[str, Any] = {}
        for name, kind in EXPR_CHILD_SPEC:
            child = getattr(e, name)
            if child is None:
                continue
            if kind == "expr":
                updates[name] = fn(child, False)
            elif kind == "expr_list":
                updates[name] = [fn(c, name == "args") for c in child]
        if all(
            updates[k] is getattr(e, k)
            if not isinstance(updates[k], list)
            else all(x is y for x, y in zip(updates[k], getattr(e, k)))
            for k in updates
        ):
            return e
        return replace(e, **updates)


class _Simplifier:
    def __init__(self, tree: _Tree):
        self.t = tree
        self.fired = 0
        self.memo: dict[tuple[int, bool], tuple[Any, Any]] = {}

    # ---- the walk ----
    def walk(self, e: Any, value_path: bool) -> Any:
        t = self.t
        if not t.is_node(e):
            return e
        hit = self.memo.get((id(e), value_path))
        if hit is not None and hit[0] is e:
            return hit[1]
        elementwise = t.op(e) in _ELEMENTWISE
        mapped = t.map_operands(
            e, lambda c, through_args: self.walk(c, value_path and elementwise and through_args)
        )
        out = self.at(mapped, value_path)
        self.memo[(id(e), value_path)] = (e, out)
        return out

    def at(self, e: Any, value_path: bool) -> Any:
        """The rules at ``e``, whose operands are simplified, until none applies."""
        t = self.t
        while t.plain(e):
            r = self.rule(e, value_path)
            if r is None:
                break
            self.fired += 1
            e = r
        return e

    def node(self, op: str, args: list, value_path: bool) -> Any:
        """A node a rule builds, simplified."""
        return self.at(self.t.make(op, args), value_path)

    def neg(self, x: Any, value_path: bool) -> Any:
        return self.node("-", [x], value_path)

    def is_neg(self, e: Any) -> bool:
        t = self.t
        return t.plain(e) and t.op(e) == "-" and len(t.args(e)) == 1

    def operand(self, e: Any) -> Any:
        return self.t.args(e)[0]

    # ---- the rules, in table order ----
    def rule(self, e: Any, vp: bool) -> Any:
        t = self.t
        op, a = t.op(e), t.args(e)
        if op == "-" and len(a) == 1:
            return self.negation(a[0])
        if op in ("+", "-") and len(a) >= 2:
            return self.sum(op, a, vp)
        if op in ("+", "*") and len(a) == 1:
            return a[0]
        if op == "*" and len(a) >= 2:
            return self.product(a, vp)
        if op == "/" and len(a) == 2:
            return self.quotient(a, vp)
        if op in _COMPARISONS and len(a) == 2:
            return self.comparison(op, a, vp)
        if op == "abs" and len(a) == 1 and self.is_neg(a[0]):
            return t.make("abs", [self.operand(a[0])])
        if op == "ifelse" and len(a) == 3:
            return self.ifelse(a, vp)
        return None

    def negation(self, x: Any) -> Any:
        if self.is_neg(x):  # rule 1
            return self.operand(x)
        if _is_literal(x) and x != 0:
            return -x
        return None

    def sum(self, op: str, a: list, vp: bool) -> Any:  # rule 2
        terms = [(1, a[0])] + [(1 if op == "+" else -1, x) for x in a[1:]]

        def rewrite(absorb: bool) -> tuple[list[tuple[int, Any]], int]:
            """The terms written back, and how many negation nodes they lost."""
            ts = [terms[0]]
            absorbed = 0
            for s, x in terms[1:]:
                if absorb and self.is_neg(x):
                    s, x = -s, self.operand(x)
                    absorbed += 1
                if _is_literal(x) and x == 0 and (s < 0) != _neg_zero(x):
                    continue  # x - (+0), x + (-0)
                ts.append((s, x))
            while len(ts) >= 2 and _is_literal(ts[0][1]) and _is_literal(ts[1][1]):
                folded = _exact_fold("+" if ts[1][0] > 0 else "-", ts[0][1], ts[1][1])
                if folded is None:
                    break
                ts = [(1, folded)] + ts[2:]
            if absorb and len(ts) >= 2 and self.is_neg(ts[0][1]) and ts[1][0] > 0:
                # (-y) + b is b - y: IEEE addition is commutative.
                ts = [ts[1], (-1, self.operand(ts[0][1]))] + ts[2:]
                absorbed += 1
            return ts, absorbed

        def runs(ts: list[tuple[int, Any]]) -> int:
            """The operator nodes of the chain: one per run of equal signs."""
            return sum(1 for i in range(1, len(ts)) if i == 1 or ts[i][0] != ts[i - 1][0])

        def same(ts: list[tuple[int, Any]]) -> bool:
            if len(ts) != len(terms):
                return False
            return all(s == s0 and x is x0 for (s, x), (s0, x0) in zip(ts, terms))

        ts, absorbed = rewrite(True)
        if same(ts) or runs(ts) > 1 + absorbed:
            ts, _ = rewrite(False)
            if same(ts):
                return None
        return self.chain(ts, vp)

    def chain(self, ts: list[tuple[int, Any]], vp: bool) -> Any:
        # The first term's sign is always `+`: a negation there is kept as a
        # node unless it changed places with a positive second term.
        acc = ts[0][1]
        i = 1
        while i < len(ts):
            j = i
            while j < len(ts) and ts[j][0] == ts[i][0]:
                j += 1
            acc = self.node("+" if ts[i][0] > 0 else "-", [acc] + [x for _, x in ts[i:j]], vp)
            i = j
        return acc

    def product(self, a: list, vp: bool) -> Any:  # rule 4
        out: list = []
        negs = 0
        for x in a:
            if self.is_neg(x):
                negs += 1
                x = self.operand(x)
            if _is_literal(x) and x in (1, -1):
                negs += 1 if x == -1 else 0
                continue
            out.append(x)
        while len(out) >= 2 and _is_literal(out[0]) and _is_literal(out[1]):
            folded = _exact_fold("*", out[0], out[1])
            if folded is None:
                break
            out = [folded] + out[2:]
        if negs == 0 and len(out) == len(a) and all(x is y for x, y in zip(out, a)):
            return None
        r = 1 if not out else out[0] if len(out) == 1 else self.node("*", out, vp)
        return self.neg(r, vp) if negs % 2 else r

    def quotient(self, a: list, vp: bool) -> Any:  # rule 5
        x, y = a
        negs = 0
        if self.is_neg(x):
            x, negs = self.operand(x), negs + 1
        if self.is_neg(y):
            y, negs = self.operand(y), negs + 1
        if _is_literal(y) and y == 1:
            r = x
        elif _is_literal(x) and _is_literal(y) and _exact_fold("/", x, y) is not None:
            r = _exact_fold("/", x, y)
        elif negs == 0:
            return None
        else:
            r = self.node("/", [x, y], vp)
        return self.neg(r, vp) if negs % 2 else r

    def comparison(self, op: str, a: list, vp: bool) -> Any:  # rule 6
        x, y = a
        mirror = _COMPARISONS[op]
        if self.is_neg(x) and self.is_neg(y):
            return self.t.make(mirror, [self.operand(x), self.operand(y)])
        if self.is_neg(x) and _is_literal(y):
            return self.t.make(mirror, [self.operand(x), -y if y != 0 else y])
        if _is_literal(x) and self.is_neg(y):
            return self.t.make(mirror, [-x if x != 0 else x, self.operand(y)])
        return None

    def truth(self, c: Any) -> bool | None:
        t = self.t
        if _is_literal(c):
            return c != 0
        if not t.plain(c):
            return None
        op, a = t.op(c), t.args(c)
        if op in ("true", "false") and not a:
            return op == "true"
        if op in _COMPARISONS and len(a) == 2 and all(_is_literal(x) for x in a):
            x, y = float(a[0]), float(a[1])
            return {
                "==": x == y,
                "!=": x != y,
                "<": x < y,
                "<=": x <= y,
                ">": x > y,
                ">=": x >= y,
            }[op]
        return None

    def fault_free(self, e: Any) -> bool:
        t = self.t
        if not t.is_node(e):
            return True
        return t.plain(e) and t.op(e) in _FAULT_FREE and all(self.fault_free(x) for x in t.args(e))

    def ifelse(self, a: list, vp: bool) -> Any:
        t = self.t
        c, x, y = a
        if t.plain(c) and t.op(c) == "not" and len(t.args(c)) == 1:  # rule 8
            return t.make("ifelse", [t.args(c)[0], y, x])
        if not vp:
            truth = self.truth(c)  # rule 9
            if truth is not None and not t.has_id(y if truth else x):
                return x if truth else y
            for k, keep in ((1, 1), (2, 2)):  # rule 10
                b = a[k]
                if (
                    t.plain(b)
                    and t.op(b) == "ifelse"
                    and len(t.args(b)) == 3
                    and t.equal(t.args(b)[0], c)
                    and not t.has_id(t.args(b)[0])
                    and not t.has_id(t.args(b)[3 - keep])
                ):
                    out = list(a)
                    out[k] = t.args(b)[keep]
                    return t.make("ifelse", out)
            if t.equal(x, y) and self.fault_free(c) and not t.has_id(c) and not t.has_id(y):
                return x  # rule 11
        if self.is_neg(x) and self.is_neg(y):  # rule 12
            return self.neg(self.node("ifelse", [c, self.operand(x), self.operand(y)], vp), vp)
        return None


def simplify_expressions(doc: Any) -> tuple[Any, int]:
    """The pass over a document's JSON (esm-libraries-spec §2.5.14,
    "Simplification"): every expression of ``doc``, wherever it sits, the
    bodies of operator definitions included, rewritten by the pass's rules,
    except the ``match`` pattern of an expression template. Returns the
    rewritten document and how many times a rule applied. ``doc`` is not
    changed; a document with nothing to rewrite comes back equal to it."""
    s = _Simplifier(_JsonTree())
    return _simplify_json(doc, s), s.fired


def _simplify_json(v: Any, s: _Simplifier) -> Any:
    if isinstance(v, list):
        return [_simplify_json(x, s) for x in v]
    if not isinstance(v, dict):
        return v
    if "op" in v:
        return s.walk(v, True)
    return {k: (x if k == "match" else _simplify_json(x, s)) for k, x in v.items()}


def simplify_flattened(flat: Any) -> int:
    """Rewrite every expression of the flattened system ``flat`` in place, and
    the body of every operator definition of its template registry. An
    equation's contributions are rewritten one by one and its right-hand side
    rebuilt from them, so no rule acts across a contribution boundary.
    Returns how many times a rule applied."""
    s = _Simplifier(_TypedTree())

    def f(e: Any) -> Any:
        return s.walk(e, True)

    def update(rule: Any) -> Any:
        if isinstance(rule, ParameterUpdate):
            binding = rule.from_source
            return replace(
                rule,
                when=f(rule.when),
                expression=f(rule.expression),
                from_source=(
                    replace(binding, unit_conversion=f(binding.unit_conversion))
                    if binding is not None
                    else None
                ),
            )
        return _simplify_json(rule, s) if isinstance(rule, dict) else rule

    for field in flat.loader_fields:
        field.unit_conversion = f(field.unit_conversion)

    def equation(eq: Any) -> Any:
        contributions = _authoritative_contributions(eq)
        return _equation_from(
            eq, [Contribution(f(c.expr), c.origins) for c in contributions], lhs=f(eq.lhs)
        )

    flat.equations = [equation(eq) for eq in flat.equations]
    flat.initialization_equations = [equation(eq) for eq in flat.initialization_equations]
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
        name: _simplify_json(body, s) for name, body in flat.template_registry.items()
    }
    return s.fired
