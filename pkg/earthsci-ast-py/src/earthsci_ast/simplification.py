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

from .canonicalize import _DOCUMENT_FREE_KEYS, _DOCUMENT_MAP_KEYS
from .esm_types import EXPR_CHILD_SPEC, ExprNode, ParameterUpdate
from .expr_walk import iter_children
from .flatten import Contribution, _authoritative_contributions, _equation_from
from .json_walk import iter_child_values
from .lower_expression_templates import _definition_defines, _is_core_op, _is_reference_only
from .op_registry import resolve_alias, scalar_fn_names

__all__ = ["simplify_expressions", "simplify_flattened"]

_COMPARISONS = {"==": "==", "!=": "!=", "<": ">", "<=": ">=", ">": "<", ">=": "<="}
# A scalar FAQ position extends through elementwise operands. A fault-free
# condition can also contain the nullary true and false operators.
_ELEMENTWISE = frozenset(scalar_fn_names() | {"ifelse"})
_FAULT_FREE = _ELEMENTWISE | {"true", "false"}
# The rounding operators whose quotient operand an integer subscript reads as
# one rounded division: `floor(a / b)` is `fld(a, b)`, while a bare quotient in
# a subscript must be exact.
_ROUNDING = frozenset({"floor", "ceil"})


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
    def has_id(self, e: Any, recurse: Callable[[Any], bool]) -> bool: ...
    def equal(self, a: Any, b: Any) -> bool: ...
    def map_operands(self, e: Any, fn: Callable[[Any, str, int], Any]) -> Any:
        """``e`` with ``fn(child, field, position)`` applied to every child."""

    def shares_operands(self, e: Any) -> bool:
        """Whether ``e`` is a form power lowering wrote, which repeats an operand."""
        return False

    def is_shared_operand(self, e: Any) -> bool:
        """Whether ``e`` is the operand such a form repeats."""
        return False

    def binds(self, e: Any) -> frozenset[str]:
        """The names node ``e`` binds for its subtree: a ``faq`` or
        ``makearray`` loop symbol (``output_idx``, a ``ranges`` key) and an
        ``integral``'s integration variable."""
        if isinstance(e, dict):
            output_idx, ranges, var = e.get("output_idx"), e.get("ranges"), e.get("var")
        else:
            output_idx, ranges, var = e.output_idx, e.ranges, getattr(e, "var", None)
        names = [*(output_idx or []), *(ranges or {}), var if self.op(e) == "integral" else None]
        return frozenset(n for n in names if isinstance(n, str))


def _literal_equal(a: Any, b: Any) -> bool:
    if _is_literal(a) and _is_literal(b):
        return a == b and not (a == 0 and _neg_zero(a) != _neg_zero(b))
    return False


class _JsonTree(_Tree):
    def is_node(self, e):
        return isinstance(e, dict) and isinstance(e.get("op"), str)

    def op(self, e):
        return e["op"]

    def args(self, e):
        return e.get("args", [])

    def plain(self, e):
        return self.is_node(e) and set(e) <= {"op", "args"} and isinstance(e.get("args", []), list)

    def make(self, op, args):
        return {"op": op, "args": list(args)}

    def has_id(self, e, recurse):
        if isinstance(e, dict):
            return ("op" in e and "id" in e) or any(recurse(x) for x in e.values())
        return isinstance(e, list) and any(recurse(x) for x in e)

    def equal(self, a, b):
        if _is_literal(a) or _is_literal(b):
            return _literal_equal(a, b)
        if isinstance(a, dict) and isinstance(b, dict):
            return a.keys() == b.keys() and all(self.equal(a[k], b[k]) for k in a)
        if isinstance(a, list) and isinstance(b, list):
            return len(a) == len(b) and all(self.equal(x, y) for x, y in zip(a, b))
        return type(a) is type(b) and a == b

    def map_operands(self, e, fn):
        out = dict(e)
        for k, kind in EXPR_CHILD_SPEC:
            v = e.get(k)
            if v is None:
                continue
            if kind == "expr":
                out[k] = fn(v, k, 0)
            elif kind == "expr_list":
                out[k] = [fn(x, k, i) for i, x in enumerate(v)]
        if isinstance(e.get("bindings"), dict):
            out["bindings"] = {k: fn(v, "bindings", 0) for k, v in e["bindings"].items()}
        return out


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

    def shares_operands(self, e):
        return bool(e.share_operands)

    def is_shared_operand(self, e):
        return bool(e.shared_operand)

    def make(self, op, args):
        return ExprNode(op=op, args=list(args))

    def has_id(self, e, recurse):
        if not isinstance(e, ExprNode):
            return False
        return e.id is not None or any(recurse(c) for c in iter_children(e))

    def equal(self, a, b, matched: set[tuple[int, int]] | None = None):
        if a is b:
            return True
        if _is_literal(a) or _is_literal(b):
            return _literal_equal(a, b)
        if isinstance(a, ExprNode) and isinstance(b, ExprNode):
            # Power lowering can reuse a node at several positions. Compare
            # each pair once while the two input trees keep the nodes alive.
            if matched is None:
                matched = set()
            pair = (id(a), id(b))
            if pair not in matched:
                for f in fields(a):
                    if not self.equal(getattr(a, f.name), getattr(b, f.name), matched):
                        return False
                matched.add(pair)
            return True
        if isinstance(a, dict) and isinstance(b, dict):
            return a.keys() == b.keys() and all(self.equal(a[k], b[k], matched) for k in a)
        if isinstance(a, (tuple, list)) and type(a) is type(b):
            return len(a) == len(b) and all(self.equal(x, y, matched) for x, y in zip(a, b))
        return type(a) is type(b) and a == b

    def map_operands(self, e, fn):
        updates: dict[str, Any] = {}
        for name, kind in EXPR_CHILD_SPEC:
            child = getattr(e, name)
            if child is None:
                continue
            if kind == "expr":
                updates[name] = fn(child, name, 0)
            elif kind == "expr_list":
                updates[name] = [fn(c, name, i) for i, c in enumerate(child)]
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
        # Each node already simplified in one position: the node, what it became
        # and how many times a rule applied in it.
        self.memo: dict[tuple, tuple[Any, Any, int]] = {}
        # Inside the form power lowering writes for one power, the nodes of that
        # form already counted; ``None`` elsewhere.
        self.form: set[int] | None = None
        self.ids: dict[int, tuple[Any, bool]] = {}
        self.faults: dict[int, tuple[Any, bool]] = {}
        # The loop symbols and integration variables enclosing nodes bind
        # around the node being simplified: each is one number.
        self.scope: frozenset[str] = frozenset()
        self.scalars: dict[tuple[int, frozenset[str]], tuple[Any, bool]] = {}

    # ---- the walk ----
    def walk(
        self, e: Any, shape_required: bool, gather_base: bool = False, rounded: bool = False
    ) -> Any:
        """``e`` simplified. A node object that occurs again is simplified once
        and counted at every occurrence, except that the operand a lowered power
        repeats counts once."""
        t = self.t
        if not t.is_node(e):
            return e
        outer_form = self.form
        counted = outer_form is not None and id(e) in outer_form
        if outer_form is not None:
            outer_form.add(id(e))
        key = (id(e), shape_required, gather_base, rounded, self.scope)
        hit = self.memo.get(key)
        if hit is not None and hit[0] is e:
            self.fired += 0 if counted else hit[2]
            return hit[1]
        before = self.fired
        if t.shares_operands(e):
            self.form = set()
        elif t.is_shared_operand(e):
            self.form = None
        op = t.op(e)
        outer = self.scope
        inner = outer | t.binds(e)

        def child(c, field, position):
            scalar = (op == "faq" and field in ("expr", "filter")) or (
                not shape_required and op in _ELEMENTWISE and field == "args"
            )
            base = (op == "index" and field == "args" and position == 0) or field == "bindings"
            rounds = op in _ROUNDING and field == "args"
            self.scope = inner
            try:
                return self.walk(c, not scalar, base, rounds)
            finally:
                self.scope = outer

        mapped = t.map_operands(e, child)
        self.form = outer_form
        out = self.at(mapped, shape_required, gather_base, rounded)
        self.memo[key] = (e, out, self.fired - before)
        return out

    def at(self, e: Any, value_path: bool, gather_base: bool = False, rounded: bool = False) -> Any:
        """The rules at ``e``, whose operands are simplified, until none applies."""
        t = self.t
        while t.plain(e):
            fired = self.fired
            r = self.rule(e, value_path)
            if r is None:
                break
            # A call or reference can also expand to a const or a bare name.
            if gather_base and (not t.is_node(r) or t.op(r) == "const" or not _is_core_op(t.op(r))):
                self.fired = fired
                break
            # `floor(a / b)` and `ceil(a / b)` round the exact quotient as one
            # operation in an integer subscript, where a bare quotient must be
            # exact. Keep the quotient or a representable integer literal, or
            # drop a divisor of literal 1.
            # Check the original operands for precision loss before accepting
            # a binary64 fold in a position that can evaluate exact integers.
            if (
                rounded
                and t.op(e) == "/"
                and not (t.is_node(r) and t.op(r) == "/")
                and not self.unit_divisor(e)
                and not self.rounded_fold(e, r)
            ):
                self.fired = fired
                break
            self.fired += 1
            e = r
        return e

    def unit_divisor(self, e: Any) -> bool:
        """A computed dividend over literal 1, which is the dividend exactly."""
        a = self.t.args(e)
        return len(a) == 2 and not _is_literal(a[0]) and _is_literal(a[1]) and a[1] == 1

    def rounded_fold(self, e: Any, r: Any) -> bool:
        return (
            _is_literal(r)
            and -(2**63) <= r < 2**63
            and int(r) == r
            and all(
                _is_literal(x) and -(2**63) <= x < 2**63 and float(x) == x for x in self.t.args(e)
            )
        )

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
            acc = ts[0][1]
            i = 1
            while i < len(ts) and _is_literal(acc) and _is_literal(ts[i][1]):
                sign, operand = ts[i]
                folded = _exact_fold("+" if sign > 0 else "-", acc, operand)
                if folded is None:
                    break
                acc = folded
                i += 1
            if i > 1:
                ts = [(1, acc)] + ts[i:]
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
        if out:
            acc = out[0]
            i = 1
            while i < len(out) and _is_literal(acc) and _is_literal(out[i]):
                folded = _exact_fold("*", acc, out[i])
                if folded is None:
                    break
                acc = folded
                i += 1
            if i > 1:
                out = [acc] + out[i:]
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
            return (c != 0) if _binary32(c) else None
        if not t.plain(c):
            return None
        op, a = t.op(c), t.args(c)
        if op in ("true", "false") and not a:
            return op == "true"
        if op in _COMPARISONS and len(a) == 2 and all(_is_literal(x) for x in a):
            x, y = float(a[0]), float(a[1])
            if not (_binary32(x) and _binary32(y)):
                return None
            return {
                "==": x == y,
                "!=": x != y,
                "<": x < y,
                "<=": x <= y,
                ">": x > y,
                ">=": x >= y,
            }[op]
        return None

    def has_id(self, e: Any) -> bool:
        if not self.t.is_node(e):
            return self.t.has_id(e, self.has_id)
        hit = self.ids.get(id(e))
        if hit is not None:
            return hit[1]
        result = self.t.has_id(e, self.has_id)
        self.ids[id(e)] = (e, result)
        return result

    def fault_free(self, e: Any) -> bool:
        t = self.t
        if not t.is_node(e):
            return True
        hit = self.faults.get(id(e))
        if hit is not None:
            return hit[1]
        result = (
            t.plain(e) and t.op(e) in _FAULT_FREE and all(self.fault_free(x) for x in t.args(e))
        )
        self.faults[id(e)] = (e, result)
        return result

    def scalar(self, e: Any) -> bool:
        """Whether ``e`` is one number wherever it is evaluated: a literal, a
        name an enclosing node binds as a loop symbol or integration
        variable, or an elementwise operator, ``true`` or ``false`` over such
        operands alone."""
        t = self.t
        if _is_literal(e):
            return True
        if isinstance(e, str):
            return e in self.scope
        if not t.plain(e):
            return False
        key = (id(e), self.scope)
        hit = self.scalars.get(key)
        if hit is not None and hit[0] is e:
            return hit[1]
        op, a = t.op(e), t.args(e)
        result = (op in ("true", "false") and not a) or (
            op in _ELEMENTWISE and bool(a) and all(self.scalar(x) for x in a)
        )
        self.scalars[key] = (e, result)
        return result

    def ifelse(self, a: list, vp: bool) -> Any:
        t = self.t
        c, x, y = a
        if t.plain(c) and t.op(c) == "not" and len(t.args(c)) == 1:  # rule 8
            return t.make("ifelse", [t.args(c)[0], y, x])
        # Rules 9-11 drop operands: in a scalar FAQ position, or where the
        # conditional is one number whatever it keeps.
        if not vp or (self.scalar(c) and self.scalar(x) and self.scalar(y)):
            truth = self.truth(c)  # rule 9
            if truth is not None and not self.has_id(y if truth else x):
                return x if truth else y
            for k, keep in ((1, 1), (2, 2)):  # rule 10
                b = a[k]
                if (
                    t.plain(b)
                    and t.op(b) == "ifelse"
                    and len(t.args(b)) == 3
                    and t.equal(t.args(b)[0], c)
                    and not self.has_id(t.args(b)[0])
                    and not self.has_id(t.args(b)[3 - keep])
                ):
                    out = list(a)
                    out[k] = t.args(b)[keep]
                    return t.make("ifelse", out)
            if t.equal(x, y) and self.fault_free(c) and not self.has_id(y):
                return x  # rule 11
        if self.is_neg(x) and self.is_neg(y):  # rule 12
            return self.neg(self.node("ifelse", [c, self.operand(x), self.operand(y)], vp), vp)
        return None


def simplify_expressions(doc: Any) -> tuple[Any, int]:
    """Simplify resolved document JSON or a standalone expression.

    Documents with unresolved component mounts, match rules, operator imports,
    or pending calls by name are returned unchanged to preserve load-time
    matching and substitution.
    Returns the rewritten value and rule count.
    """
    if _unresolved(doc):
        return doc, 0
    s = _Simplifier(_JsonTree())
    return _simplify_json(doc, s), s.fired


_DEFINITION_MAPS = {"operators", "expression_templates"}
_NAME_MAPS = _DOCUMENT_MAP_KEYS | _DEFINITION_MAPS


def _document_fields(v: dict, names: bool):
    for k, x in v.items():
        yield (
            k,
            x,
            not names and k in _NAME_MAPS,
            (not names and k in _DOCUMENT_FREE_KEYS),
        )


def _unresolved(doc: Any) -> bool:
    callable_names: set[str] = set()
    roots: list[Any] = []

    def scan(v: Any, names: bool = False) -> bool:
        if isinstance(v, list):
            return any(scan(x) for x in v)
        if not isinstance(v, dict):
            return False
        if not names and isinstance(v.get("op"), str):
            roots.append(v)
            return False
        for k, x, child_names, opaque in _document_fields(v, names):
            if opaque:
                continue
            if not names:
                if (k == "match" and x is not None) or (
                    k in {"operator_imports", "expression_template_imports"} and x
                ):
                    return True
                # A mount can supply definitions for load-time rewrites.
                if k in {"models", "reaction_systems", "subsystems"} and isinstance(x, dict):
                    if any(
                        isinstance(c, dict) and isinstance(c.get("ref"), str) for c in x.values()
                    ):
                        return True
                if k in _DEFINITION_MAPS and isinstance(x, dict):
                    for name, decl in x.items():
                        if isinstance(decl, dict) and not _is_reference_only(decl):
                            callable_names.add(_definition_defines(name, decl))
            if scan(x, child_names):
                return True
        return False

    if scan(doc):
        return True
    if not callable_names:
        return False
    # Rewriting operands before call resolution can change overload selection
    # or the syntactic form of an argument that is substituted into a body.
    seen = set()
    while roots:
        node = roots.pop()
        if not isinstance(node, dict) or id(node) in seen:
            continue
        seen.add(id(node))
        op = node.get("op")
        if isinstance(op, str) and op in callable_names:
            return True
        roots.extend(child for _, child in iter_child_values(node))
    return False


def _simplify_json(v: Any, s: _Simplifier, names: bool = False) -> Any:
    if isinstance(v, list):
        return [_simplify_json(x, s) for x in v]
    if not isinstance(v, dict):
        return v
    if not names and s.t.is_node(v):
        return s.walk(v, True)
    out = {}
    for k, x, child_names, opaque in _document_fields(v, names):
        if opaque or (not names and k == "match"):
            out[k] = x
        elif not names and k == "body":
            # A definition body may be substituted directly into a gather base.
            out[k] = s.walk(x, True, gather_base=True)
        else:
            out[k] = _simplify_json(x, s, child_names)
    return out


def simplify_flattened(flat: Any) -> int:
    """Rewrite every expression of the flattened system ``flat`` in place, and
    the body of every operator definition of its template registry. An
    equation's contributions are rewritten one by one and its right-hand side
    rebuilt from them, so no rule acts across a contribution boundary.
    Returns how many times a rule applied."""
    s = _Simplifier(_TypedTree())
    js = _Simplifier(_JsonTree())

    def f(e: Any) -> Any:
        return s.walk(e, True)

    # The conversion of a data-fed parameter is also held by its loader field,
    # and counts there.
    of_fields = {id(field.unit_conversion) for field in flat.loader_fields}

    def conversion(e: Any) -> Any:
        fired = s.fired
        out = f(e)
        if id(e) in of_fields:
            s.fired = fired
        return out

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
        return _simplify_json(rule, js) if isinstance(rule, dict) else rule

    for field in flat.loader_fields:
        field.unit_conversion = f(field.unit_conversion)

    def equation(eq: Any) -> Any:
        contributions = _authoritative_contributions(eq)
        lhs = f(eq.lhs)
        outer = s.scope
        if eq.lifted:
            s.scope = outer | s.t.binds(eq.rhs)
        try:
            contributions = [
                Contribution(s.walk(c.expr, not eq.lifted), c.origins) for c in contributions
            ]
        finally:
            s.scope = outer
        return _equation_from(eq, contributions, lhs=lhs)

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
        name: _simplify_json(body, js) for name, body in flat.template_registry.items()
    }
    return s.fired + js.fired
