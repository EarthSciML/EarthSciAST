"""Canonical AST form per discretization RFC §5.4.

Implements ``canonicalize(expr)`` and ``canonical_json(expr)`` such that two
ASTs are canonically equal iff their ``canonical_json`` outputs are
byte-identical.

See ``docs/rfcs/discretization.md`` §5.4.1–§5.4.7 for the normative rules.
"""

from __future__ import annotations

import math
from dataclasses import fields as dataclass_fields
from dataclasses import replace
from typing import Any

from .errors import EarthSciAstError
from .esm_types import Expr, ExprNode


class CanonicalizeError(EarthSciAstError):
    """Base class for canonicalization errors (RFC §5.4.6 / §5.4.7)."""

    code: str = ""


class NonFiniteError(CanonicalizeError):
    """``E_CANONICAL_NONFINITE`` — NaN or ±Inf encountered (§5.4.6)."""

    code = "E_CANONICAL_NONFINITE"

    def __init__(self, message: str = "E_CANONICAL_NONFINITE"):
        super().__init__(message)


class DivByZeroError(CanonicalizeError):
    """``E_CANONICAL_DIVBY_ZERO`` — ``/(0, 0)`` encountered (§5.4.7)."""

    code = "E_CANONICAL_DIVBY_ZERO"

    def __init__(self, message: str = "E_CANONICAL_DIVBY_ZERO"):
        super().__init__(message)


class UnsupportedFieldError(CanonicalizeError):
    """``E_CANONICAL_UNSUPPORTED_FIELD`` — a node carries an expression field
    outside the RFC-pinned emissible set (``op``/``args``/``wrt``/``dim``/``fn``/
    ``name``/``value``), so no faithful canonical JSON exists.

    Emitting only the pinned fields would make structurally-different nodes
    (aggregates, makearrays, …) byte-identical — the defect
    class behind the ``fn`` bc-node bug — and emitting more fields would diverge
    unilaterally from the other bindings. Every binding (Julia is reference)
    fail-closes here instead. See :func:`canonical_json`.
    """

    code = "E_CANONICAL_UNSUPPORTED_FIELD"

    def __init__(self, field: str | None = None, message: str | None = None):
        self.field = field
        if message is None:
            message = (
                "E_CANONICAL_UNSUPPORTED_FIELD"
                if field is None
                else (
                    f"node carries field '{field}' outside the canonical JSON node "
                    "encoding (op/args/wrt/dim/fn/name/value/units); emitting it would be "
                    "lossy and non-portable (RFC §5.4.6)"
                )
            )
        super().__init__(message)


def canonicalize(expr: Expr) -> Expr:
    """Canonicalize an expression tree per RFC §5.4. Input is not mutated."""
    if isinstance(expr, bool):
        # Treat booleans as integers in JSON terms — but ESM expressions
        # don't legitimately carry booleans; surface as int for safety.
        return int(expr)
    if isinstance(expr, int):
        return expr
    if isinstance(expr, float):
        if not math.isfinite(expr):
            raise NonFiniteError()
        return expr
    if isinstance(expr, str):
        return expr
    if isinstance(expr, ExprNode):
        return _canon_op(expr)
    raise TypeError(f"unknown expression type: {type(expr).__name__}")


def canonical_json(expr: Expr) -> str:
    """Emit canonical on-wire JSON (sorted keys, no whitespace, §5.4.6 numbers).

    Two-step contract (identical across bindings; Julia is reference): first
    :func:`canonicalize` (still field-preserving), then a fail-closed check that
    no node carries a non-emissible field. Emissible fields are exactly
    ``op``/``args``/``wrt``/``dim``/``fn``/``name``/``value`` — the set the
    cross-language canonical fixtures pin. A node carrying any OTHER set field
    (aggregate ``expr``/``ranges``/``semiring``, a node ``id``, …) has NO
    faithful canonical JSON here, so it
    raises :class:`UnsupportedFieldError` rather than emit ambiguous bytes.
    """
    c = canonicalize(expr)
    _assert_emissible(c)
    return _emit_json(c)


def _canon_op(node: ExprNode) -> Expr:
    new_args: list[Expr] = [canonicalize(a) for a in node.args]
    work = replace(node, args=new_args)
    if getattr(work, "units", None) is not None:
        # A `const` node's declared units take the canonical unit spelling
        # (esm-spec §4.8.2), so two spellings of one unit canonicalize alike.
        from .units import canonical_unit_spelling

        work = replace(work, units=canonical_unit_spelling(work.units))
        if work.op == "const" and work.units == "1":
            # A dimensionless const drops its units (user ruling 2026-11-14):
            # a scalar becomes the bare literal, an array a unitless const.
            value = work.value
            if isinstance(value, (int, float)) and not isinstance(value, bool):
                return canonicalize(value)
            work = replace(work, units=None)
    if work.op == "+":
        return _canon_add(work)
    if work.op == "*":
        return _canon_mul(work)
    if work.op == "-":
        return _canon_sub(work)
    if work.op == "/":
        return _canon_div(work)
    if work.op == "neg":
        # Deprecated word spelling of unary ``-`` (esm-spec §4.2 "Deprecated ops").
        return _canon_neg(work)
    if work.op == "pow" and len(work.args) == 2:
        # Deprecated word spelling of ``^``: the canonical form writes ``^``.
        return replace(work, op="^")
    return work


def _canon_add(node: ExprNode) -> Expr:
    flat = _flatten_same_op(node.args, "+")
    others, _had_int_zero, had_float_zero = _partition_identity(flat, 0)
    if had_float_zero and not _all_float_literals(others):
        others.append(0.0)
    if not others:
        return 0.0 if had_float_zero else 0
    if len(others) == 1:
        return others[0]
    _sort_args(others)
    return replace(node, op="+", args=others)


def _canon_mul(node: ExprNode) -> Expr:
    flat = _flatten_same_op(node.args, "*")
    for a in flat:
        if isinstance(a, int) and not isinstance(a, bool) and a == 0:
            return 0
        if isinstance(a, float) and a == 0.0:
            # Preserve signbit (multiplying by 0.0 does not flip sign).
            return a * 0.0
    others, _had_int_one, had_float_one = _partition_identity(flat, 1)
    if had_float_one and not _all_float_literals(others):
        others.append(1.0)
    if not others:
        return 1.0 if had_float_one else 1
    if len(others) == 1:
        return others[0]
    _sort_args(others)
    return replace(node, op="*", args=others)


def _canon_sub(node: ExprNode) -> Expr:
    if len(node.args) == 1:
        return _canon_neg_value(node.args[0])
    if len(node.args) == 2:
        a, b = node.args[0], node.args[1]
        if _is_zero_any(a):
            # `0 - x` is NOT `-x` when x is +0.0 (`0 - 0.0` is +0.0, `-(0.0)` is
            # -0.0), so only a literal subtrahend folds, to the exact
            # difference; any other `-(0, x)` stays binary (RFC §5.4.7).
            if _is_numeric_literal(b):
                return _sub_from_zero(a, b)
            return node
        if _is_zero_any(b):
            if isinstance(b, float) and isinstance(a, int) and not isinstance(a, bool):
                return float(a)
            return a
    return node


def _is_numeric_literal(e: Expr) -> bool:
    return isinstance(e, (int, float))


def _sub_from_zero(zero: Expr, b: Expr) -> Expr:
    """``zero - b`` for a literal zero minuend and a literal ``b``: an integer
    when both are integers, else the IEEE float difference (``0 - 0.0`` and
    ``0 - (-0.0)`` are both +0.0)."""
    if isinstance(b, bool):
        b = int(b)
    if isinstance(zero, float) or isinstance(b, float):
        return 0.0 - float(b)
    return -b


def _canon_div(node: ExprNode) -> Expr:
    if len(node.args) != 2:
        return node
    a, b = node.args[0], node.args[1]
    if _is_zero_any(a) and _is_zero_any(b):
        raise DivByZeroError()
    if _is_one_any(b):
        if isinstance(b, float) and isinstance(a, int) and not isinstance(a, bool):
            return float(a)
        return a
    if _is_zero_any(a):
        return 0.0 if isinstance(a, float) else 0
    return node


def _canon_neg(node: ExprNode) -> Expr:
    if len(node.args) != 1:
        return node
    return _canon_neg_value(node.args[0])


def _canon_neg_value(arg: Expr) -> Expr:
    if isinstance(arg, bool):
        arg = int(arg)
    if isinstance(arg, int):
        return -arg
    if isinstance(arg, float):
        return -arg
    if isinstance(arg, ExprNode) and arg.op in ("-", "neg") and len(arg.args) == 1:
        return arg.args[0]
    # Canonical negation is unary ``-`` (RFC §5.4.7); ``neg`` is deprecated.
    return ExprNode(op="-", args=[arg])


def _flatten_same_op(args: list[Expr], op: str) -> list[Expr]:
    out: list[Expr] = []
    for a in args:
        if isinstance(a, ExprNode) and a.op == op:
            out.extend(a.args)
        else:
            out.append(a)
    return out


def _partition_identity(args: list[Expr], identity: int):
    others: list[Expr] = []
    had_int = False
    had_float = False
    for a in args:
        if isinstance(a, bool):
            others.append(int(a))
            continue
        if isinstance(a, int) and a == identity:
            had_int = True
            continue
        if isinstance(a, float) and a == float(identity):
            had_float = True
            continue
        others.append(a)
    return others, had_int, had_float


def _all_float_literals(args: list[Expr]) -> bool:
    return bool(args) and all(isinstance(a, float) for a in args)


def _is_zero_any(e: Expr) -> bool:
    if isinstance(e, bool):
        return False
    return (isinstance(e, int) and e == 0) or (isinstance(e, float) and e == 0.0)


def _is_one_any(e: Expr) -> bool:
    if isinstance(e, bool):
        return False
    return (isinstance(e, int) and e == 1) or (isinstance(e, float) and e == 1.0)


def _arg_tier(e: Expr) -> int:
    if isinstance(e, (int, float)) and not isinstance(e, bool):
        return 0
    if isinstance(e, str):
        return 1
    if isinstance(e, ExprNode):
        return 2
    return 3


def _numeric_key(e: Expr) -> float:
    if isinstance(e, bool):
        return 0.0
    if isinstance(e, int):
        return float(e)
    if isinstance(e, float):
        return e
    return 0.0


def _sort_args(args: list[Expr]) -> None:
    # Memoize canonical JSON for non-leaf nodes (§5.4.9).
    cache: dict[int, str] = {}

    def get_json(idx: int, e: Expr) -> str:
        if idx not in cache:
            cache[idx] = _emit_json(e)
        return cache[idx]

    indices = list(range(len(args)))

    def sort_key(idx: int):
        e = args[idx]
        tier = _arg_tier(e)
        if tier == 0:
            return (tier, _numeric_key(e), isinstance(e, float))
        if tier == 1:
            return (tier, e)
        return (tier, get_json(idx, e))

    indices.sort(key=sort_key)
    snap = [args[i] for i in indices]
    for i, v in enumerate(snap):
        args[i] = v


def _emit_json(e: Expr) -> str:
    if isinstance(e, bool):
        return "true" if e else "false"
    if isinstance(e, int):
        return str(e)
    if isinstance(e, float):
        if not math.isfinite(e):
            raise NonFiniteError()
        return format_canonical_float(e)
    if isinstance(e, str):
        return _json_string(e)
    if isinstance(e, ExprNode):
        return _emit_node_json(e)
    if e is None:
        return "null"
    raise TypeError(f"cannot canonicalize value of type {type(e).__name__}")


# ExprNode fields WITH a pinned slot in the cross-binding canonical JSON node
# encoding: exactly the set every binding serializes and the cross-language
# canonical fixtures pin (see `canonical_json`). CLOSED — extending it is a
# cross-binding format change, never a Python-local edit.
_EMISSIBLE_FIELDS: tuple[str, ...] = (
    "op",
    "args",
    "wrt",
    "dim",
    "fn",
    "name",
    "value",
    "units",
)

# ExprNode fields TOLERATED-AND-IGNORED by the canonical emitter: a node
# carrying them still canonicalizes, emitting the pinned fields only. Kept for
# parity with the Julia reference's ``_CANONICAL_IGNORED_FIELDS`` (`bindings` —
# a template parameter map; ``template_origin`` — load provenance).
# ``ExprNode`` does not declare ``bindings``, whose entry stays a forward-compat
# placeholder.
#
# ``expect_cadence`` and ``attrs`` are deliberately NOT here. Both are author
# annotations with no canonical wire slot, and
# ``tests/conformance/canonical/README.md`` names them among the fields a node
# may carry that MUST make ``canonical_json`` raise
# ``E_CANONICAL_UNSUPPORTED_FIELD`` — a requirement that was unreachable until
# ``ExprNode`` started carrying them, because before that parse dropped both and
# the emitter never saw one. They fall through to the derived
# ``_NON_EMISSIBLE_FIELDS`` below, so no edit is needed here; this note records
# that the omission is a decision, not an oversight.
_CANONICAL_IGNORED_FIELDS: tuple[str, ...] = (
    "bindings",
    "template_origin",
    "template_call",
    "template_dead_shapes",
    "template_source",
    "template_literals",
    "template_argument",
    "substituted_exponent",
    "share_operands",
    "shared_operand",
)

# ExprNode fields WITHOUT a pinned slot in the cross-binding canonical JSON node
# encoding. If any is set, the node cannot be emitted faithfully and
# ``canonical_json`` raises ``E_CANONICAL_UNSUPPORTED_FIELD``. Derived,
# FAIL-CLOSED: every dataclass field that is neither emissible nor explicitly
# ignored is non-emissible, so a future field cannot be silently dropped from
# canonical JSON by forgetting to list it — it must be added to one of the two
# closed tuples above deliberately. Preserves declaration order (mirrors
# Julia's ``setdiff(fieldnames(OpExpr), …)``).
_NON_EMISSIBLE_FIELDS: tuple[str, ...] = tuple(
    f.name
    for f in dataclass_fields(ExprNode)
    if f.name not in _EMISSIBLE_FIELDS and f.name not in _CANONICAL_IGNORED_FIELDS
)


def _assert_emissible(e: Expr) -> None:
    """Fail-closed check (RFC §5.4.6): raise ``UnsupportedFieldError`` if any
    ``ExprNode`` in the tree carries a set field outside the emissible encoding.

    Recurses through ``args`` only — the only place sub-expressions live in an
    emissible node (``value`` carries inline literal data, not AST; the other
    emissible fields are strings). A node carrying a non-emissible field raises
    immediately, so its nested-expression fields are never reached.
    """
    if not isinstance(e, ExprNode):
        return
    for name in _NON_EMISSIBLE_FIELDS:
        if getattr(e, name) is not None:
            raise UnsupportedFieldError(name)
    for a in e.args:
        _assert_emissible(a)


def _emit_node_json(n: ExprNode) -> str:
    # Emit ONLY the closed emissible field set (op/args/wrt/dim/fn/name/value/units) —
    # the set every binding serializes and the cross-language canonical fixtures
    # pin. Nodes carrying any other set field have already been rejected by
    # `_assert_emissible` (via `canonical_json`); `fn` also carries the
    # boundary-condition kind on synthetic `bc` nodes, so
    # emitting it keeps bc(u,dirichlet,xmin) distinct from bc(u,neumann,xmin).
    # Keys are sorted at the end, so append order does not affect determinism.
    entries: list[tuple[str, str]] = []
    entries.append(("op", _json_string(n.op)))
    args_str = "[" + ",".join(_emit_json(a) for a in n.args) + "]"
    entries.append(("args", args_str))
    if n.wrt is not None:
        entries.append(("wrt", _json_string(n.wrt)))
    if n.dim is not None:
        entries.append(("dim", _json_string(n.dim)))
    if n.fn is not None:
        entries.append(("fn", _json_string(n.fn)))
    if n.name is not None:
        entries.append(("name", _json_string(n.name)))
    if n.value is not None:
        entries.append(("value", _emit_value_json(n.value)))
    if getattr(n, "units", None) is not None:
        # A `const` node's declared unit (esm-spec §4.8.5) is meaning-bearing:
        # two nodes differing only in `units` are different quantities.
        entries.append(("units", _json_string(n.units)))
    entries.sort(key=lambda kv: kv[0])
    body = ",".join(f"{_json_string(k)}:{v}" for k, v in entries)
    return "{" + body + "}"


def _json_string(s: str) -> str:
    # Use json.dumps for proper string escaping (ensures \uXXXX where needed).
    import json

    return json.dumps(s, ensure_ascii=False)


def _emit_value_json(v: Any) -> str:
    """Emit a `const` op `value` payload (scalar or nested-array literal).

    The `value` field carries an inline literal — a number, integer, or
    nested list thereof — that does NOT recurse through the expression
    canonicalizer (it is data, not AST). Floats are emitted via the same
    canonical-float formatter so a const-array of floats round-trips
    byte-identically across bindings.
    """
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        if not math.isfinite(v):
            raise NonFiniteError()
        return format_canonical_float(v)
    if isinstance(v, str):
        return _json_string(v)
    if isinstance(v, (list, tuple)):
        return "[" + ",".join(_emit_value_json(x) for x in v) + "]"
    if v is None:
        return "null"
    raise TypeError(f"cannot canonicalize const value of type {type(v).__name__}")


def format_canonical_float(f: float) -> str:
    """Format a finite ``float`` per RFC §5.4.6."""
    if not math.isfinite(f):
        raise NonFiniteError()
    if f == 0.0:
        return "-0.0" if math.copysign(1.0, f) < 0 else "0.0"
    abs_f = abs(f)
    use_exp = abs_f < 1e-6 or abs_f >= 1e21
    if use_exp:
        # Python's repr() picks shortest round-trip and may use exponent form
        # already; format with %e and re-normalize.
        # Get shortest round-trip mantissa and exponent.
        s = f"{f!r}"
        if "e" not in s and "E" not in s:
            # Force exponent form.
            s = f"{f:.17e}"
            s = _trim_mantissa(s)
        else:
            s = s.lower().replace("e+", "e")
        return _normalize_exponent(s)
    # Plain decimal range.
    s = f"{f!r}"
    if "e" in s or "E" in s:
        # Convert exponent form to plain decimal.
        s = _expand_to_plain(f)
    if "." not in s:
        s += ".0"
    return s


def _trim_mantissa(s: str) -> str:
    """Trim trailing zeros in the mantissa of an exponent-form string."""
    if "e" not in s and "E" not in s:
        return s
    s = s.lower()
    mant, exp = s.split("e", 1)
    if "." in mant:
        mant = mant.rstrip("0").rstrip(".")
    return f"{mant}e{exp}"


def _expand_to_plain(f: float) -> str:
    # Use Python's ``f`` format and rstrip useless zeros while preserving precision.
    # Determine number of decimals needed via repr.
    s = f"{f!r}"
    if "e" not in s.lower():
        return s
    # Use general format with high precision and strip.
    # Prefer Decimal for clean conversion.
    from decimal import Decimal

    d = Decimal(repr(f))
    txt = format(d, "f")
    # Trim trailing zeros after decimal but keep at least "X.0".
    if "." in txt:
        txt = txt.rstrip("0").rstrip(".")
    return txt


def _normalize_exponent(s: str) -> str:
    if "e" not in s:
        return s
    mant, exp = s.split("e", 1)
    if exp.startswith("+"):
        exp = exp[1:]
    sign = ""
    if exp.startswith("-"):
        sign = "-"
        exp = exp[1:]
    exp = exp.lstrip("0") or "0"
    return f"{mant}e{sign}{exp}"


# ---------------------------------------------------------------------------
# The document-level canonical step (esm-spec §4.8.2 "Canonical spelling").
# ---------------------------------------------------------------------------

#: Object properties whose value is a NAME-KEYED map (esm-schema.json): a map's
#: keys are names, never fields, so a variable NAMED `units` is not a units
#: string. The same list in every binding.
_DOCUMENT_MAP_KEYS = frozenset(
    {
        "bind", "bindings", "coordinates", "coords", "coupling_roles", "data_sources",
        "enums", "operator_imports", "operators", "guesses",
        "index_set_rename", "index_sets", "initial_conditions", "map", "metaparameters",
        "models", "parameter_overrides", "parameters", "pinned_coords", "ranges",
        "reaction_systems", "rebind", "rename", "species", "subsystems", "translate",
        "url_substitutions", "variables", "where",
    }
)  # fmt: skip

#: Free-form objects (schema `additionalProperties: true`), never descended.
_DOCUMENT_FREE_KEYS = frozenset({"attrs", "config", "metadata", "reader_options", "x_esd"})

_DOCUMENT_UNIT_KEYS = ("units", "default_units")


#: The deprecated ops (esm-spec §4.2): spelling -> (replacement, operand count).
_DEPRECATED_OPS = {"neg": ("-", 1), "pow": ("^", 2)}


def _canonical_document_number(value: Any) -> Any:
    """A JSON number in canonical form (CONFORMANCE §5.5.3.1): an integral float in
    Int64 is an integer (``2.0`` is ``2``, ``-0.0`` is ``0``), an integer outside Int64
    a float. A float already holds the nearest binary64 of its token."""
    if isinstance(value, float) and value.is_integer() and -(2**63) <= value < 2**63:
        return int(value)
    if isinstance(value, int) and not -(2**63) <= value < 2**63:
        return float(value)
    return value


def _canonical_document_numbers(value: Any) -> Any:
    """Every number of a JSON value in canonical form, at every depth."""
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return _canonical_document_number(value)
    if isinstance(value, list):
        return [_canonical_document_numbers(v) for v in value]
    if isinstance(value, dict):
        return {k: _canonical_document_numbers(v) for k, v in value.items()}
    return value


def _faq_without_defaults(node: dict) -> dict:
    """A ``faq`` node without its default fields (esm-spec §4.8.2; Lean
    ``Adapter.Doc.faqDefaults``): ``reduce: "+"`` and ``semiring: "sum_product"``
    are dropped. A ``sum_product`` semiring goes only with a ``reduce`` that is
    absent or ``"+"``; otherwise the node is left alone."""
    if node.get("reduce", "+") != "+" or node.get("semiring", "sum_product") != "sum_product":
        return node
    return {k: v for k, v in node.items() if k not in ("reduce", "semiring")}


def canonicalize_document(doc: Any) -> Any:
    """The document-level canonical step (esm-spec §4.8.2): every units string of a
    decoded document (the JSON object ``to_json`` writes and ``load_document`` reads)
    takes the canonical unit spelling (Lean ``Esm.Units.canon``).

    That is every ``units`` and ``default_units`` string of a variable,
    species, parameter, coordinate or ``const`` node, wherever it sits:
    nested subsystems, template bodies, tests, coupling entries. Free-form
    objects (``metadata``, ``x_esd``, ``attrs``, ``config``,
    ``reader_options``) are not respelled, and neither are the keys of
    name-keyed maps. A ``const`` node whose units spell ``1`` loses them: a
    scalar one becomes the bare literal, an array one a ``const`` without
    ``units``. The deprecated ops are rewritten (esm-spec §4.2): a ``neg`` node
    with one argument becomes unary ``-``, a ``pow`` node with two becomes
    ``^``, and a ``broadcast`` of ``neg`` with one argument maps ``-``. A ``faq``
    node drops its default ``reduce: "+"`` and ``semiring: "sum_product"``. Every
    number, free-form objects included, takes its canonical form (CONFORMANCE
    §5.5.3.1): an integral value in Int64 is an integer (``2.0`` is ``2``).
    The spellings an earlier document wrote are read as the esm-2.4.0 ones
    (esm-spec §9.6.12, §4.2): ``expression_templates`` /
    ``expression_template_imports`` as ``operators`` / ``operator_imports``,
    a model's ``initialization_equations`` as ``ic`` equations or ``guesses``
    (§11.4.4, the loader's rewrite),
    ``apply_expression_template`` as ``apply_operator``, and a ``D`` with a
    ``wrt`` other than ``t`` (unless it names a parameter of the enclosing
    definition), ``δ`` and ``∂`` as ``partial``. A definition's ``units`` is a
    unit EXPRESSION (esm-spec §9.6.1), never respelled as a units string.
    The input is not mutated; nothing else changes. These are the rules of
    Lean ``Adapter.Doc.spellRules`` and ``Adapter.Doc.conv``.
    """
    import copy

    from .errors import ParseError
    from .ic_migration import declares_below_2_5, migrate_initialization_equations
    from .parse import _has_old_spellings, rewrite_old_spellings
    from .units import canonical_unit_spelling

    if _has_old_spellings(doc) or declares_below_2_5(doc):
        doc = copy.deepcopy(doc)
        rewrite_old_spellings(doc)
        # esm 2.5.0 (esm-spec §11.4.4, §9.6.6 `deprecated_field`): the
        # canonical form, and so every printer, carries no
        # `initialization_equations`; the loader's rewrite applies here too.
        # A document the migration refuses (an initialization equation with
        # no `guesses` reading, a parameter's non-number value) keeps the
        # field as written.
        migrated = copy.deepcopy(doc)
        try:
            migrate_initialization_equations(migrated)
            doc = migrated
        except ParseError:
            pass

    def rewrite_deprecated(node: dict) -> dict:
        op, args = node.get("op"), node.get("args")
        if op == "faq":
            return _faq_without_defaults(node)
        if not isinstance(args, list):
            return node
        if isinstance(op, str) and op in _DEPRECATED_OPS:
            replacement, arity = _DEPRECATED_OPS[op]
            if len(args) == arity:
                return {k: (replacement if k == "op" else v) for k, v in node.items()}
        elif op == "broadcast" and node.get("fn") == "neg" and len(args) == 1:
            return {k: ("-" if k == "fn" else v) for k, v in node.items()}
        return node

    def walk(value: Any, is_map: bool = False, defn: bool = False) -> Any:
        if isinstance(value, list):
            return [walk(v) for v in value]
        if not isinstance(value, dict):
            return value
        if is_map:
            return {k: walk(v) for k, v in value.items()}
        units = value.get("units")
        if defn:
            # One definition: its `units` is a unit expression.
            out = {}
            for k, v in value.items():
                if k == "units":
                    out[k] = v if isinstance(v, str) else walk(v)
                elif k in _DOCUMENT_FREE_KEYS:
                    out[k] = v
                else:
                    out[k] = walk(v, k in _DOCUMENT_MAP_KEYS)
            return out
        if value.get("op") == "const" and isinstance(units, str):
            if canonical_unit_spelling(units) == "1":
                # A dimensionless const drops its units: a scalar becomes the
                # bare literal, an array a unitless const.
                literal = value.get("value")
                if isinstance(literal, (int, float)) and not isinstance(literal, bool):
                    return literal
                value = {k: v for k, v in value.items() if k != "units"}
        out = {}
        for k, v in value.items():
            if k in _DOCUMENT_UNIT_KEYS and isinstance(v, str):
                out[k] = canonical_unit_spelling(v)
            elif k in _DOCUMENT_FREE_KEYS:
                out[k] = v
            elif k == "operators" and isinstance(v, dict):
                out[k] = {n: walk(d, defn=isinstance(d, dict)) for n, d in v.items()}
            else:
                out[k] = walk(v, k in _DOCUMENT_MAP_KEYS)
        return rewrite_deprecated(out)

    return _canonical_document_numbers(walk(doc))
