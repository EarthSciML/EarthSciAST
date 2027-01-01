"""Load-time rewrite pass for ``expression_templates`` (esm-spec §9.6).

docs/content/rfcs/open-op-namespace-fixpoint-rewrite.md, esm-giy.

``expression_templates`` is the single structural-substitution mechanism in the
format. Each entry is a rewrite rule with ``params`` (metavariables) and a
``body`` (the replacement Expression), applied in one of two ways:

- WITHOUT a ``match`` field — invoked explicitly by an
  ``apply_expression_template`` node whose ``bindings`` supply each param's AST
  (named-template expansion).
- WITH a ``match`` field — an auto-applied rewrite rule: ``match`` is a pattern
  Expression whose param occurrences are wildcards, fired wherever it
  structurally matches a node. A param in an operand/``args`` position binds to
  the matched sub-AST; a param in a scalar field (``dim``, ``side``, an
  ``attrs.<key>``, …) binds to the matched literal.

Rewriting is an OUTERMOST-FIRST, PRIORITY-ORDERED, BOUNDED-FIXPOINT process
(esm-spec §9.6.3, :func:`_rewrite_to_fixpoint`). Rule application proceeds in
passes; one pass (:func:`_rewrite_pass`) is a single pre-order (outermost-first)
walk of the tree. At each object node the ``match`` rules are consulted and the
winner is selected deterministically — highest ``priority`` (integer, default
0), ties broken by DECLARATION order. A firing writes a REFERENCE to the rule
bound to what the match captured (esm-spec §9.6.3 constraint 7,
:func:`_rule_reference`); the walk does NOT descend into it during the current
pass. At an ``apply_expression_template`` reference no pattern matches, but the
walk descends into the values of its ``bindings`` (§9.6.4 rule 4). Passes repeat
until a pass performs zero rewrites (the fixpoint); a rewrite whose depth (the
pass that made it) would exceed ``MAX_REWRITE_PASSES`` rejects the file with
``rewrite_rule_nonterminating`` (the bound — not a static check — is the
authoritative termination guard). Because selection and traversal are fully
deterministic, all bindings produce byte-identical fixpoints.

After the fixpoint of a component's expression positions, the component's rules
apply inside the bodies of the templates its references reach, once per
template instance (esm-spec §9.6.4 rule 3, :mod:`earthsci_ast.template_instances`).
No step of lowering inlines a template body: references survive, and
:func:`expand_document` (``Expand``, §9.6.4 rule 2) is the only expansion.

Operates on the pre-coercion JSON dict view, so it must run after
schema validation but before ``_parse_esm_data``.
"""

from __future__ import annotations

import contextlib
import contextvars
import copy
import json
import operator
import re
from collections.abc import Collection, Iterable, Iterator
from typing import Any

from .error_handling import (
    INDEX_SET_SIZE_NEGATIVE,
    MAKEARRAY_REGION_INVERTED,
    MAKEARRAY_REGION_OUT_OF_RANGE,
    OPERATOR_ARITY_MISMATCH,
    OPERATOR_BINDINGS_MISMATCH,
    OPERATOR_CONSTRAINT_UNKNOWN_INDEX_SET,
    OPERATOR_DEFINES_CORE_OP,
    OPERATOR_INVALID_DEFINITION,
    OPERATOR_UNKNOWN_DEFINITION,
    OPERATOR_VERSION_TOO_OLD,
    REWRITE_RULE_NONTERMINATING,
)

# ``ExpressionTemplateError`` + the JSON-walk primitives + ``APPLY_OP`` now live
# in the leaf :mod:`earthsci_ast.json_walk` (shared with template_imports /
# coupling_imports). ``ExpressionTemplateError`` and ``APPLY_OP`` are re-exported
# here so their historical import paths keep resolving. ``_compose_template_bodies``
# is imported at module level (see :func:`_component_registry`): the former lazy
# back-import is gone now that the shared primitives are in a common leaf, so
# there is no longer a module cycle to dodge.
from .esm_types import EXPR_WIRE_SPEC, AppliedName
from .json_walk import (  # noqa: F401 — re-exported for the historical import path
    APPLY_OP,
    TEMPLATE_LITERALS_KEY,
    ExpressionTemplateError,
    _is_array,
    _is_object,
    _rewrite_json,
    _walk_json,
    pointer_token,
)

# ``emit_esm_string`` (the canonical Option-B byte writer) now lives next to
# ``serialize.save`` — the two JSON writers are co-located there. It is
# re-exported here so ``lower_expression_templates.emit_esm_string`` (used by the
# package ``__init__`` and tests, alongside :func:`emit_document`) keeps working.
from .serialize import (
    canonical_json_value,
    emit_esm_string,  # noqa: F401 — re-exported historical path
)
from .template_imports import _collect_apply_names, _compose_template_bodies

#: The fields of an operator node that take expressions, so that a reference may
#: stand there.
_EXPR_SLOTS = frozenset(
    wire for _, wire, kind, _ in EXPR_WIRE_SPEC if kind in ("expr", "expr_list")
)
#: Its other fields that can hold a reference's expansion. (A `const` holds data.)
_STRUCTURAL_SLOTS = frozenset(
    wire for _, wire, kind, _ in EXPR_WIRE_SPEC if kind != "internal" and wire != "value"
).difference(_EXPR_SLOTS)


def _unmarked(value: Any) -> Any:
    """``value`` without the marks of the expansions in it; ``value`` itself when
    it has none. A shared object is read once."""
    known: dict[int, Any] = {}

    def strip(v: Any) -> Any:
        if not (_is_array(v) or _is_object(v)):
            return str(v) if isinstance(v, AppliedName) else v
        if id(v) not in known:
            if _is_array(v):
                out: Any = [strip(item) for item in v]
                same = all(map(operator.is_, out, v))
            else:
                out = {k: strip(item) for k, item in v.items() if not k.startswith("__esm_")}
                same = len(out) == len(v) and all(out[k] is v[k] for k in out)
            known[id(v)] = v if same else out
        return known[id(v)]

    return strip(value)


def _assert_no_nested_apply(body: Any, template_name: str, path: str) -> None:
    """Reject ``apply_expression_template`` nodes inside a ``match`` pattern
    (esm-spec §9.7.3: match patterns MUST NOT reference templates)."""

    def _check(node: dict, p: str) -> None:
        if node.get("op") == APPLY_OP:
            raise ExpressionTemplateError(
                OPERATOR_INVALID_DEFINITION,
                f"operators.{template_name}: `match` contains an "
                f"'apply_operator' node at {p}; match patterns "
                "MUST NOT reference templates (esm-spec §9.7.3)",
            )

    _walk_json(body, on_obj=_check, path=path)


def _validate_templates(templates: dict, scope: str) -> None:
    for name, decl in templates.items():
        if not _is_object(decl):
            raise ExpressionTemplateError(
                OPERATOR_INVALID_DEFINITION,
                f"{scope}.operators.{name}: entry must be an object with params + body",
            )
        # ``params`` MAY be empty (esm-spec §9.6.1, 0.8.0): a zero-parameter
        # template is a named constant fragment (common in library files).
        params = decl.get("params")
        if not isinstance(params, list):
            raise ExpressionTemplateError(
                OPERATOR_INVALID_DEFINITION,
                f"{scope}.operators.{name}: 'params' must be an array of strings",
            )
        seen: set[str] = set()
        for p in params:
            if not isinstance(p, str) or not p:
                raise ExpressionTemplateError(
                    OPERATOR_INVALID_DEFINITION,
                    f"{scope}.operators.{name}: param names must be non-empty strings",
                )
            if p in seen:
                raise ExpressionTemplateError(
                    OPERATOR_INVALID_DEFINITION,
                    f"{scope}.operators.{name}: param '{p}' is declared twice",
                )
            seen.add(p)
        if "body" not in decl:
            raise ExpressionTemplateError(
                OPERATOR_INVALID_DEFINITION,
                f"{scope}.operators.{name}: 'body' is required",
            )
        # A body MAY reference other match-less in-scope templates via
        # apply_expression_template nodes (esm-spec §9.7.3); those are checked
        # (acyclic, depth <= MAX_TEMPLATE_EXPANSION_DEPTH) and inlined at
        # registration by ``_compose_template_bodies`` — the old any-nesting
        # rejection is now cycle-only (`apply_expression_template_recursive_body`).
        # ``match`` (optional) turns the entry into an auto-applied rewrite rule.
        # It must be a pattern Expression (a bare-metavar string or an op node).
        # Nontermination is NOT checked statically any more — the bounded
        # fixpoint (``MAX_REWRITE_PASSES``, esm-spec §9.6.3) is the sole guard, so
        # a self-reintroducing rule is rejected with ``rewrite_rule_nonterminating``
        # only when it actually fails to converge within the pass bound.
        if "match" in decl:
            match = decl["match"]
            if not (isinstance(match, str) or _is_object(match)):
                raise ExpressionTemplateError(
                    OPERATOR_INVALID_DEFINITION,
                    f"{scope}.operators.{name}: 'match' must be a "
                    "pattern Expression (a metavariable string or an op node)",
                )
            _assert_no_nested_apply(match, name, "/match")

        # esm-spec §9.6.1 (0.8.0): an optional `where` block adds static
        # match-scoping constraints on the captured params. Structural
        # validation only, here; the unknown-index-set check runs at rule
        # REGISTRATION in the consuming component (where the merged
        # `index_sets` registry is in scope) — see :func:`_registered_where`.
        if "where" in decl:
            whr = decl["where"]
            # esm 2.4.0 (esm-spec §9.6.3 constraint 2, §9.6.8): a `where` scopes
            # a match-less definition too, at a call of the defined operator it
            # defines.
            if not (_is_object(whr) and whr):
                raise ExpressionTemplateError(
                    OPERATOR_INVALID_DEFINITION,
                    f"{scope}.operators.{name}: 'where' must be a "
                    "non-empty object mapping declared params to constraint "
                    "objects",
                )
            for p, cobj in whr.items():
                ps = str(p)
                if ps not in seen:
                    raise ExpressionTemplateError(
                        OPERATOR_INVALID_DEFINITION,
                        f"{scope}.operators.{name}: 'where' "
                        f"constrains '{ps}', which is not a declared param "
                        "(esm-spec §9.6.1)",
                    )
                if not _is_object(cobj):
                    raise ExpressionTemplateError(
                        OPERATOR_INVALID_DEFINITION,
                        f"{scope}.operators.{name}: where.{ps} must "
                        "be a constraint object (v1 admits exactly the 'shape' "
                        "kind)",
                    )
                ckeys = {str(k) for k in cobj.keys()}
                if ckeys != {"shape"}:
                    kinds = ", ".join(sorted(ckeys))
                    raise ExpressionTemplateError(
                        OPERATOR_INVALID_DEFINITION,
                        f"{scope}.operators.{name}: where.{ps} "
                        f"carries constraint kind(s) {kinds}; the v1 constraint "
                        "vocabulary is exactly {shape} (esm-spec §9.6.1)",
                    )
                shp = cobj.get("shape")
                if not (_is_array(shp) and shp):
                    raise ExpressionTemplateError(
                        OPERATOR_INVALID_DEFINITION,
                        f"{scope}.operators.{name}: where.{ps}.shape "
                        "must be a non-empty array of index-set names",
                    )
                for s in shp:
                    if not (isinstance(s, str) and s):
                        raise ExpressionTemplateError(
                            OPERATOR_INVALID_DEFINITION,
                            f"{scope}.operators.{name}: "
                            f"where.{ps}.shape entries must be non-empty strings",
                        )


def _substitute(body: Any, bindings: dict[str, Any]) -> Any:
    """Pure structural substitution: every bare-string occurrence of a bound
    metavariable in ``body`` is replaced by its bound AST/literal.

    This is the single substitution primitive of the rewrite engine — it
    instantiates both explicit ``apply_expression_template`` bodies (metavars
    bound from ``bindings``) and auto-applied ``match``-rule bodies (metavars
    bound by structural matching).

    STRUCTURAL SHARING (nested-template OOM fix; mirrors the Julia binding):
    bound ASTs are spliced BY REFERENCE, not deep-copied, the walk is
    identity-preserving (a subtree containing no bound metavariable is returned
    as the same object), and it is memoized on node identity so a subtree shared
    under many parents is rewritten once. The expanded document is therefore a
    DAG whose serialized form is byte-identical to the old tree — every
    downstream pass must treat expanded nodes as immutable (all load-path passes
    are functional or idempotent-in-place). Without this, a chain of templates
    each referencing its predecessor twice expands to 2^depth copies of the leaf
    and OOMs the loader well within the documented depth limits.
    """

    # Routed through the shared sharing-preserving rebuild
    # (:func:`json_walk._rewrite_json`, ``share=True``): the identity-preserving,
    # id-memoized DAG rebuild is the combinator's job. This pass supplies only
    # the two substitution rules — a bound bare-string metavariable is spliced by
    # reference, and (esm-spec §9.6.3 constraint 5 / §9.6.4 rule 4, Option B) the
    # ``name`` field of a nested ``apply_expression_template`` is NEVER a
    # substitution site while every other value is.
    def _leaf(s: str) -> Any:
        return bindings[s] if s in bindings else s  # spliced by reference

    mark = _MARK_TEMPLATE_ORIGINS.get()

    def _object(node: dict, recurse) -> Any:
        apply = node.get("op") == APPLY_OP
        mapped = {k: v if apply and k == "name" else recurse(v) for k, v in node.items()}
        if mark:
            _mark_substituted_exponent(node, mapped)
        return mapped if any(v is not node.get(k) for k, v in mapped.items()) else node

    return _rewrite_json(body, on_str=_leaf, on_object=_object, share=True)


class _BodyView:
    """How the rewrite engine sees a template body it rewrites for one template
    instance (esm-spec §9.6.4 rule 3): ``params`` — the template's parameters,
    each a leaf; ``lit`` — the literal the instance binds to each parameter in a
    structural position (a scalar field, a ``ranges`` bound or ``from``, an
    ``enum`` argument); ``kinds`` — the kind of what it binds to each parameter
    (:func:`earthsci_ast.template_instances._instance_entry`), which a ``where``
    ``shape`` constraint reads."""

    __slots__ = ("params", "lit", "kinds")

    def __init__(self, params: set, lit: dict, kinds: dict) -> None:
        self.params = params
        self.lit = lit
        self.kinds = kinds


class _NoLit:
    __slots__ = ()

    def __repr__(self) -> str:
        return "_NO_LIT"


#: Sentinel: a parameter its instance binds to no literal.
_NO_LIT = _NoLit()


def _canonical_compact(x: Any) -> str:
    """The canonical byte form of a raw JSON value (CONFORMANCE_SPEC §5.5.3,
    numbers per §5.5.3.1). Orders the variants of esm-spec §9.6.4 rule 3, so
    every binding must produce the same bytes."""
    return canonical_json_value(x)


def _shape_entry(shape: Any) -> str:
    """The kind of a bare variable with declared shape ``shape``."""
    return "V" + _canonical_compact(shape)


# --- static match-scoping constraints (`where`, esm-spec §9.6.1) --------------
#
# docs/content/rfcs/match-pattern-scoping-constraints.md


def _component_shape_env(comp: dict) -> dict[str, list]:
    """The static shape environment of one component: every declared variable
    name mapped to its declared ``shape`` (ordered index-set names). This is the
    ONLY information a ``where`` constraint may consult (esm-spec §9.6.1) —
    declared shapes at lowering time, never runtime values — so constraint
    evaluation is fully static and the §9.6.3 determinism contract is untouched.
    Variables with no ``shape`` (scalars) are absent, as are species/parameters
    of reaction systems (no ``shape`` field): a shape-constrained rule can only
    fire on a declared, shaped model variable."""
    env: dict[str, list] = {}
    # `_var` has the shape its declaration gives it (esm-spec §6.4).
    placeholder = comp.get("placeholder") if _is_object(comp) else None
    if _is_object(placeholder) and _is_array(placeholder.get("shape")):
        env["_var"] = [str(s) for s in placeholder["shape"]]
    vars_ = comp.get("variables") if _is_object(comp) else None
    if not _is_object(vars_):
        return env
    for vn, vd in vars_.items():
        if not _is_object(vd):
            continue
        shp = vd.get("shape")
        if not _is_array(shp):
            continue
        if not all(isinstance(s, str) for s in shp):
            continue
        env[str(vn)] = [str(s) for s in shp]
    return env


#: The fields of an operator node that hold an Expression, or a list of them:
#: a parameter there is an operand; anywhere else it is structural.
_OPERAND_FIELDS = frozenset({"args", "values", "expr", "filter", "key", "lower", "upper"})


def _is_operand_field(node: dict, field: str) -> bool:
    """Whether ``node[field]`` is an operand position (esm-spec §9.6.4 rule 3).
    The ``args`` of an ``enum`` op name an enum and its member."""
    return field in _OPERAND_FIELDS and not (field == "args" and node.get("op") == "enum")


def _names_bound_in(node: Any, bound: frozenset[str], bv: _BodyView | None) -> frozenset[str]:
    """``bound`` and the loop symbols ``node`` binds for its children (esm-spec
    §4.3, "Shadowing"). A ``ranges`` key is no substitution site (§9.6.1), so in
    the body ``bv`` views one spelled as a parameter does not bind that
    parameter."""
    if not _is_object(node):
        return bound
    names = _tpl_binders(node)
    if names and bv is not None and _is_object(node.get("ranges")):
        names -= (node["ranges"].keys() & bv.params) - set(node.get("output_idx") or ())
    return bound | names if names else bound


def _bound_children(
    node: dict, bound: frozenset[str], bv: _BodyView | None
) -> Iterator[tuple[str, Any, frozenset[str]]]:
    """Each field of ``node``, its value, and the loop symbols bound there. A
    ``faq`` on the left-hand side of an equation binds its symbols over the
    right-hand side too (esm-spec §4.3)."""
    inner = _names_bound_in(node, bound, bv)
    for k, v in node.items():
        yield k, v, _names_bound_in(node.get("lhs"), inner, bv) if k == "rhs" else inner


def _where_satisfied(
    where_c: dict[str, list] | None,
    bindings: dict,
    shape_env: dict[str, list],
    bv: _BodyView | None = None,
    not_read: Collection[str] = (),
) -> bool:
    """Evaluate a registered ``where`` constraint map (param -> required shape)
    against the bindings produced by a successful structural match (esm-spec
    §9.6.1). A constraint on param ``p`` holds iff ``bindings[p]`` is a BARE
    variable-reference string naming an entry of ``shape_env`` whose declared
    shape equals the required list exactly (same names, same order). Everything
    else — a compound sub-AST, a numeric literal, a scalar-field-bound literal, a
    scoped (``System.var``) reference, an undeclared name, a scalar variable, or
    a param that never bound — fails the constraint, and so does a param of
    ``not_read``, those :func:`_match` captured where no variable is read.
    Deliberately syntactic and conservative: no shape inference over compound
    expressions, so eligibility depends only on declarations and is byte-identical
    across bindings.

    Inside a template body rewritten for one instance (``bv``, esm-spec §9.6.4
    rule 3), a captured value that is one of the body's parameters satisfies
    the constraint iff its instance binds a bare variable of exactly that
    declared shape (its kind is ``"V" + canonical(shape)``)."""
    if where_c is None:
        return True
    for p, req in where_c.items():
        b = bindings.get(p)
        if not isinstance(b, str) or p in not_read:
            return False
        if bv is not None and b in bv.params:
            if bv.kinds.get(b) != _shape_entry(req):
                return False
            continue
        shp = shape_env.get(b)
        if shp is None:
            return False
        if shp != req:
            return False
    return True


def _registered_where(
    decl: dict, iset_names: set, scope: str, tname: str
) -> dict[str, list] | None:
    """Normalize a template's ``where`` block into the registered constraint map
    (param -> required shape list), checking every referenced index-set name
    against the CONSUMING document's merged ``index_sets`` registry
    (``iset_names``). An unknown name is ``template_constraint_unknown_index_set``
    (esm-spec §9.6.6) — raised here, at rule registration in the consuming
    component, not when a library file is loaded standalone: constraints name
    index sets as spelled in the consuming document's registry (post-§9.7.5
    merge, composing with import-edge index-set renaming)."""
    whr = decl.get("where")
    if whr is None:
        return None
    out: dict[str, list] = {}
    for p, cobj in whr.items():
        shp = cobj.get("shape")
        req = [str(s) for s in shp]
        for s in req:
            if s not in iset_names:
                raise ExpressionTemplateError(
                    OPERATOR_CONSTRAINT_UNKNOWN_INDEX_SET,
                    f"{scope}.operators.{tname}: where.{p}.shape "
                    f"names index set '{s}', which the consuming document's "
                    "index_sets registry does not declare "
                    "(esm-spec §9.6.1/§9.6.6)",
                )
        out[str(p)] = req
    return out


# --- match-rule machinery (auto-applied rewrite rules, esm-spec §9.6) ---------
#
# A MatchRule pairs a pattern Expression with a replacement body. ``params`` are
# the metavariables: a param appearing in an operand/``args`` position binds to
# the matched sub-AST; a param in a scalar field (``dim``, ``side``, an
# ``attrs.<key>``, ...) binds to the matched literal. The same ``_match``
# recursion handles both positions. ``priority`` (integer, default 0) is the
# selection precedence when several rules match one node; ``decl_index`` is the
# 0-based declaration order within the owner, used to break ties (earliest wins).


class MatchRule:
    __slots__ = (
        "name",
        "pattern",
        "params",
        "param_list",
        "body",
        "priority",
        "decl_index",
        "where_c",
        "exact",
        "distance",
    )

    def __init__(
        self,
        name: str,
        pattern: Any,
        params: set,
        body: Any,
        priority: int,
        decl_index: int,
        where_c: dict[str, list] | None = None,
        param_list: list[str] | None = None,
        exact: bool = False,
        distance: int = 0,
    ) -> None:
        self.name = name
        self.pattern = pattern
        self.params = params
        # ``params`` in declared order: the keys of the reference a firing
        # writes (esm-spec §9.6.3 constraint 7).
        self.param_list = list(param_list) if param_list is not None else sorted(params)
        self.body = body
        self.priority = priority
        self.decl_index = decl_index
        # Registered `where` match-scoping constraint (param -> required shape),
        # or None (esm-spec §9.6.1). See :func:`_registered_where`.
        self.where_c = where_c
        # esm 2.4.0 (esm-spec §9.6.3 constraint 2, §9.6.12): a match-less
        # definition is eligible at a CALL of the defined operator it defines —
        # ``pattern`` is ``{op: defines, args: params}`` and the node must carry
        # no field besides ``op`` and ``args``.
        self.exact = exact
        # How many components outward the owner is: 0 for the subsystem's own.
        self.distance = distance


def _selection_key(rule: MatchRule) -> tuple[int, int, int, int]:
    """The §9.6.3 selection key: highest ``priority``, then the nearest owner,
    then a definition carrying a ``where`` before one without (esm 2.4.0), then
    declaration order."""
    return (-rule.priority, rule.distance, 1 if rule.where_c is None else 0, rule.decl_index)


def _is_core_op(op: Any) -> bool:
    """True iff ``op`` names a core operator (esm-spec §4.2: the closed,
    evaluable set every binding's evaluator implements, pinned here as
    :data:`earthsci_ast.op_registry.OPS`). Every other ``op`` names a defined
    operator (§9.6.12). The reference node ``apply_operator`` is neither."""
    from . import op_registry

    return isinstance(op, str) and op != APPLY_OP and op_registry.is_known(op)


def _match_root_op(decl: Any) -> str | None:
    """The root ``op`` of a definition's ``match``, or ``None``."""
    m = decl.get("match") if _is_object(decl) else None
    if not _is_object(m):
        return None
    op = m.get("op")
    return op if isinstance(op, str) else None


def _definition_defines(name: str, decl: Any) -> str:
    """The defined operator an ``operators`` entry is a definition of (esm-spec
    §9.6.1 ``defines``): its written ``defines``; else the root ``op`` of its
    ``match`` when that is not a core op; else its key."""
    d = decl.get("defines") if _is_object(decl) else None
    if isinstance(d, str):
        return d
    r = _match_root_op(decl)
    if r is not None and not _is_core_op(r):
        return r
    return str(name)


def _with_defines(name: str, decl: Any) -> Any:
    """``decl`` carrying its ``defines`` (inferred under ``name`` when absent),
    a copy when it had none."""
    if not _is_object(decl) or decl.get("defines") is not None:
        return decl
    nd = dict(decl)
    nd["defines"] = _definition_defines(name, decl)
    return nd


def _is_reference_only(decl: Any) -> bool:
    """A definition reached by explicit references only (esm-spec §9.6.1
    ``reference_only``): never a call rule, no arity, no core-name check."""
    return _is_object(decl) and decl.get("reference_only") is True


def _check_defines_not_core(name: str, decl: Any, scope: str) -> None:
    """esm-spec §9.6.12 "Core names are reserved": a definition whose
    ``defines``, written or inferred, is a core operator's name is
    ``operator_defines_core_op``. A rule whose ``match`` is rooted at a core op
    defines no callable name, so its ``defines`` is provenance only and is not
    checked. A ``reference_only`` definition is reached by no call."""
    if _is_reference_only(decl):
        return
    r = _match_root_op(decl)
    if r is not None and _is_core_op(r):
        return
    d = _definition_defines(name, decl)
    if _is_core_op(d):
        raise ExpressionTemplateError(
            OPERATOR_DEFINES_CORE_OP,
            f"{scope}.operators.{name}: defines the core operator '{d}'; a definition "
            "may not define a core operator's name (esm-spec §9.6.12, "
            '"Core names are reserved")',
        )


def _only_op_args(n: dict) -> bool:
    """Whether ``n`` is a call shape a match-less definition can bind: an
    ``op`` and ``args``, no other field (esm-spec §9.6.3 constraint 2)."""
    return all(k in ("op", "args") for k in n)


def _merge_bindings(acc: dict, new: dict) -> bool:
    """Merge ``new`` into ``acc``; a repeated metavariable must bind structurally
    equal sub-ASTs. Returns False on a conflicting re-bind."""
    for k, v in new.items():
        if k in acc:
            if acc[k] != v:
                return False
        else:
            acc[k] = v
    return True


def _match(
    pattern: Any,
    node: Any,
    params: set,
    bv: _BodyView | None = None,
    bound: frozenset[str] | None = frozenset(),
    not_read: set[str] | None = None,
):
    """Structurally match ``pattern`` against ``node``. Returns a dict of
    metavariable bindings on success, or ``None`` on failure. A bare-string
    pattern that is a param is a wildcard binding to whatever ``node`` is;
    otherwise literals must compare equal and dict/list shapes must agree.

    Inside a template body rewritten for one instance (``bv``, esm-spec §9.6.4
    rules 3 and 4) a parameter of the body is a leaf: a metavariable captures it
    whole, and any other pattern node sees it only as the literal its instance
    binds in a structural position (and never matches an operand-position
    parameter).

    ``bound`` holds the loop symbols in scope at ``node``, and is ``None`` where
    ``node`` is no operand (a scalar field, a ``ranges`` entry). Each metavariable
    captured where no variable is read, as a loop index or outside an operand, is
    added to ``not_read``."""
    if (
        bv is not None
        and isinstance(node, str)
        and node in bv.params
        and not (isinstance(pattern, str) and pattern in params)
    ):
        lit = bv.lit.get(node, _NO_LIT)
        if lit is _NO_LIT:
            return None
        return _match(pattern, lit, params)
    if isinstance(pattern, str):
        if pattern in params:
            if not_read is not None and (
                bound is None or (isinstance(node, str) and node in bound)
            ):
                not_read.add(pattern)
            return {pattern: node}
        return {} if (isinstance(node, str) and node == pattern) else None
    if isinstance(pattern, bool):
        return {} if (isinstance(node, bool) and node == pattern) else None
    if isinstance(pattern, (int, float)):
        # bool is a subclass of int; keep True/1 distinct from a numeric literal.
        if isinstance(node, bool):
            return None
        return {} if (isinstance(node, (int, float)) and node == pattern) else None
    if _is_array(pattern):
        if not _is_array(node) or len(node) != len(pattern):
            return None
        acc: dict = {}
        for p, n in zip(pattern, node):
            b = _match(p, n, params, bv, bound, not_read)
            if b is None or not _merge_bindings(acc, b):
                return None
        return acc
    if _is_object(pattern):
        if not _is_object(node):
            return None
        acc = {}
        inner = None if bound is None else _names_bound_in(node, bound, bv)
        for k, pv in pattern.items():
            if k not in node:
                return None
            at = inner if _is_operand_field(node, k) else None
            b = _match(pv, node[k], params, bv, at, not_read)
            if b is None or not _merge_bindings(acc, b):
                return None
        return acc
    # None or any other scalar: exact equality.
    return {} if node == pattern else None


def _rule_priority(decl: dict) -> int:
    """The ``priority`` of a ``match`` rule (esm-spec §9.6.3): higher fires
    first, ties break by declaration order. Absent ⇒ ``0``. The schema constrains
    ``priority`` to an integer; any numeric encoding is coerced defensively (a
    bool never counts as a priority)."""
    p = decl.get("priority")
    if p is None or isinstance(p, bool):
        return 0
    if isinstance(p, int):
        return p
    if isinstance(p, float):
        return int(round(p))
    return 0


def _build_match_rules(
    templates: dict,
    scope: str,
    iset_names: set,
    mounted_only: frozenset[str] = frozenset(),
    owners: list[dict[str, int]] | None = None,
) -> tuple[list, dict[str, list], dict[str, set[int]]]:
    """Register one component's definitions (esm-spec §9.6.3, §9.6.12), in
    DECLARATION order, as:

    - the ``match`` rules, auto-applied rewrite rules;
    - the CALL rules: each match-less definition whose ``defines`` is not a
      core op, eligible at a call of that defined operator (pattern
      ``{op: defines, args: params}``, the node carrying nothing else), grouped
      by ``defines``;
    - the arity table: the operand counts the definitions of each defined
      operator take (esm-spec §9.6.12 "Arity").

    Each list is sorted into §9.6.3 selection order (:func:`_selection_key`):
    highest ``priority``, the nearest owner, a definition with a ``where`` before
    one without, declaration order. ``owners`` gives the entries the component
    and each one around it own, nearest first, each with its place in its
    owner's block, which is its declaration order; without it the component owns
    every entry. Each definition's ``where`` block is normalized and its
    index-set names resolved against the consuming document's merged registry
    (``iset_names``; ``operator_constraint_unknown_index_set``). Nontermination
    is NOT checked here — the bounded fixpoint (``MAX_REWRITE_PASSES``) is the
    sole termination guard.

    ``mounted_only`` names the entries only subsystems contributed that are not
    in scope here (:func:`_hoist_mounted_templates`). Definitions are
    component-local (esm-spec §9.6.3 constraint 4): such an entry is reached
    by its own subsystem's references, so it is no rule and no arity here."""
    rules: list = []
    call_rules: dict[str, list] = {}
    arities: dict[str, set[int]] = {}
    if owners is None:
        owners = [{name: i for i, name in enumerate(templates)}]
    for name, decl in templates.items():
        if name in mounted_only:
            continue
        distance, decl_index = next((i, own[name]) for i, own in enumerate(owners) if name in own)
        params = list(decl["params"])
        defines = _definition_defines(name, decl)
        if "match" not in decl:
            if _is_reference_only(decl):
                # reached only through an explicit reference (§9.6.1)
                continue
            arities.setdefault(defines, set()).add(len(params))
            if not _is_core_op(defines) and defines != APPLY_OP:
                call_rules.setdefault(defines, []).append(
                    MatchRule(
                        name,
                        {"op": defines, "args": list(params)},
                        set(params),
                        decl["body"],
                        _rule_priority(decl),
                        decl_index,
                        _registered_where(decl, iset_names, scope, name),
                        params,
                        exact=True,
                        distance=distance,
                    )
                )
            continue
        rop = _match_root_op(decl)
        if rop is not None and not _is_core_op(rop):
            margs = decl["match"].get("args")
            arities.setdefault(rop, set()).add(len(margs) if _is_array(margs) else 0)
        where_c = _registered_where(decl, iset_names, scope, name)
        rules.append(
            MatchRule(
                name,
                decl["match"],
                set(params),
                decl["body"],
                _rule_priority(decl),
                decl_index,
                where_c,
                params,
                distance=distance,
            )
        )
    rules.sort(key=_selection_key)
    for v in call_rules.values():
        v.sort(key=_selection_key)
    return rules, call_rules, arities


def _expand_apply(node: dict, templates: dict, scope: str) -> Any:
    # Call-site validation — name resolves to an in-scope MATCH-LESS template and
    # bindings cover its params exactly — is shared with the surviving-reference
    # check (:func:`_validate_apply_ref`); identical codes/messages, so the two
    # paths cannot diverge.
    _validate_apply_ref(node, templates, scope)
    decl = templates[node["name"]]
    # Outermost-first (esm-spec §9.6.3): the template ``body`` is instantiated by
    # pure structural substitution with the bindings' sub-ASTs spliced in as-is.
    # It is NOT re-scanned within this pass; any apply / match ops it introduces
    # (including inside the substituted bindings) are rewritten in subsequent
    # passes, up to the bounded fixpoint.
    resolved = dict(node["bindings"].items())
    return _substitute(decl["body"], resolved)


def _validate_apply_ref(
    node: dict, templates: dict, scope: str, reject_match_rule: bool = True
) -> None:
    """Call-site check for a SURVIVING (non-expanded) ``apply_expression_template``
    reference (esm-spec §9.6.9): the referenced ``name`` must resolve to an
    in-scope MATCH-LESS template and ``bindings`` must cover its ``params``
    exactly. Same diagnostics as :func:`_expand_apply`
    (``apply_expression_template_unknown_template`` /
    ``apply_expression_template_bindings_mismatch``), but WITHOUT expanding — the
    reference is preserved (§9.6.4 rule 1). ``reject_match_rule=False`` admits a
    reference a firing wrote, which names its (still ``match``-carrying) rule
    until esm-spec §9.6.4 rule 3 materializes it."""
    name = node.get("name")
    if not isinstance(name, str) or not name:
        raise ExpressionTemplateError(
            OPERATOR_INVALID_DEFINITION,
            f"{scope}: apply_operator node missing or empty 'name'",
        )
    decl = templates.get(name)
    if decl is None:
        raise ExpressionTemplateError(
            OPERATOR_UNKNOWN_DEFINITION,
            f"{scope}: apply_operator references undeclared template '{name}'",
        )
    if reject_match_rule and _is_object(decl) and decl.get("match") is not None:
        raise ExpressionTemplateError(
            OPERATOR_UNKNOWN_DEFINITION,
            f"{scope}: apply_operator references '{name}', a `match` "
            "rewrite rule — only match-less templates are invocable by name "
            "(esm-spec §9.6.2)",
        )
    bindings = node.get("bindings")
    if not _is_object(bindings):
        raise ExpressionTemplateError(
            OPERATOR_BINDINGS_MISMATCH,
            f"{scope}: apply_operator '{name}' missing 'bindings' object",
        )
    declared = set(decl.get("params", []))
    provided = set(bindings.keys())
    for p in decl.get("params", []):
        if p not in provided:
            raise ExpressionTemplateError(
                OPERATOR_BINDINGS_MISMATCH,
                f"{scope}: apply_operator '{name}' missing binding for param '{p}'",
            )
    for p in provided:
        if p not in declared:
            raise ExpressionTemplateError(
                OPERATOR_BINDINGS_MISMATCH,
                f"{scope}: apply_operator '{name}' supplies unknown param '{p}'",
            )


def _check_surviving_refs(node: Any, templates: dict, scope: str) -> None:
    """Walk ``node`` and run :func:`_validate_apply_ref` on every surviving
    ``apply_expression_template`` reference it carries (esm-spec §9.6.9 call-site
    checks). Descends into references' ``bindings`` too — a binding value MAY
    itself be a surviving reference. Deduped for a shared DAG."""

    def _visit(obj: dict, _path: str) -> None:
        if obj.get("op") == APPLY_OP:
            _validate_apply_ref(obj, templates, scope)

    _walk_json(node, on_obj=_visit, dedup=True)


# ---------------------------------------------------------------------------
# Transitive op flags (the library-edge ``enum`` check, esm-spec §9.7.5)
# ---------------------------------------------------------------------------


def _contains_op(node: Any, pred) -> bool:
    """True iff ``node`` contains, ANYWHERE within it (descending through every
    field, including the ``bindings`` of nested ``apply_expression_template``
    nodes), an object whose ``op`` string satisfies ``pred``. Does NOT follow
    references to other templates — that transitive step is
    :func:`_template_bearing`."""
    found = [False]

    def _visit(obj: dict, _path: str) -> None:
        if found[0]:
            return
        op = obj.get("op")
        if isinstance(op, str) and pred(op):
            found[0] = True

    _walk_json(node, on_obj=_visit, dedup=True)
    return found[0]


def _template_bearing(named: dict, direct_pred) -> dict[str, bool]:
    """Compute, for every template in ``named``, whether it can produce a node
    whose op satisfies ``direct_pred`` — directly in its body
    (:func:`_contains_op`, including inside nested references' ``bindings``), OR
    transitively through a referenced template in the §9.7.3-checked acyclic DAG.
    The policy using this memoized DFS is the library-edge ``enum`` check
    (esm-spec §9.7.5, ``direct_pred = op == "enum"``). The DAG is
    acyclic (checked by :func:`_compose_template_bodies`), so the DFS
    terminates."""
    bearing: dict[str, bool] = {}
    inprogress: set[str] = set()

    def visit(name: str) -> bool:
        if name in bearing:
            return bearing[name]
        # Defensive against a cycle the checker somehow missed: treat an
        # in-progress node as non-contributing (acyclicity is enforced earlier).
        if name in inprogress:
            return False
        decl = named.get(name)
        if decl is None:
            bearing[name] = False
            return False
        inprogress.add(name)
        body = decl.get("body") if _is_object(decl) else None
        res = body is not None and _contains_op(body, direct_pred)
        if not res:
            for r in _collect_apply_names([], body):
                if r in named and visit(r):
                    res = True
                    break
        inprogress.discard(name)
        bearing[name] = res
        return res

    for name in named:
        visit(name)
    return bearing


#: The private key on which a load marks the root of each template expansion
#: with its template's name (``ExprNode.template_origin``). The schema refuses it
#: in an authored document.
TEMPLATE_ORIGIN_KEY = "__esm_template_origin"

#: The private key on which a load marks the root of the expansion of a call
#: whose definition has a unit expression, or a fixed one (``partial`` /
#: ``integral``), with what unit analysis needs to type the call
#: (``ExprNode.template_call``, esm-spec §9.6.12 "Units").
TEMPLATE_CALL_KEY = "__esm_template_call"

#: The private key on which a load marks the root of an expansion with the
#: shaped variables its unread parameters' dropped bindings read
#: (``ExprNode.template_dead_shapes``, esm-spec §9.6.11).
TEMPLATE_DEAD_SHAPES_KEY = "__esm_template_dead_shapes"

#: The private key on which a load marks the root of an expansion with the
#: reference it came from (``ExprNode.template_source``).
TEMPLATE_SOURCE_KEY = "__esm_template_source"

#: The private key on which a load marks an anonymous array or an array-valued
#: ``faq`` that a binding puts into an expansion (``ExprNode.template_argument``, esm-spec §9.6.11).
TEMPLATE_ARGUMENT_KEY = "__esm_template_argument"


#: The private registry-entry key on which a materialized ``partial`` /
#: ``integral`` rule keeps the fixed unit expression its stripped ``match``
#: gave (``template_instances._match_stripped``). The schema refuses it in an
#: authored document, and the emitted registry drops it.
FIXED_UNITS_KEY = "__esm_fixed_units"

#: The private key a component mounted from a file carries, beside the
#: ``operators`` block its registry left there, until the component that mounts
#: it is lowered (:func:`mounted_registries`, :func:`_collect_mounted_blocks`).
MOUNTED_KEY = "__esm_mounted"


def _fixed_unit_expr(decl: Any) -> Any:
    """The fixed unit expression of ``partial`` / ``integral`` (esm-spec §4.2) a
    definition of either must agree with, read off its ``match`` pattern: the
    pattern's operand over (or times) its axis field; ``None`` otherwise. A
    rule a firing materialized has lost its ``match`` and carries the
    expression under :data:`FIXED_UNITS_KEY` instead."""
    if _is_object(decl) and decl.get(FIXED_UNITS_KEY) is not None:
        return decl[FIXED_UNITS_KEY]
    m = decl.get("match") if _is_object(decl) else None
    if not _is_object(m):
        return None
    args = m.get("args")
    if not (_is_array(args) and args):
        return None
    op = m.get("op")
    if op == "partial" and m.get("wrt") is not None:
        return {"op": "/", "args": [args[0], m["wrt"]]}
    if op == "integral" and m.get("var") is not None:
        return {"op": "*", "args": [args[0], m["var"]]}
    return None


def _template_call_mark(name: str, decl: Any, bindings: Any) -> dict | None:
    """The unit provenance a load marks a call's expansion root with
    (:data:`TEMPLATE_CALL_KEY`), or ``None`` when the definition has neither a
    unit expression nor a fixed one."""
    if not _is_object(decl):
        return None
    units = decl.get("units")
    fixed = _fixed_unit_expr(decl)
    if units is None and fixed is None:
        return None
    return {
        "name": name,
        "defines": _definition_defines(name, decl),
        "params": list(decl.get("params") or []),
        "bindings": bindings if _is_object(bindings) else {},
        "units": units,
        "fixed": fixed,
    }


_MARK_TEMPLATE_ORIGINS: contextvars.ContextVar[bool] = contextvars.ContextVar(
    "_MARK_TEMPLATE_ORIGINS", default=False
)

#: The declared shapes of the shaped variables of the component whose
#: expressions :func:`expand_document` is expanding (name → index sets).
_COMPONENT_SHAPES: contextvars.ContextVar[dict[str, list[Any]] | None] = contextvars.ContextVar(
    "_COMPONENT_SHAPES", default=None
)


def _component_shapes(comp: dict) -> dict[str, list[Any]]:
    """Each variable of the raw component ``comp`` declared with a non-empty
    ``shape``, mapped to it. One of a subsystem, at any depth, is under its name
    from ``comp``, ``Inner.x``."""
    out: dict[str, list[Any]] = {}
    for section in ("variables", "species", "parameters"):
        reg = comp.get(section)
        if not _is_object(reg):
            continue
        for n, v in reg.items():
            shape = v.get("shape") if _is_object(v) else None
            if _is_array(shape) and shape:
                out[str(n)] = list(shape)
    for name, sub in (comp.get("subsystems") or {}).items():
        if _is_object(sub):
            out.update((f"{name}.{n}", shape) for n, shape in _component_shapes(sub).items())
    return out


def _unread_params(decl: Any) -> list[str]:
    """The parameters of the match-less definition ``decl`` whose name is no
    string anywhere in its ``body`` and no key of its ``where``
    (``operator_param_unread``, esm-spec §9.6.1)."""
    if not _is_object(decl) or decl.get("match") is not None:
        return []
    named: set[str] = set()

    def walk(v: Any) -> None:
        if isinstance(v, str):
            named.add(v)
        elif _is_array(v):
            for x in v:
                walk(x)
        elif _is_object(v):
            for x in v.values():
                walk(x)

    walk(decl.get("body"))
    where = decl.get("where")
    if _is_object(where):
        named.update(str(k) for k in where)
    return [p for p in decl.get("params") or [] if isinstance(p, str) and p not in named]


def _dead_shapes(decl: Any, bindings: Any) -> list[list[Any]]:
    """``[name, shape]`` for each shaped variable or array-valued ``faq`` that
    a binding of one of ``decl``'s unread parameters reads in a
    value position, as the elementwise lift reads a binding at the cell
    (esm-spec §9.6.11): a bare name, an ``index`` subscript, a reduction's body
    or filter, an operand of an elementwise operator."""
    shapes = _COMPONENT_SHAPES.get()
    if shapes is None or not _is_object(bindings):
        return []
    from .op_registry import resolve_alias, scalar_fn_names

    elementwise = scalar_fn_names() | {"ifelse"}
    out: list[list[Any]] = []
    seen: set[tuple[int, frozenset[str]]] = set()
    computed: set[tuple[str, ...]] = set()

    def walk(e: Any, bound: frozenset[str]) -> None:
        if isinstance(e, str):
            if e not in bound and e in shapes and not any(n == e for n, _ in out):
                out.append([e, shapes[e]])
            return
        if not _is_object(e):
            return
        key = (id(e), bound)
        if key in seen:
            return
        seen.add(key)
        op = e.get("op")
        args = e.get("args") if _is_array(e.get("args")) else []
        if op == "index":
            for a in args[1:]:
                walk(a, bound)
        elif op == "faq":
            ranges = e.get("ranges")
            if e.get("output_idx"):
                from .expr_walk import faq_output_axes

                if _is_object(ranges) and (axes := faq_output_axes(e["output_idx"], ranges)):
                    if tuple(axes) not in computed:
                        computed.add(tuple(axes))
                        out.append(["<faq>", axes])
                return
            inner = bound | frozenset(ranges.keys() if _is_object(ranges) else ())
            for k in ("expr", "filter"):
                if e.get(k) is not None:
                    walk(e[k], inner)
        elif isinstance(op, str):
            fn = e.get("fn") if op == "broadcast" and e.get("fn") else op
            if fn in elementwise or resolve_alias(fn) in elementwise:
                for a in args:
                    walk(a, bound)

    for p in _unread_params(decl):
        if p in bindings:
            walk(bindings[p], frozenset())
    return out


def _mark_argument(binding: Any) -> Any:
    """``binding`` with each anonymous array and array-valued ``faq`` in one of its
    value positions (itself, an operand of its elementwise operators, a subscript
    of an ``index``, or the body or filter of a reduction) marked as an
    argument's."""
    from .op_registry import resolve_alias, scalar_fn_names

    elementwise = scalar_fn_names() | {"ifelse"}
    memo: dict[int, Any] = {}

    def walk(e: Any) -> Any:
        if not _is_object(e):
            return e
        if id(e) not in memo:
            memo[id(e)] = marked(e)
        return memo[id(e)]

    def marked(e: dict) -> Any:
        op = e.get("op")
        literal = op == "const" and _is_array(e.get("value"))
        computed = op == "faq" and bool(e.get("output_idx"))
        if op == "reshape" or literal or computed:
            return e if e.get(TEMPLATE_ARGUMENT_KEY) else {**e, TEMPLATE_ARGUMENT_KEY: True}
        if op == "faq":
            parts = {k: walk(e[k]) for k in ("expr", "filter") if e.get(k) is not None}
            return {**e, **parts} if any(v is not e[k] for k, v in parts.items()) else e
        fn = e.get("fn") if op == "broadcast" and e.get("fn") else op
        whole = 1 if op == "index" else 0
        if op != "index" and not (
            isinstance(fn, str) and (fn in elementwise or resolve_alias(fn) in elementwise)
        ):
            return e
        args = [a if i < whole else walk(a) for i, a in enumerate(e.get("args") or [])]
        changed = any(new is not old for new, old in zip(args, e.get("args") or [], strict=True))
        return {**e, "args": args} if changed else e

    return walk(binding)


@contextlib.contextmanager
def marking_template_origins() -> Iterator[None]:
    """While active, :func:`expand_document` marks the root of each expansion
    it makes with its template's name (esm-spec §9.6.11: the elementwise lift
    applies only to an application, and this binding expands applications at
    load). Held by the typed load around its expansions; the public expansion,
    whose output is a document, never marks."""
    token = _MARK_TEMPLATE_ORIGINS.set(True)
    try:
        yield
    finally:
        _MARK_TEMPLATE_ORIGINS.reset(token)


def _mark_substituted_exponent(node: dict, mapped: dict) -> None:
    if node.get("op") != "^":
        return
    before, after = node.get("args"), mapped.get("args")
    if (
        isinstance(before, list)
        and isinstance(after, list)
        and len(before) == len(after) == 2
        and not isinstance(before[1], (int, float))
        and isinstance(after[1], (int, float))
    ):
        mapped["__esm_substituted_exponent"] = True


def _expand(
    node: Any,
    templates: dict,
    scope: str,
    should_expand,
    memo: dict[int, tuple] | None = None,
) -> Any:
    """Shared substitution engine behind :func:`_expand_all` (esm-spec
    §9.6.4 rule 2). Recursively rewrites ``apply_expression_template`` nodes by pure
    substitution, innermost-first: the bindings are expanded before the body is
    instantiated, and the instantiated body is re-expanded. ``should_expand`` is
    consulted once per reference, on the node AFTER its bindings are expanded, to
    decide whether to expand it here — :func:`_expand_all` passes
    ``lambda n: True`` (the unconditional ``Expand`` kernel, §9.6.4 rule 2); a
    reference ``should_expand`` declines is returned intact. Deterministic and
    sharing-preserving via an identity memo.

    The list / non-apply-dict / scalar recursion and its id-memoized,
    identity-preserving DAG rebuild are the shared combinator's job
    (:func:`json_walk._rewrite_json`, ``share=True``); this pass supplies only
    the innermost-first apply handling via the whole-node ``on_object`` hook. The
    combinator manages the memo, so the legacy ``memo`` parameter is accepted for
    signature stability but no longer threaded (top-level callers always pass
    ``None``)."""

    mark = _MARK_TEMPLATE_ORIGINS.get() and should_expand is _expand_everything
    # Each reference that expanded to a literal, by its id, with its source.
    literals: dict[int, tuple[dict, dict]] = {}
    sources: dict[int, tuple[Any, Any]] = {}

    def source_of(value: Any) -> Any:
        """``value`` with each marked expansion as the reference it came from:
        a body is instantiated with expanded bindings."""
        if isinstance(value, AppliedName):
            return value.template_source
        if not (_is_object(value) or _is_array(value)):
            return value
        if id(value) not in sources:
            if _is_array(value):
                source = [source_of(v) for v in value]
            elif TEMPLATE_SOURCE_KEY in value:
                source = value[TEMPLATE_SOURCE_KEY]
            else:
                known = value.get(TEMPLATE_LITERALS_KEY)
                source = {k: source_of(v) for k, v in value.items() if not k.startswith("__esm_")}
                for position, literal in (known or {}).items():
                    key, _, index = position.partition("/")
                    if index:
                        source[key][int(index)] = literal
                    else:
                        source[key] = literal
            sources[id(value)] = (value, source)
        return sources[id(value)][1]

    def literals_in(holder: dict) -> dict[str, dict]:
        """The source of each member of ``holder``, or item of a list that is
        one, that expanded to a literal, by its position."""
        found = {}
        for k, v in holder.items():
            if isinstance(holder.get("op"), str) and k not in _EXPR_SLOTS:
                continue
            if id(v) in literals:
                found[pointer_token(k)] = literals[id(v)][1]
            elif _is_array(v):
                found.update(
                    (f"{pointer_token(k)}/{i}", literals[id(item)][1])
                    for i, item in enumerate(v)
                    if id(item) in literals
                )
        return found

    def _on_object(node: dict, recurse) -> Any:
        if node.get("op") == APPLY_OP:
            # Innermost-first: expand references inside the bindings first.
            b = node.get("bindings")
            newnode = node
            if _is_object(b):
                nb = {}
                changed = False
                for k, v in b.items():
                    rv = recurse(v)
                    if mark:
                        rv = _mark_argument(rv)
                    if rv is not v:
                        changed = True
                    nb[k] = rv
                if changed:
                    newnode = {k: (nb if k == "bindings" else v) for k, v in node.items()}
            if should_expand(newnode):
                # Splice literal calls by reference so literals_in sees their
                # positions before recurse reuses the memoized expansions.
                application = newnode
                if mark and literals and _is_object(b):
                    bindings = {
                        k: v if id(v) in literals else newnode["bindings"][k] for k, v in b.items()
                    }
                    application = {**newnode, "bindings": bindings}
                body = _expand_apply(application, templates, scope)
                expanded = recurse(body)
                if mark:
                    call = _template_call_mark(
                        newnode["name"], templates.get(newnode["name"]), newnode.get("bindings")
                    )
                    if not isinstance(expanded, dict) and call is not None:
                        # A leaf cannot carry the unit record, and without it
                        # the call is typed by its body instead of its unit
                        # expression. Hold it in a one-operand `+`, which folds
                        # to the identity (esm-spec §4.2); the serializer
                        # writes the leaf back.
                        expanded = {"op": "+", "args": [expanded]}
                    dead = _dead_shapes(templates.get(newnode["name"]), newnode.get("bindings"))
                    source = source_of(node)
                    if isinstance(expanded, str):
                        if isinstance(expanded, AppliedName):
                            dead = [*(expanded.template_dead_shapes or ()), *dead]
                        expanded = AppliedName.mark(expanded, newnode["name"], dead or None, source)
                    elif isinstance(expanded, dict):
                        extra = {TEMPLATE_ORIGIN_KEY: newnode["name"], TEMPLATE_SOURCE_KEY: source}
                        if call is not None:
                            extra[TEMPLATE_CALL_KEY] = call
                        if dead:
                            inner = expanded.get(TEMPLATE_DEAD_SHAPES_KEY) or ()
                            extra[TEMPLATE_DEAD_SHAPES_KEY] = [*inner, *dead]
                        expanded = {**expanded, **extra}
                    else:
                        literals[id(node)] = (node, source)
                return expanded
            return newnode
        changed = False
        out = {}
        for k, v in node.items():
            # A mark holds references as they were written.
            rv = v if k.startswith("__esm_") else recurse(v)
            if mark and isinstance(node.get("op"), str) and k in _STRUCTURAL_SLOTS:
                # A range bound, a `reshape` extent: written as it stands.
                rv = _unmarked(rv)
            if rv is not v:
                changed = True
            out[k] = rv
        if changed and mark:
            _mark_substituted_exponent(node, out)
            found = literals_in(node) if literals else None
            if found:
                out[TEMPLATE_LITERALS_KEY] = found
        return out if changed else node

    return _rewrite_json(node, on_object=_on_object, share=True)


def _expand_everything(_node: dict) -> bool:
    """The :func:`_expand_all` policy: every reference expands."""
    return True


def _expand_all(
    node: Any, templates: dict, scope: str, memo: dict[int, tuple] | None = None
) -> Any:
    """Fully expand EVERY ``apply_expression_template`` node in ``node`` by pure
    substitution to a fixpoint (innermost-first: bindings are expanded before
    the body is instantiated, and the instantiated body is re-expanded). This is
    the per-registry kernel of the public :func:`expand_document` /
    :func:`Expand` function (esm-spec §9.6.4 rule 2). Deterministic and
    sharing-preserving."""
    return _expand(node, templates, scope, _expand_everything, memo)


class _Lowering:
    """One component's rewrite state (esm-spec §9.6.3, §9.6.4 rule 3):
    ``named`` — every template declaration keyed by name (the registry
    references resolve against; rule 3 adds its variants here);
    ``match_rules`` — the auto-applied rules pre-sorted into §9.6.3 selection
    order; ``shape_env`` — the component's static shape environment
    (:func:`_component_shape_env`) for ``where`` constraints; ``enums`` — the
    document's ``enums`` block, for the per-instance ``enum`` lowering of rule
    3; ``scope`` — the component's diagnostic scope; ``depth`` — the rewrite
    depth of each reference a firing wrote (the pass that wrote it), keyed by
    node identity as ``id -> (node, depth)`` (a reference the author wrote has
    depth 0 and no entry). This is also everything needed to rewrite a coupling
    ``variable_map`` transform against the RECEIVING component (esm-spec
    §10.4)."""

    __slots__ = (
        "named",
        "match_rules",
        "call_rules",
        "arities",
        "mounted_only",
        "subsystems",
        "around",
        "path",
        "own",
        "home",
        "mounted",
        "views",
        "shape_env",
        "enums",
        "scope",
        "depth",
        "declared",
    )

    def __init__(
        self,
        named: dict,
        match_rules: list,
        shape_env: dict,
        enums: Any,
        scope: str,
        call_rules: dict[str, list] | None = None,
        arities: dict[str, set[int]] | None = None,
        mounted_only: frozenset[str] = frozenset(),
    ) -> None:
        self.named = named
        self.match_rules = match_rules
        # Match-less definitions by the defined operator they define, each list
        # in §9.6.3 selection order (esm 2.4.0 calls by operator name).
        self.call_rules = call_rules or {}
        # Operand counts the definitions of each defined operator take
        # (esm-spec §9.6.12 "Arity").
        self.arities = arities or {}
        # Registry entries only subsystems contributed and that are not in scope
        # here: reached by their own subsystem's references, never by a call.
        self.mounted_only = mounted_only
        # Per subsystem of this component with a state of its own (its path below
        # the component), the state its expressions are rewritten with.
        self.subsystems: dict[str, _Lowering] = {}
        # The entries the component owns, each with its declaration order. For a
        # subsystem's state: the state around it, its path, and whether it was
        # mounted from a file, where its own definitions have already been
        # applied (esm-spec §4.7).
        self.own: dict[str, int] = {}
        self.around: _Lowering | None = None
        self.path = ""
        self.mounted = False
        # The path of the innermost owner of definitions among those in scope.
        self.home = ""
        self.views: dict[str, _Lowering] = {}
        self.shape_env = shape_env
        self.enums = enums
        self.scope = scope
        self.depth: dict[int, tuple[Any, int]] = {}
        # Every name the component or a subsystem below it declares.
        self.declared: frozenset[str] = frozenset()

    def scope_at(self, path: str) -> _Lowering:
        """The state the subsystem path ``path`` is rewritten with: that of the
        innermost subsystem on it that has one, else this one."""
        while path:
            if path in self.subsystems:
                return self.subsystems[path]
            path = path.rpartition(".")[0]
        return self

    def body_scope(self, name: str) -> tuple[_Lowering, _Lowering]:
        """The state the body of the entry ``name`` is rewritten with when it is
        used here, and that of the entry's owner. It is this state (esm-spec
        §9.6.4 rule 3), except that the definitions of a mounted component
        between here and the owner do not apply: they had their turn in that
        component's own file. An entry only a subsystem below owns is read
        there."""
        s = self
        rules = self
        while s.around is not None:
            if name in s.own:
                return self._with_definitions_of(rules), s
            if s.mounted:
                rules = s.around
            s = s.around
        if name in s.mounted_only:
            below = next(sub for sub in s.subsystems.values() if name in sub.own)
            return below, below
        return self._with_definitions_of(rules), s

    def _with_definitions_of(self, rules: _Lowering) -> _Lowering:
        """This state's declarations with the definitions of ``rules``, a state
        around it."""
        if rules is self:
            return self
        view = self.views.get(rules.path)
        if view is None:
            view = copy.copy(rules)
            view.shape_env, view.path, view.views = self.shape_env, self.path, {}
            self.views[rules.path] = view
        return view

    def depth_of(self, node: Any) -> int | None:
        hit = self.depth.get(id(node))
        return None if hit is None else hit[1]

    def set_depth(self, node: Any, d: int) -> None:
        self.depth[id(node)] = (node, d)


def _captures_leaf_body(
    L: _Lowering, rule: MatchRule, bv: _BodyView | None, bound: frozenset[str]
) -> bool:
    """Whether the body of ``rule`` is just the name of a variable, and a loop
    around the fired node may bind that name (``bound``, where the body ``bv``
    views may give a loop its name by a parameter)."""
    name = rule.body
    if not isinstance(name, str) or name not in L.declared or name in rule.params:
        return False
    return name in bound or (bv is not None and not bound.isdisjoint(bv.params))


def _rule_reference(rule: MatchRule, captured: dict, keep_leaf: bool = False) -> Any:
    """What a firing of ``rule`` writes in place of the matched node (esm-spec
    §9.6.3 constraint 7): a reference to the rule bound to what the match
    captured, a parameter the match never bound being bound to its own name. A
    rule whose body is a single leaf writes the leaf (for one of its
    parameters, what that parameter bound): there is no body to share.
    ``keep_leaf`` writes the reference all the same, for the check of captured
    names (:mod:`earthsci_ast.called_bodies`)."""
    body = rule.body
    if not (keep_leaf or _is_object(body) or _is_array(body)):
        if isinstance(body, str) and body in rule.params:
            return captured.get(body, body)
        return body
    b = {p: captured.get(p, p) for p in rule.param_list}
    return {"op": APPLY_OP, "args": [], "name": rule.name, "bindings": b}


# Maximum rewrite depth (esm-spec §9.6.3/§9.6.4 rule 3, diagnostic
# ``rewrite_rule_nonterminating``): a rewrite made in pass ``p`` has depth
# ``p``, and one deeper than this rejects the file. Pinned identically across
# all bindings so the accept/reject decision is byte-identical everywhere.
MAX_REWRITE_PASSES = 64


def _rewrite_pass(
    node: Any,
    L: _Lowering,
    pass_no: int,
    last: list,
    bv: _BodyView | None = None,
    memo: dict[tuple, tuple] | None = None,
    bound: frozenset[str] = frozenset(),
) -> tuple:
    """One pre-order (outermost-first) rewrite pass over ``node`` (esm-spec
    §9.6.3). At each object node the first rule in ``L.match_rules`` (highest
    ``priority`` first, ties by declaration order) whose ``match`` pattern
    matches the node AND whose ``where`` constraints hold fires; constraint
    filtering is part of match eligibility (§9.6.3 constraint 2). A firing
    writes a reference to the rule (:func:`_rule_reference`, constraint 7),
    recorded in ``L.depth`` at depth ``pass_no``, and the walk does not descend
    into it during this pass. At a reference — authored or written — no pattern
    matches (§9.6.4 rule 4), but the walk descends into the values of its
    ``bindings``, which are expressions of the call site. ``bv`` is the
    template-body view when ``node`` is a template body being rewritten for one
    instance (§9.6.4 rule 3), ``None`` at a component's expression positions.
    ``bound`` holds the loop symbols in scope at ``node`` (§4.3, "Shadowing").
    Returns ``(new_node, changed)``; ``last`` (a one-element list) records the
    name of the last rule that fired, for the non-convergence diagnostic.

    The pass is IDENTITY-PRESERVING (an unchanged subtree is returned as the
    same object) and MEMOIZED on node identity via ``memo`` (one dict per
    pass) and ``bound``: a subtree shared under many parents is rewritten once
    under the same loop symbols. The memo stores ``(node, new_node, changed)``
    tuples so ids are not recycled mid-pass.
    """
    if memo is None:
        memo = {}
    key = (id(node), bound)
    if _is_array(node):
        hit = memo.get(key)
        if hit is not None:
            return hit[1], hit[2]
        changed = False
        out: Any = []
        for c in node:
            nc, ch = _rewrite_pass(c, L, pass_no, last, bv, memo, bound)
            out.append(nc)
            changed = changed or ch
        if not changed:
            out = node  # identity-preserving
        memo[key] = (node, out, changed)
        return out, changed
    if not _is_object(node):
        return node, False
    hit = memo.get(key)
    if hit is not None:
        return hit[1], hit[2]
    if node.get("op") == APPLY_OP:
        # esm-spec §9.6.4 rule 4: a reference is a leaf for matching; the walk
        # descends into the values of its ``bindings`` only.
        b = node.get("bindings")
        if not _is_object(b):
            memo[key] = (node, node, False)
            return node, False
        nb = {}
        changed = False
        for k, v in b.items():
            nv, ch = _rewrite_pass(v, L, pass_no, last, bv, memo, bound)
            nb[k] = nv
            changed = changed or ch
        if not changed:
            memo[key] = (node, node, False)
            return node, False
        nn = {k: (nb if k == "bindings" else v) for k, v in node.items()}
        d = L.depth_of(node)
        if d is not None:
            L.set_depth(nn, d)  # the same reference, rebuilt
        memo[key] = (node, nn, True)
        return nn, True
    win, binds = _select_definition(L, node, bv, bound)
    if win is not None:
        last[0] = win.name
        r = _rule_reference(win, binds, _captures_leaf_body(L, win, bv, bound))
        if _is_object(r) and r.get("op") == APPLY_OP:
            L.set_depth(r, pass_no)
        memo[key] = (node, r, True)
        return r, True
    # No rule fired here — descend into children.
    changed = False
    out = {}
    for k, v, inner in _bound_children(node, bound, bv):
        nv, ch = _rewrite_pass(v, L, pass_no, last, bv, memo, inner)
        out[k] = nv
        changed = changed or ch
    if not changed:
        out = node  # identity-preserving
    memo[key] = (node, out, changed)
    return out, changed


def _select_definition(L: _Lowering, n: dict, bv: _BodyView | None, bound: frozenset[str]) -> tuple:
    """The definition that resolves node ``n`` (esm-spec §9.6.3 constraint 2,
    §9.6.12): among the ``match`` rules whose pattern matches and the
    match-less definitions of the defined operator ``n`` calls that take its
    operands, those whose ``where`` holds, the first in :func:`_selection_key`
    order. ``bound`` holds the loop symbols in scope at ``n``. Returns ``(rule, bindings)`` or ``(None, None)``."""

    def captured(rule: MatchRule) -> dict | None:
        not_read: set[str] = set()
        b = _match(rule.pattern, n, rule.params, bv, bound, not_read)
        holds = b is not None and _where_satisfied(rule.where_c, b, L.shape_env, bv, not_read)
        return b if holds else None

    best = None
    bestb = None
    for rule in L.match_rules:
        b = captured(rule)
        if b is not None:
            best, bestb = rule, b
            break
    op = n.get("op")
    calls = L.call_rules.get(op) if isinstance(op, str) and op else None
    if calls and _only_op_args(n):
        for rule in calls:
            if best is not None and _selection_key(best) < _selection_key(rule):
                break
            b = captured(rule)
            if b is not None:
                best, bestb = rule, b
                break
    return best, bestb


def _check_call_arity(node: Any, L: _Lowering, scope: str) -> None:
    """esm-spec §9.6.12 "Arity": a call of a defined operator ``N`` that
    survives the fixpoint, when definitions of ``N`` are in scope and none takes
    the call's operand count, is ``operator_arity_mismatch`` at load. A name
    with no definition in scope is a placeholder, whatever its arity."""
    if not L.arities:
        return

    def _visit(n: dict, _path: str) -> None:
        op = n.get("op")
        if not isinstance(op, str):
            return
        counts = L.arities.get(op)
        if counts is None or _is_core_op(op):
            return
        args = n.get("args")
        k = len(args) if _is_array(args) else 0
        if k in counts:
            return
        raise ExpressionTemplateError(
            OPERATOR_ARITY_MISMATCH,
            f"{scope}: a call of the defined operator '{op}' carries {k} operand(s), but "
            f"its definitions in scope take {', '.join(str(c) for c in sorted(counts))} "
            "(esm-spec §9.6.12)",
        )

    _walk_json(node, on_obj=_visit, dedup=True)


def _show_names(x: Any) -> str:
    """A list of names as a diagnostic prints it (``["x", "y"]``)."""
    if isinstance(x, list):
        return "[" + ", ".join(_show_names(v) for v in x) + "]"
    if isinstance(x, str):
        return json.dumps(x, ensure_ascii=False)
    return str(x)


def _where_reason(whr: Any, b: dict, shape_env: dict) -> str:
    """Why a definition's ``where`` did not hold for the operands ``b``."""
    if whr is None:
        return "holds (the definition was not selected)"
    for p, c in whr.items():
        want = c.get("shape") if _is_object(c) else None
        got = b.get(str(p))
        if isinstance(got, str):
            shp = shape_env.get(got)
            shown = "none" if shp is None else _show_names(shp)
            what = f"('{got}') has declared shape {shown}"
        else:
            what = "is not a bare variable"
        return f"{p}.shape = {_show_names(want)} fails: the operand bound to {p} {what}"
    return "fails"


def explain_unresolved_call(call: Any, registry: Any, shape_env: dict | None = None) -> str:
    """The ``unlowered_operator`` explanation of esm-spec §9.6.6 for an
    unresolved call ``call`` (raw JSON) of a defined operator: every definition
    of it in ``registry`` (name -> raw entry), sorted by name, with the reason
    it was not eligible there — its ``match`` did not match, its ``where``
    failed (naming the constraint), or its arity or call shape differed. With
    no definition of the operator in ``registry``: a placeholder."""
    if not _is_object(call):
        return ""
    op = call.get("op")
    if not isinstance(op, str):
        return ""
    # esm-spec §9.6.12: emit and flatten keep only the definitions a reference
    # reaches, so an unreferenced definition is no longer here to list.
    note = "; definitions no reference reached were removed by emit and flatten and are not listed"
    placeholder = f"no definition of '{op}' is in scope (a placeholder){note}"
    if not _is_object(registry):
        return placeholder
    shape_env = shape_env or {}
    args = call.get("args")
    k = len(args) if _is_array(args) else 0
    lines: list[str] = []
    for name in sorted(str(n) for n in registry):
        decl = registry[name]
        if not _is_object(decl):
            continue
        params = [str(x) for x in decl.get("params") or []]
        m = decl.get("match")
        if m is not None:
            if _match_root_op(decl) != op:
                continue
            b = _match(m, call, set(params))
            if b is None:
                lines.append(f"'{name}': its match does not match the call")
                continue
            reason = _where_reason(decl.get("where"), b, shape_env)
            lines.append(f"'{name}': its where constraint {reason}")
        else:
            if _definition_defines(name, decl) != op:
                continue
            if _is_reference_only(decl):
                lines.append(
                    f"'{name}': reference-only, reached by explicit references, never by a call"
                )
            elif len(params) != k:
                lines.append(f"'{name}': takes {len(params)} operand(s), the call carries {k}")
            elif not _only_op_args(call):
                extra = sorted(str(x) for x in call if str(x) not in ("op", "args"))
                lines.append(
                    f"'{name}': has no match, so it binds operands only, and the call "
                    f"carries {', '.join(extra)}"
                )
            else:
                b = dict(zip(params, args or []))
                reason = _where_reason(decl.get("where"), b, shape_env)
                lines.append(f"'{name}': its where constraint {reason}")
    if not lines:
        return placeholder
    return f"definitions of '{op}' in scope: " + "; ".join(lines) + note


def _rewrite_to_fixpoint(
    node: Any, L: _Lowering, scope: str, bv: _BodyView | None = None
) -> tuple[Any, int]:
    """Drive :func:`_rewrite_pass` to a fixpoint (esm-spec §9.6.3): repeat
    pre-order passes until a pass performs zero rewrites. A rewrite made in
    pass ``p`` has depth ``p``; one whose depth would exceed
    ``MAX_REWRITE_PASSES`` rejects the file with ``rewrite_rule_nonterminating``
    (§9.6.4 rule 3, "Rewrite depth"), so 64 productive passes are accepted and
    a 65th is not. This bound — not a static check — is the authoritative
    termination guard. Returns ``(rewritten node, productive passes)``."""
    last = [""]
    current = node
    for pass_no in range(1, MAX_REWRITE_PASSES + 2):
        # Fresh identity memo per pass: rewriting is pure within one pass, but a
        # node's fate can change between passes.
        current, changed = _rewrite_pass(current, L, pass_no, last, bv, {})
        if not changed:
            return current, pass_no - 1  # fixpoint reached
    raise ExpressionTemplateError(
        REWRITE_RULE_NONTERMINATING,
        f"{scope}: expression-template rewriting did not converge within "
        f"MAX_REWRITE_PASSES={MAX_REWRITE_PASSES} passes (last rule fired "
        f"'{last[0]}'). A `match` rule likely re-introduces its own pattern "
        "(esm-spec §9.6.3).",
    )


def _find_apply_paths(view: Any, path: str = "") -> list[str]:
    hits: list[str] = []

    def _visit(node: dict, p: str) -> None:
        if node.get("op") == APPLY_OP:
            hits.append(p)

    # dedup: the post-expansion leftover scan runs over a shared DAG (see
    # _substitute); each unique node is checked once. Leftover applies can only
    # live in never-rewritten (hence unshared) regions, so the reported path
    # list is unchanged.
    _walk_json(view, on_obj=_visit, path=path, dedup=True)
    return hits


def reject_expression_templates_pre_v04(view: Any) -> None:
    """Reject template constructs in files declaring esm < 0.4.0.

    Mirrors the equivalent TS / Julia / Rust / Go checks for
    cross-binding-uniform diagnostics.
    """
    if not _is_object(view):
        return
    esm = view.get("esm")
    if not isinstance(esm, str):
        return
    m = re.match(r"^(\d+)\.(\d+)\.(\d+)$", esm)
    if not m:
        return
    major, minor = int(m.group(1)), int(m.group(2))
    if not (major == 0 and minor < 4):
        return

    offences: list[str] = []
    for compkind in ("models", "reaction_systems"):
        comps = view.get(compkind)
        if not _is_object(comps):
            continue
        for cname, comp in comps.items():
            if _is_object(comp) and "operators" in comp:
                offences.append(f"/{compkind}/{pointer_token(cname)}/operators")
    offences.extend(_find_apply_paths(view))

    if offences:
        raise ExpressionTemplateError(
            OPERATOR_VERSION_TOO_OLD,
            f"operators / apply_operator require esm >= "
            f"0.4.0; file declares {esm}. Offending paths: {', '.join(offences)}",
        )


def _has_template_machinery(file: dict) -> bool:
    """True if the document carries anything the §9.6.3 engine must process: a
    NON-EMPTY ``operators`` block on any component or on any of its subsystems,
    at any depth (so match-less named fragments and `where`-carrying rules are
    still validated / composed at load, even absent an explicit invocation, and
    an inline subsystem's calls resolve to its own definitions), or any
    ``apply_operator`` op anywhere. Mirrors the Julia reference
    ``_has_template_machinery`` so the accept/validate decision is identical
    across bindings."""

    def _has_block(comp: Any) -> bool:
        if not _is_object(comp):
            return False
        tplraw = comp.get("operators")
        if _is_object(tplraw) and len(tplraw) > 0:
            return True
        subs = comp.get("subsystems")
        return _is_object(subs) and any(_has_block(sub) for sub in subs.values())

    for compkind in ("models", "reaction_systems"):
        comps = file.get(compkind)
        if _is_object(comps) and any(_has_block(comp) for comp in comps.values()):
            return True
    return bool(_find_apply_paths(file))


def _mark_subsystem_owned(comp: dict, L: _Lowering) -> dict:
    """esm-spec §9.6.1 / §9.6.4 rule 5: an entry only subsystems own (hoisted
    from a mounted or authored subsystem's block) is written on the component as
    ``reference_only``, so the written document's registry makes it no callable
    definition there and emit → load is a fixed point. A subsystem's ``match``
    rule that no reference names has fired wherever it fires, and is dropped:
    on the component it would be a rule of the component. In place."""
    if not L.mounted_only:
        return comp
    block = comp.get("operators")
    if not _is_object(block):
        return comp
    for n in L.mounted_only:
        d = block.get(n)
        if not _is_object(d) or _is_reference_only(d):
            continue
        if d.get("match") is not None:
            del block[n]
            continue
        nd = dict(d)
        nd["reference_only"] = True
        block[n] = nd
        if n in L.named:
            L.named[n] = nd
    return comp


def _component_registry(
    comp: dict,
    scope: str,
    iset_names: set,
    mounted_only: frozenset[str] = frozenset(),
    own: dict[str, int] | None = None,
) -> tuple[dict, list, dict, dict[str, list], dict[str, set[int]]]:
    """Build one component's rewrite registry from its ``operators`` block: the
    validated + body-CHECKED named-definition dict, the pre-sorted
    ``match``-rule list (with registered ``where`` constraints resolved against
    ``iset_names``), the static shape environment for ``where`` evaluation
    (esm-spec §9.6.1), the call rules by defined operator and the arity table
    (esm-spec §9.6.12). A component without a block yields
    ``({}, [], shape_env, {}, {})``.

    esm 2.4.0 (esm-spec §9.6.12): every definition records the defined operator
    it defines — an entry without ``defines`` is replaced, in the component's
    block too, by a copy carrying the inferred one — and a definition defining
    a core operator's name is ``operator_defines_core_op``.
    """
    shape_env = _component_shape_env(comp)
    tplraw = comp.get("operators")
    templates: dict[str, Any] = {}
    match_rules: list = []
    call_rules: dict[str, list] = {}
    arities: dict[str, set[int]] = {}
    if _is_object(tplraw):
        for tname, tdecl in tplraw.items():
            templates[tname] = tdecl
        _validate_templates(templates, scope)
        # Registration-time body CHECKING (esm-spec §9.7.3, Option B): validate
        # the body-reference DAG (acyclic, depth-bounded, references resolve to
        # match-less templates). Bodies are NOT inlined — references are
        # preserved (§9.6.4).
        _compose_template_bodies(templates, scope)
        for tname in list(templates):
            decl0 = templates[tname]
            _check_defines_not_core(tname, decl0, scope)
            decl = _with_defines(tname, decl0)
            if decl is not decl0:
                templates[tname] = decl
                tplraw[tname] = decl
        match_rules, call_rules, arities = _build_match_rules(
            templates, scope, iset_names, mounted_only, None if own is None else [own]
        )
    return templates, match_rules, shape_env, call_rules, arities


def _transform_subsystem(entry: dict) -> str:
    """The subsystem path, below the receiving component, of the variable the
    ``variable_map`` entry ``entry`` writes (``""`` for the component's own)."""
    return ".".join(entry["to"].split(".")[1:-1])


def _subsystem_at(comp: dict, path: str) -> dict:
    """The subsystem of ``comp`` at the dotted ``path``, or the innermost one on
    it that is there."""
    for name in filter(None, path.split(".")):
        sub = (comp.get("subsystems") or {}).get(name)
        if not _is_object(sub):
            break
        comp = sub
    return comp


def _declared_names(comp: dict) -> set[str]:
    """The variables, species and parameters the component ``comp`` declares."""
    blocks = (comp.get(k) for k in ("variables", "species", "parameters"))
    return {str(n) for block in blocks if _is_object(block) for n in block}


def _names_declared_below(comp: dict) -> frozenset[str]:
    """The names the component ``comp`` and its subsystems at any depth declare."""
    subs = comp.get("subsystems")
    below = (s for s in subs.values() if _is_object(s)) if _is_object(subs) else ()
    return frozenset(_declared_names(comp)).union(*map(_names_declared_below, below))


def _variable_map_transforms(out: dict) -> Iterator[tuple[int, dict, str]]:
    """Each ``variable_map`` coupling entry of ``out`` whose ``transform`` is an
    expression object, as ``(index, entry, receiving component name)``: the
    component named by the first dot-segment of the entry's ``to``."""
    coupling = out.get("coupling")
    if not _is_array(coupling):
        return
    for idx, entry in enumerate(coupling):
        if not _is_object(entry) or entry.get("type") != "variable_map":
            continue
        if not _is_object(entry.get("transform")):
            continue
        to_ref = entry.get("to")
        if not isinstance(to_ref, str) or not to_ref:
            continue
        yield idx, entry, to_ref.split(".", 1)[0]


def awaits_mount(component: Any) -> bool:
    """Whether ``component`` is a ``{ref}`` mount or holds one as a subsystem at
    any depth. Its registry is complete only once that mount resolves, so the
    coupling transforms it receives resolve then (esm-spec §10.4)."""
    if not _is_object(component):
        return False
    subs = component.get("subsystems")
    return "ref" in component or (_is_object(subs) and any(map(awaits_mount, subs.values())))


def library_bound_components(root: Any) -> set[str]:
    """The top-level components a ``coupling_import`` entry of ``root`` binds a
    role to. The library's edges are expanded at flatten and their transforms
    resolve there (esm-spec §10.4), so each such component keeps every
    definition it can be asked for."""
    coupling = root.get("coupling") if _is_object(root) else None
    return {
        actual.split(".", 1)[0]
        for entry in (coupling if _is_array(coupling) else [])
        if _is_object(entry) and entry.get("type") == "coupling_import"
        for actual in (entry.get("bind") or {}).values()
        if isinstance(actual, str)
    }


#: The post-expansion validator skips ``expression_templates`` blocks: those
#: hold pre-substitution trees where a param may legally occupy a scalar field
#: (a makearray bound); enforcement is on the expanded form only.
_EXPR_TEMPLATES_SKIP = frozenset({"operators"})


def reject_negative_index_set_sizes(index_sets: Any) -> None:
    """Refuse an ``interval`` index set whose ``size`` is a negative integer with
    ``index_set_size_negative`` (esm-spec §9.7.6 "Index-set size"). A size of 0 is
    an empty set; one that has not folded to an integer is not checked."""
    if not _is_object(index_sets):
        return
    for name, decl in index_sets.items():
        size = decl.get("size") if _is_object(decl) else None
        if isinstance(size, int) and not isinstance(size, bool) and size < 0:
            raise ExpressionTemplateError(
                INDEX_SET_SIZE_NEGATIVE,
                f"/index_sets/{pointer_token(name)}/size: index set '{name}' has size "
                f"{size}; an interval has 0 or more members (esm-spec §9.7.6)",
            )


def _reject_negative_index_set_sizes_in_document(doc: Any) -> None:
    """:func:`reject_negative_index_set_sizes` on a lowered document. A root
    operator library is checked where its metaparameters close, which knows
    whether the load is generic (``template_imports``)."""
    if "operators" not in doc:
        reject_negative_index_set_sizes(doc.get("index_sets"))


def _validate_makearray_regions(x: Any, path: str = "") -> None:
    """Post-expansion validator (esm-spec §4.3.2 / §9.6.4): every ``makearray``
    region bound pair ``[start, stop]`` on the expanded, metaparameter-folded
    tree must satisfy ``stop >= start - 1``, and a non-empty region must start
    at 1 or later on every axis (``makearray_region_out_of_range``). ``stop == start - 1`` is the
    canonical EMPTY bound — the region covers no elements (the spelling an
    interior region like ``[2, N-1]`` folds to at the minimum admissible extent
    ``N = 2``). ``stop < start - 1`` is INVERTED and rejected with
    ``makearray_region_inverted``: almost always an authoring bug (an interior
    stencil instantiated below its minimum extent, e.g. ``[2, N-1]`` at ``N = 1``
    folding to ``[2, 0]``), and silently treating it as empty would hide the
    defect. Template bodies are skipped — pre-substitution bounds may legally
    carry metaparameter names; only concrete integer pairs are checked."""

    def _check(node: dict, p: str) -> None:
        if node.get("op") != "makearray":
            return
        regions = node.get("regions")
        if not _is_array(regions):
            return
        for ri, region in enumerate(regions):
            if not _is_array(region):
                continue
            # Every pair folded to integers: the region is known non-empty or
            # empty. A still-open bound is checked once it folds.
            folded: list[tuple[int, int]] = []
            for di, bounds in enumerate(region):
                if not (_is_array(bounds) and len(bounds) == 2):
                    continue
                lo, hi = bounds[0], bounds[1]
                if not (
                    isinstance(lo, int)
                    and not isinstance(lo, bool)
                    and isinstance(hi, int)
                    and not isinstance(hi, bool)
                ):
                    continue
                if hi < lo - 1:
                    raise ExpressionTemplateError(
                        MAKEARRAY_REGION_INVERTED,
                        f"{p}: makearray regions[{ri}] dimension {di} "
                        f"bound pair [{lo}, {hi}] is inverted (stop < "
                        "start - 1). An empty bound is spelled "
                        "[start, start-1] and contributes no elements "
                        "(esm-spec §4.3.2); a further-inverted pair is an "
                        "authoring error — e.g. an interior stencil region "
                        "[2, N-1] instantiated at N below the scheme's "
                        "minimum extent (§9.6.8).",
                    )
                folded.append((lo, hi))
            if len(folded) != len(region) or any(hi < lo for lo, hi in folded):
                continue
            for di, (lo, hi) in enumerate(folded):
                if lo < 1:
                    raise ExpressionTemplateError(
                        MAKEARRAY_REGION_OUT_OF_RANGE,
                        f"{p}: makearray regions[{ri}] dimension {di} "
                        f"bound pair [{lo}, {hi}] starts below 1. Region "
                        "positions are absolute and 1-based, so a non-empty "
                        "region must start at 1 or later (esm-spec §4.3.2).",
                    )

    # dedup: runs on the expanded (possibly shared-DAG) form; a defect node
    # shared under many parents raises once, at its first pre-order path —
    # identical to the unshared behavior.
    _walk_json(x, on_obj=_check, skip_keys=_EXPR_TEMPLATES_SKIP, path=path, dedup=True)


# ---------------------------------------------------------------------------
# Reference-aware validation discharge (esm-spec §9.6.9, Option B)
# ---------------------------------------------------------------------------


def _validate_makearray_regions_in_registries(registries: Any) -> None:
    """esm-spec §9.6.9: ``makearray_region_inverted`` (and
    ``makearray_region_out_of_range``) is discharged at
    registration on the composed, metaparameter-folded template bodies — region
    bounds cannot carry template params (they are metaparameter expressions,
    §9.7.6), so the check is instantiation-independent. Every retained template
    body (match and match-less, and every variant rule 3 added) is validated
    directly; its region bounds are already concrete integers. ``registries``
    iterates the per-component named-template dicts."""
    for templates in registries:
        for tname, decl in templates.items():
            body = decl.get("body") if _is_object(decl) else None
            if body is not None:
                _validate_makearray_regions(body, f"operators.{tname}/body")


def lower_expression_templates(file: dict) -> dict:
    """The public load-time rewrite pass: :func:`_lower_expression_templates_kept`
    with every private :data:`FIXED_UNITS_KEY` it wrote removed, so the
    returned document carries no load provenance the schema refuses (the
    ``ExpressionTemplate`` definition admits no additional property). The
    load path, whose unit checker reads the kept expression, calls
    :func:`_lower_expression_templates_kept` itself."""
    out = _lower_expression_templates_kept(file)
    if _is_object(out):
        _strip_fixed_units(out)
    return out


def _strip_fixed_units(node: dict) -> None:
    """Strip private fields only from declarations in operator registries."""
    stack = [node]
    while stack:
        component = stack.pop()
        if not _is_object(component):
            continue
        operators = component.get("operators")
        if _is_object(operators):
            for name, decl in operators.items():
                operators[name] = _without_private_keys(decl)
        for section in ("models", "reaction_systems", "subsystems"):
            children = component.get(section)
            if _is_object(children):
                stack.extend(children.values())


def _lower_expression_templates_kept(file: dict) -> dict:
    """Run the load-time rewrite fixpoint (esm-spec §9.6.3) over `file`,
    Option B (reference-preserving, esm-spec §9.6.4).

    Per component, an outermost-first / priority-ordered / bounded-fixpoint
    rewrite (:func:`_rewrite_to_fixpoint`) fires the component's ``match``
    rewrite rules; each firing writes a reference to its rule (esm-spec §9.6.3
    constraint 7) and references survive (§9.6.4 rule 4). Coupling
    ``variable_map`` transforms are rewritten with the receiving component's
    rules. Then the rules apply inside the bodies of the templates the
    references reach, once per template instance (§9.6.4 rule 3,
    :func:`earthsci_ast.template_instances.apply_rule3`), which may rewrite a
    body in place, add ``<name>.variant<k>`` entries, and materialize the
    referenced rules without ``match``. The per-component
    ``expression_templates`` blocks are RETAINED — emit materializes them
    (§9.6.4 rule 5) and :func:`expand_document` consumes them. Returns a new
    dict (does not mutate input). A rewrite deeper than ``MAX_REWRITE_PASSES``
    (counted through template bodies) is ``rewrite_rule_nonterminating``; call
    sites are checked for unknown template / bindings mismatch (§9.6.9).

    Pre-condition: the input has been schema-validated.
    """
    from .called_bodies import CalledBodies
    from .parse import wire_old_spellings
    from .template_instances import apply_rule3

    # Old spellings (esm-spec §9.6.12) when the caller skipped the wire boundary.
    file = wire_old_spellings(file)
    reject_expression_templates_pre_v04(file)

    if not _is_object(file):
        return file

    out = copy.deepcopy(file)
    # Nothing to do unless something triggers the engine: an explicit apply op
    # somewhere, or a component declaring a non-empty ``expression_templates``
    # block (so a match-less fragment or a `where`-carrying rule is still
    # validated / body-checked at load — mirrors the Julia reference gate).
    if not _has_template_machinery(out):
        # No expansion to run, but the §9.6.4 expanded-form validators still
        # apply — the raw tree IS the expanded form.
        _reject_negative_index_set_sizes_in_document(out)
        _validate_makearray_regions(out)
        return out

    # The consuming document's merged index_sets registry (post-§9.7.5): the
    # namespace `where` shape constraints resolve against at registration
    # (esm-spec §9.6.1 — `template_constraint_unknown_index_set` for a name not
    # declared here).
    iset_names: set = set()
    isets_raw = out.get("index_sets")
    if _is_object(isets_raw):
        iset_names = {str(k) for k in isets_raw.keys()}
    enums = out.get("enums")

    # Per-component rewrite state, kept so top-level coupling transforms can be
    # rewritten in the RECEIVING component's context, and so rule 3 runs after
    # every expression position (and transform) reached its fixpoint. Lookup
    # by component name: models first, then reaction systems.
    lowerings: list[tuple[dict, _Lowering, list]] = []
    by_name: dict[str, int] = {}
    for compkind in ("models", "reaction_systems"):
        comps = out.get(compkind)
        if not _is_object(comps):
            continue
        for cname, comp in comps.items():
            if not _is_object(comp):
                continue
            cscope = f"{compkind}.{cname}"
            # A subsystem carrying its own block (a mounted leaf's, or an
            # authored one) joins this component's registry here (esm-spec
            # §9.6.4 rule 1), bodies unchanged.
            mounted_only, own, owned, renames = _hoist_mounted_templates(comp, str(cname))
            for _idx, entry, receiver in _variable_map_transforms(out):
                rn = renames.get(_transform_subsystem(entry)) if receiver == cname else None
                if rn and cname not in by_name:
                    entry["transform"] = _rename_apply_refs(entry["transform"], rn)
            templates, match_rules, shape_env, call_rules, arities = _component_registry(
                comp, cscope, iset_names, mounted_only, own
            )
            L = _Lowering(
                templates, match_rules, shape_env, enums, cscope, call_rules, arities, mounted_only
            )
            L.own = own or {}
            L.declared = _names_declared_below(comp)
            _open_subsystem_scopes(L, comp, owned, iset_names)
            for fields, k, at, fscope in scoped_fields(comp, L):
                fields[k], _ = _rewrite_to_fixpoint(fields[k], at, fscope)
            lowerings.append((comp, L, []))
            by_name.setdefault(cname, len(lowerings) - 1)

    # Coupling `variable_map` expression transforms (esm-spec §10.4/§10.5) are
    # rewritten against the rules of the component that owns the entry's `to`
    # target — the receiving component — exactly as a field of that component
    # would be.
    for idx, entry, comp_name in _variable_map_transforms(out):
        li = by_name.get(comp_name)
        if li is None:
            continue
        comp, L, transforms = lowerings[li]
        if awaits_mount(comp):
            continue
        entry["transform"], _ = _rewrite_to_fixpoint(
            entry["transform"],
            L.scope_at(_transform_subsystem(entry)),
            f"coupling[{idx}].transform",
        )
        transforms.append(entry)

    # esm-spec §9.6.4 rule 3: the rules apply inside the bodies of the templates
    # the references reach, once per template instance, without expanding any
    # reference. Rule 1 (Option B): the component's `expression_templates` block
    # is RETAINED — the registry emit materializes (rule 5) and Expand consumes
    # (rule 2).
    for comp, L, transforms in lowerings:
        instances = apply_rule3(comp, L, transforms)
        # Call-site checks on surviving references (§9.6.9): unknown name /
        # bindings mismatch, against the registry as rule 3 left it.
        for k in list(comp.keys()):
            if k == "operators":
                continue
            _check_surviving_refs(comp[k], L.named, f"{L.scope}.{k}")
        for entry in transforms:
            _check_surviving_refs(entry["transform"], L.named, f"{L.scope} coupling transform")
        # esm-spec §9.6.12 "Arity": surviving calls in the component, in the
        # transforms it receives, and in the bodies its references reach.
        for fields, k, at, fscope in scoped_fields(comp, L):
            _check_call_arity(fields[k], at, fscope)
        for entry in transforms:
            Lt = L.scope_at(_transform_subsystem(entry))
            _check_call_arity(entry["transform"], Lt, f"{L.scope} coupling transform")
        for r in sorted(instances, key=lambda r: r.name):
            _check_call_arity(r.body, r.at, f"{L.scope}.operators.{r.name}")
        bodies = CalledBodies(L.named, L.scope, L)
        bodies.check_definitions()
        for owner, k, _at, fscope in scoped_fields(comp, L):
            bodies.check(owner[k], _declared_names(owner), fscope)
        for entry in transforms:
            owner = _subsystem_at(comp, _transform_subsystem(entry))
            bodies.check(
                entry["transform"], _declared_names(owner), f"{L.scope} coupling transform"
            )
        _mark_subsystem_owned(comp, L)

    # Validation discharge (esm-spec §9.6.9): makearray-region checks on the
    # reference-preserving form. Region bounds cannot carry template params, so
    # the check runs on the reference-preserving tree AND the retained folded
    # template bodies directly.
    _reject_negative_index_set_sizes_in_document(out)
    _validate_makearray_regions(out)
    _validate_makearray_regions_in_registries(L.named for _c, L, _t in lowerings)
    return out


# ===========================================================================
# `Expand` — the public full-expansion function (esm-spec §9.6.4 rule 2)
# ===========================================================================


def expand_document(loaded: Any) -> Any:
    """Fully expand every surviving ``apply_expression_template`` reference in a
    document ``loaded`` by :func:`lower_expression_templates` (Option B),
    producing the Option-A image: every reference replaced by its expansion
    (pure substitution to the acyclic fixpoint, §9.6.4 rule 2) and every
    per-component ``expression_templates`` block stripped. Deterministic — the
    DAG is acyclic and substitution confluent, so the result is structurally
    equal to the ``expanded*.esm`` conformance oracle (§9.6.7). Non-destructive: ``loaded`` is deep copied
    first."""
    if not _is_object(loaded):
        return loaded
    root = copy.deepcopy(loaded)

    # Capture each component's named registry BEFORE stripping the blocks.
    comp_named: dict[tuple[str, str], dict] = {}
    for compkind in ("models", "reaction_systems"):
        comps = root.get(compkind)
        if not _is_object(comps):
            continue
        for cname, comp in comps.items():
            if not _is_object(comp):
                continue
            named: dict[str, Any] = {}
            tpl = comp.get("operators")
            if _is_object(tpl):
                for n, d in tpl.items():
                    named[str(n)] = d
            comp_named[(compkind, cname)] = named

    qualified: dict[str, list[Any]] = {}
    for compkind in ("models", "reaction_systems"):
        comps = root.get(compkind)
        if not _is_object(comps):
            continue
        for cname, comp in comps.items():
            if not _is_object(comp):
                continue
            named = comp_named[(compkind, cname)]
            scope = f"{compkind}.{cname}"
            qualified.update((f"{cname}.{n}", s) for n, s in _component_shapes(comp).items())
            own = [k for k in comp if k not in ("operators", "operator_imports")]
            _expand_component(comp, own, named, scope)
            comp.pop("operators", None)

    _expand_coupling_transforms(root, comp_named, qualified)
    if _MARK_TEMPLATE_ORIGINS.get():
        root[TEMPLATE_LITERALS_KEY] = _take_literals(root)
    return root


#: The members of a component whose items are equations.
_EQUATION_LISTS = frozenset({"equations", "initialization_equations", "constraint_equations"})


def _take_literals(root: dict) -> dict[str, dict]:
    """Take out of the expanded document ``root`` the :data:`TEMPLATE_LITERALS_KEY`
    of each object whose typed form has no place for it: all but operator nodes
    and equations. The sources are by JSON pointer, without the leading ``/``."""
    out: dict[str, dict] = {}

    def take(at: str, value: Any) -> None:
        if _is_array(value):
            for i, item in enumerate(value):
                take(f"{at}{i}/", item)
        elif _is_object(value) and not isinstance(value.get("op"), str):
            found = value.pop(TEMPLATE_LITERALS_KEY, None) or {}
            out.update((at + position, source) for position, source in found.items())
            for k, v in value.items():
                if k not in _EQUATION_LISTS:
                    take(f"{at}{pointer_token(k)}/", v)

    for section in ("models", "reaction_systems", "coupling"):
        take(f"{section}/", root.get(section))
    return out


def _expand_component(comp: dict, fields: Iterable[str], named: dict, scope: str) -> None:
    """Expand every reference in ``fields`` of ``comp`` against ``named``, in
    place, each subsystem's against its own declared shapes."""
    token = _COMPONENT_SHAPES.set(_component_shapes(comp))
    try:
        for k in fields:
            at = f"{scope}.{k}"
            if k != "subsystems" or not _is_object(comp[k]):
                comp[k] = _expand_all(comp[k], named, at)
                continue
            for name, sub in comp[k].items():
                if _is_object(sub):
                    _expand_component(sub, list(sub), named, f"{at}.{name}")
    finally:
        _COMPONENT_SHAPES.reset(token)


def _expand_coupling_transforms(root: dict, comp_named: dict, shapes: dict[str, list[Any]]) -> None:
    """Expand every ``variable_map`` transform reference of ``root``'s coupling
    against the receiving component's registry, in place. A receiver that
    :func:`awaits_mount` has no complete registry yet: its transforms stay as
    written."""
    components = {**(root.get("reaction_systems") or {}), **(root.get("models") or {})}
    for i, entry, name in _variable_map_transforms(root):
        named = comp_named.get(("models", name)) or comp_named.get(("reaction_systems", name))
        if named is None or awaits_mount(components.get(name)):
            continue
        # The entry with it, which is where a literal's source is kept.
        entry.update(expand_transform(entry, named, f"coupling[{i}].transform", shapes))


def expand_transform(transform: Any, named: dict, scope: str, shapes: dict[str, list[Any]]) -> Any:
    """``transform``, or the coupling entry that holds it, with every reference
    expanded against the registry ``named`` of the component that receives it.
    ``shapes`` holds the declared shape of each shaped variable of the document by
    its scoped name."""
    token = _COMPONENT_SHAPES.set(shapes)
    try:
        return _expand_all(transform, named, scope)
    finally:
        _COMPONENT_SHAPES.reset(token)


#: Public alias for :func:`expand_document` using the spec's spelling
#: (esm-spec §9.6.4 rule 2). ``Expand ∘ load`` reproduces the Option-A form.
Expand = expand_document


# ===========================================================================
# Reference-preserving emit (esm-spec §9.6.4 rule 5, §9.6.7)
# ===========================================================================


def _ref_closure(refnames: Any, named: dict) -> set[str]:
    """The transitive closure of the templates named by ``refnames``
    (surviving-reference names), following references inside materialized bodies,
    keeping only MATCH-LESS entries (esm-spec §9.6.4 rule 5: match rules are
    never materialized)."""
    out: set[str] = set()
    stack = list(refnames)
    while stack:
        n = stack.pop()
        if n in out or n not in named:
            continue
        decl = named[n]
        if _is_object(decl) and decl.get("match") is not None:
            continue  # match rules not materialized
        out.add(n)
        body = decl.get("body") if _is_object(decl) else None
        stack.extend(_collect_apply_names([], body))
    return out


def _authored_template_names(raw_source: Any) -> dict[str, list[str]]:
    """Per-component template names authored in-file in ``raw_source``
    (``compkind.cname`` → ordered names). Emit keeps these in authored position
    (esm-spec §9.6.4 rule 5): a match-less entry always, a ``match`` rule only
    when a firing referenced it (it is then materialized without ``match``,
    ``where`` and ``priority``); imported/derived templates are materialized
    instead."""
    authored: dict[str, list[str]] = {}
    if not _is_object(raw_source):
        return authored
    for compkind in ("models", "reaction_systems"):
        comps = raw_source.get(compkind)
        if not _is_object(comps):
            continue
        for cname, comp in comps.items():
            if not _is_object(comp):
                continue
            tpl = comp.get("operators")
            if not _is_object(tpl):
                continue
            names: list[str] = []
            for n, d in tpl.items():
                if not _is_object(d):
                    continue
                names.append(str(n))
            authored[f"{compkind}.{cname}"] = names
    return authored


def received_transform_refs(root: Any) -> dict[str, list[str]]:
    """The template names referenced by the ``variable_map`` transforms each
    component RECEIVES, keyed by component name (the first segment of ``to``;
    the first component of that name, models before reaction systems, as the
    lowering pairs them). The transforms keep their references (esm-spec
    §10.4); the receiving component owns them, so its emitted block
    materializes their closure (§9.6.4 rule 5). A component a
    ``coupling_import`` binds may be asked for any of its definitions at flatten
    (:func:`library_bound_components`), so all of them count."""
    out: dict[str, list[str]] = {}
    if not _is_object(root):
        return out
    for _idx, entry, comp_name in _variable_map_transforms(root):
        _collect_apply_names(out.setdefault(comp_name, []), entry["transform"])
    components = {**(root.get("reaction_systems") or {}), **(root.get("models") or {})}
    for comp_name in library_bound_components(root):
        block = (components.get(comp_name) or {}).get("operators")
        out.setdefault(comp_name, []).extend(_matchless(block))
    return out


def materialize_component_block(
    comp: dict, authored_here: list[str], received: list[str] | None = None
) -> tuple[dict[str, Any], bool, bool]:
    """One Option-B loaded component's emitted ``expression_templates`` block
    (esm-spec §9.6.4 rule 5): the entries authored in-file (``authored_here``,
    authored order) first — a ``match`` rule only once a firing referenced it
    and rule 3 materialized it without ``match`` — then the transitive closure
    of the component's surviving references not authored here, sorted by UTF-8
    bytes. Also reports whether the component carries any surviving reference
    and whether any non-authored entry was materialized (the §9.6.4 rule 8
    version stamp). Shared by :func:`emit_document` and the typed load path's
    registry (the one flatten merges), as the Julia ``_materialize_components!``
    is. ``received`` names the references of the coupling transforms the
    component receives (:func:`received_transform_refs`), which count as its
    own. ``comp`` is not modified."""
    tpl = comp.get("operators")
    named: dict[str, Any] = {}
    if _is_object(tpl):
        for n, d in tpl.items():
            named[str(n)] = d
    refnames: set[str] = set(received or ())
    for k, v in comp.items():
        if k in ("operators", "operator_imports"):
            continue
        for r in _collect_apply_names([], v):
            refnames.add(r)
    materialized = _ref_closure(refnames, named)
    authored_set = set(authored_here)
    block: dict[str, Any] = {}
    for n in authored_here:
        # A `match` rule nothing references still carries its `match` (a
        # referenced one was materialized without it, §9.6.4 rule 3).
        if n in named and not (_is_object(named[n]) and named[n].get("match") is not None):
            block[n] = _without_private_keys(named[n])
    mat_names = sorted(materialized - authored_set)
    for n in mat_names:
        block[n] = _without_private_keys(named[n])
    return block, bool(refnames), bool(mat_names)


def _without_private_keys(decl: Any) -> Any:
    """A registry entry as a writer emits it: without :data:`FIXED_UNITS_KEY`."""
    if _is_object(decl) and FIXED_UNITS_KEY in decl:
        return {k: v for k, v in decl.items() if k != FIXED_UNITS_KEY}
    return decl


#: The esm version an emitted or loaded document carrying an `operators` block
#: or a surviving reference declares at least (esm-spec §9.6.4 rule 8): esm
#: 2.4.0 writes the names `operators` and `apply_operator` (§9.6.5, §9.6.12),
#: which subsumes rule 8's 0.9.0 floor.
_OPERATORS_MIN_ESM: tuple[int, int, int] = (2, 4, 0)


def emit_document(raw_source: Any, base_path: str) -> dict:
    """Produce the reference-preserving, self-contained emitted document
    (esm-spec §9.6.4 rule 5, RFC out-of-line-expression-templates §7.5) from a
    source document (a fixture, or an already-emitted document for the
    idempotency property). Loads ``raw_source`` under Option B, then for every
    component builds its emitted ``expression_templates`` block — authored
    entries first in authored order (a ``match`` rule only once a firing
    referenced it and rule 3 materialized it match-less), then the materialized
    transitive closure of its surviving references (match-less), sorted —
    drops consumed ``expression_template_imports``, and version-stamps
    ``esm: 0.9.0`` when any surviving reference or materialized entry remains
    (§9.6.4 rule 8). ``emit_esm_string ∘ emit_document`` is a byte-wise fixed
    point under reload.

    ``raw_source`` passes the same wire boundary a load applies
    (:func:`earthsci_ast.parse.prepare_document_ops`), on a copy: a removed op
    is refused, and a deprecated ``neg`` / ``pow`` is rewritten with the
    ``deprecated_op`` warning, so neither spelling survives into the emitted
    document (esm-spec §4.2)."""
    from .parse import prepare_document_ops
    from .template_imports import resolve_template_machinery

    raw_source = copy.deepcopy(raw_source)
    prepare_document_ops(raw_source)
    authored = _authored_template_names(raw_source)
    resolved = resolve_template_machinery(raw_source, base_path)
    loaded = _lower_expression_templates_kept(raw_source if resolved is None else resolved)
    root = loaded
    bump = False
    received = received_transform_refs(root)

    for compkind in ("models", "reaction_systems"):
        comps = root.get(compkind)
        if not _is_object(comps):
            continue
        for cname, comp in comps.items():
            if not _is_object(comp):
                continue
            emit_block, has_refs, has_materialized = materialize_component_block(
                comp, authored.get(f"{compkind}.{cname}", []), received.pop(cname, None)
            )
            if has_refs or has_materialized:
                bump = True

            if emit_block:
                comp["operators"] = emit_block
                bump = True
            else:
                comp.pop("operators", None)
            comp.pop("operator_imports", None)

    root.pop("operator_imports", None)
    if bump:
        # The §9.6.4 rule-8 emit stamp is a FLOOR, not an assignment: an emitted
        # document carrying a surviving reference or a materialized entry "MUST
        # declare `esm: 0.9.0` OR LATER". A document already at or above the
        # floor keeps its own declared version.
        #
        # This read `_CURRENT_VERSION` unconditionally, which is a different
        # rule that happened to agree while the current version WAS 1.0.0 — the
        # floor and the assignment give the same answer for a 1.0.0 document
        # only until the schema moves on. At esm 1.1.0 they diverged and this
        # binding started stamping 1.0.0 documents up to 1.1.0 on re-emit,
        # against TypeScript, which had the floor right. Raising the stamp is
        # not harmless: it claims the document uses a format version it does
        # not, and needlessly puts it out of reach of a 1.0.x reader.
        #
        # In practice the floor never fires: esm 1.0.0 is a clean break that
        # rejects every 0.x document at load, so anything reaching emit already
        # declares >= 1.0.0. It is written out anyway so the rule is stated
        # where it is applied rather than resting on that coincidence.
        #
        # esm 2.4.0: an emitted document writes the names `operators` and
        # `apply_operator` (esm-spec §9.6.5, §9.6.12), so a document carrying an
        # `operators` block or a surviving reference declares 2.4.0 or later;
        # this floor subsumes the 0.9.0 floor of rule 8.
        declared = _parse_semver_tuple(root.get("esm"))
        if declared is None or declared < _OPERATORS_MIN_ESM:
            root["esm"] = ".".join(str(v) for v in _OPERATORS_MIN_ESM)
    return root


def _parse_semver_tuple(v: object) -> tuple[int, int, int] | None:
    """``"1.2.3"`` -> ``(1, 2, 3)``; ``None`` for anything unparseable.

    Compares numerically, so 1.10.0 orders above 1.2.0 where a lexicographic
    compare gets it backwards.
    """
    if not isinstance(v, str):
        return None
    parts = v.split(".")
    if len(parts) != 3:
        return None
    try:
        return (int(parts[0]), int(parts[1]), int(parts[2]))
    except ValueError:
        return None


# --- Canonical byte writer (2-space indent, keys sorted except the ordered
#     `expression_templates` block) — the cross-binding byte-identity surface.
#     The writer now lives next to :func:`serialize.save` (co-located JSON
#     writers); it is re-exported here (see the module head) so the historical
#     ``lower_expression_templates.emit_esm_string`` import path keeps resolving.


# ===========================================================================
# Flatten: template-registry merge (esm-spec §9.6.4 rule 7, §10.7;
# esm-libraries-spec §4.7.5)
# ===========================================================================


def _json_equal(a: Any, b: Any) -> bool:
    """Structural equality over the JSON view (dict / list / scalar / str),
    keeping ``bool`` distinct from numbers and int/float compared by value —
    mirroring the Julia reference ``_json_equal`` used by the flatten dedup."""
    if isinstance(a, bool) or isinstance(b, bool):
        return isinstance(a, bool) and isinstance(b, bool) and a == b
    if isinstance(a, (int, float)):
        return isinstance(b, (int, float)) and a == b
    if isinstance(a, str):
        return isinstance(b, str) and a == b
    if _is_array(a):
        if not _is_array(b) or len(a) != len(b):
            return False
        return all(_json_equal(x, y) for x, y in zip(a, b))
    if _is_object(a):
        if not _is_object(b) or set(a.keys()) != set(b.keys()):
            return False
        return all(_json_equal(a[k], b[k]) for k in a)
    return a is b or a == b


def _rename_apply_refs(node: Any, rename: dict[str, str]) -> Any:
    """Rewrite the ``name`` of every ``apply_expression_template`` reference in
    ``node`` according to ``rename`` (old name → new name), in lockstep with a
    registry rename. Sharing-preserving via the shared combinator
    (:func:`json_walk._rewrite_json`, ``share=True``): only the apply ``name``
    slot is mapped, every other value recursed unchanged."""

    def _item(n: dict, key: str, value: Any, recurse) -> Any:
        if key == "name" and n.get("op") == APPLY_OP and isinstance(value, str) and value in rename:
            return rename[value]
        return recurse(value)

    return _rewrite_json(node, on_value=_item, share=True)


def _registry_collision_names(
    byname: dict[str, dict[str, Any]], rule_names: frozenset[str]
) -> set[str]:
    """The set of template names the flatten-time registry merge MUST owner-path
    rename (esm-spec §9.6.4 rule 7 / §10.7). ``byname`` maps a template name to
    its per-component occurrences ``{path: decl, …}``.

    A name collides directly when its occurrences are not all deep-equal. The set
    is then closed under the reference DAG: **if a declaration references a
    colliding name, that declaration collides too**, in every component carrying
    it. That propagation is what makes the rename total.

    Without it the common multi-model shape silently breaks. Two components
    import one rule library; the leaf stencil folds differently per component (a
    rebind, a metaparameter, or the §10.7 component-scoping of its free
    variables) and renames to ``A.leaf`` / ``B.leaf``, while the intermediate
    wrapper that REFERENCES the leaf is byte-identical and would dedup under its
    bare name. That single deduped body then carries a reference the registry no
    longer holds, and expansion fails with
    ``apply_expression_template_unknown_template`` naming a template no component
    ever mentioned. Renaming the wrapper per owner lets each copy's nested
    reference be rewritten to its own owner's leaf.

    A consequence worth relying on: a name left OUT of the returned set never
    references a name inside it, so deduped entries need no reference rewriting.
    """
    collide: set[str] = set()
    refs: dict[str, set[str]] = {}
    for name, occ in byname.items():
        first, *rest = occ.values()
        if name in rule_names or not all(_json_equal(first, o) for o in rest):
            collide.add(name)
        seen: set[str] = set()
        for decl in occ.values():
            seen.update(_collect_apply_names([], decl))
        refs[name] = seen
    # Close under the reference edges (monotone; ≤ len(byname) rounds).
    changed = True
    while changed:
        changed = False
        for name in byname:
            if name in collide:
                continue
            if refs[name] & collide:
                collide.add(name)
                changed = True
    return collide


def _merge_flat_registry(
    blocks: list[tuple[str, Any]],
    rule_names: frozenset[str] = frozenset(),
    around: str | None = None,
) -> tuple[dict[str, Any], dict[str, dict[str, str]]]:
    """Merge per-owner template blocks into one registry (esm-spec §9.6.4 rule 7,
    §10.7; esm-libraries-spec §4.7.5 step 4), the rule every registry merge
    shares: flatten's merged registry, :func:`flatten_template_registries`, and
    the hoist of subsystem blocks into their top-level component
    (:func:`_hoist_mounted_templates`).

    ``blocks`` is the ordered list of ``(owner path, block)``; the byname table
    is built in that (document) order, entries in block order. Deep-equal
    same-name entries dedupe at first occurrence. For a colliding name (see
    :func:`_registry_collision_names`) the owners whose entries are deep-equal
    once their nested references are renamed share ONE entry, named
    ``<first such owner's path>.<name>``; colliding names are settled callees
    first. So a definition two owners carry identically (a leaf mounted twice)
    stays one definition.

    A nested reference names the entry of the nearest owner that has one: the
    body's own, then the subsystems around it, then ``around``, the owner of the
    component all the others are subsystems of.

    Returns the merged registry and the per-owner rename map
    (``path -> {old name: new name}``), which the caller applies to each owner's
    reference sites. Mirrors the Julia ``_merge_flat_registry``."""
    byname: dict[str, dict[str, Any]] = {}
    for path, block in blocks:
        if not _is_object(block):
            continue
        for name, decl in block.items():
            byname.setdefault(str(name), {})[path] = decl
    collide = _registry_collision_names(byname, rule_names)
    used_names = set(rule_names | (byname.keys() - collide))
    rename: dict[str, dict[str, str]] = {}
    groups: dict[str, list[tuple[str, Any]]] = {name: [] for name in byname if name in collide}
    started: set[tuple[str, str]] = set()

    def owner_of(path: str, name: str) -> str | None:
        while path not in byname[name]:
            if path == around:
                return None
            path = path.rpartition(".")[0] or around
            if path is None:
                return None
        return path

    def settle(name: str, upto: str | None = None) -> None:
        """Name the entries of ``name``, in document order, up to that of the
        owner ``upto``."""
        for path, decl in byname[name].items():
            if (path, name) not in started:
                started.add((path, name))
                settle_entry(name, path, decl)
            if path == upto:
                return

    def settle_entry(name: str, path: str, decl: Any) -> None:
        rn: dict[str, str] = {}
        for c in sorted(_collect_apply_names([], decl)):
            owner = owner_of(path, c) if c in collide else None
            if owner is None:
                continue
            settle(c, owner)
            # An entry still being settled is one this body recurses into; its
            # first name keeps the cycle for the check of the merged block.
            rn[c] = rename.get(owner, {}).get(c) or f"{_shown_owner(owner)}.{c}"
        d = _rename_apply_refs(decl, rn) if rn else decl
        gs = groups[name]
        key = next((k for k, g in gs if _json_equal(g, d)), None)
        if key is None:
            key = base = f"{_shown_owner(path)}.{name}"
            suffix = 2
            while key in used_names:
                key = f"{base}_{suffix}"
                suffix += 1
            used_names.add(key)
            gs.append((key, d))
        rename.setdefault(path, {})[name] = key

    for name in groups:
        settle(name)
    merged: dict[str, Any] = {}
    for name, occ in byname.items():
        if name in collide:
            merged.update(groups[name])
        else:
            merged[name] = next(iter(occ.values()))
    return merged, rename


def _shown_owner(path: str) -> str:
    """An owner path as a name shows it (:func:`_merge_mounted_blocks` marks the
    component's own with a NUL)."""
    return path.removeprefix("\0")


def _matchless(block: Any) -> dict[str, Any]:
    """The match-less entries of a raw ``expression_templates`` block, in
    block order (only match-less templates are referenceable, §9.6.2)."""
    if not _is_object(block):
        return {}
    return {
        str(n): d for n, d in block.items() if not (_is_object(d) and d.get("match") is not None)
    }


# ===========================================================================
# Subsystem blocks join their top-level component (esm-spec §9.6.4 rule 1)
# ===========================================================================


class _SubsystemBlock:
    """What a subsystem at ``path`` below its top-level component declares or
    imports: its ``operators`` block, and whether a mount left it there."""

    __slots__ = ("path", "block", "mounted")

    def __init__(self, path: str, block: dict, mounted: bool) -> None:
        self.path = path
        self.block = block
        self.mounted = mounted


def _collect_mounted_blocks(out: list[_SubsystemBlock], node: Any, prefix: str) -> None:
    """Take the ``operators`` blocks of the subsystems below ``node`` (a mounted
    leaf's, or an authored subsystem's own), at any depth, each before those
    below it."""
    subs = node.get("subsystems") if _is_object(node) else None
    if not _is_object(subs):
        return
    for k, sub in subs.items():
        if not _is_object(sub):
            continue
        path = str(k) if not prefix else f"{prefix}.{k}"
        mounted = sub.pop(MOUNTED_KEY, False)
        if _is_object(sub.get("operators")):
            out.append(_SubsystemBlock(path, sub.pop("operators"), mounted))
        _collect_mounted_blocks(out, sub, path)


def _rename_subsystem_refs(
    node: dict,
    rename: dict[str, dict[str, str]],
    inherited: dict[str, str],
    prefix: str = "",
) -> dict[str, dict[str, str]]:
    """``node``'s subsystems with their references renamed, in place: a
    reference in a subsystem names the entry of the innermost subsystem around
    it that owns the name, else the component's, so each follows its own
    owner's renames (``rename``, by path) over those of the owners around it
    (``inherited``). Returns the renames in force at each subsystem path."""
    out: dict[str, dict[str, str]] = {}
    subs = node.get("subsystems")
    if not _is_object(subs):
        return out
    for name, sub in subs.items():
        if not _is_object(sub):
            continue
        path = str(name) if not prefix else f"{prefix}.{name}"
        rn = {**inherited, **rename.get(path, {})}
        if rn:
            for k in list(sub.keys()):
                if k not in ("operators", "subsystems"):
                    sub[k] = _rename_apply_refs(sub[k], rn)
        out[path] = rn
        out.update(_rename_subsystem_refs(sub, rename, rn, path))
    return out


def _merge_mounted_blocks(
    own: Any, cname: str, mounts: list[_SubsystemBlock]
) -> tuple[dict[str, Any], dict[str, dict[str, str]], dict[str, dict[str, int]]]:
    """The merge :func:`_hoist_mounted_templates` describes: the component
    ``cname``'s own block ``own`` (match-less entries, owner path ``""``) and
    each subsystem block of ``mounts`` (owner path its ``path``) merged by
    :func:`_merge_flat_registry`, bodies unchanged. Returns the new block
    (``own``'s ``match`` rules first, renamed by the component's renames, then
    the merged entries), the renames per owner path, and, per owner path, the
    merged name of each of that owner's entries with its place in the owner's
    block. Mirrors the Julia ``_merge_mounted_blocks``."""

    # Each entry records the defined operator it defines under the key it was
    # declared with, before a collision rename (esm-spec §9.6.12 "Provenance").
    def _defined(block: Any) -> dict[str, Any]:
        return {str(n): _with_defines(n, d) for n, d in block.items()}

    # The component and a subsystem can have the same spelling. NUL is
    # excluded from ESM names and distinguishes the component's rename map.
    own_path = f"\0{cname}"
    blocks: list[tuple[str, Any]] = [(own_path, _defined(_matchless(own)))]
    blocks.extend((m.path, _defined(m.block)) for m in mounts)
    rule_names = (
        frozenset(str(n) for n in own if n not in blocks[0][1]) if _is_object(own) else frozenset()
    )
    merged, rename = _merge_flat_registry(blocks, rule_names, around=own_path)
    rename[""] = rename.pop(own_path, {})
    declared = {"": own if _is_object(own) else {}, **{m.path: m.block for m in mounts}}
    owned = {
        path: {rename.get(path, {}).get(str(n), str(n)): i for i, n in enumerate(blk)}
        for path, blk in declared.items()
    }
    newblock: dict[str, Any] = {}
    if _is_object(own):
        for n, d in own.items():
            if _is_object(d) and d.get("match") is not None:
                newblock[str(n)] = _rename_apply_refs(d, rename[""]) if rename[""] else d
    newblock.update(merged)
    return newblock, rename, owned


def _open_subsystem_scopes(
    L: _Lowering, comp: dict, owned: dict[str, _OwnedDefinitions], iset_names: set, prefix: str = ""
) -> None:
    """Record on ``L`` the state each subsystem below ``comp`` is rewritten with:
    its own declarations, and the definitions in scope there, which are those of
    the state around it and the ones it owns (``owned``, by path; esm-spec §9.6.3
    constraint 4). A subsystem that owns none, where no definition has a
    ``where``, reads the state around it."""
    subs = comp.get("subsystems")
    if not L.named or not _is_object(subs):
        return
    constrained = any("where" in d for d in L.named.values())
    for name, sub in subs.items():
        if not _is_object(sub):
            continue
        path = f"{prefix}.{name}" if prefix else str(name)
        mine = owned.get(path)
        if mine is not None or constrained:
            around = L.scope_at(path)
            Ls = copy.copy(around)
            Ls.shape_env, Ls.path, Ls.around, Ls.views = _component_shape_env(sub), path, around, {}
            # `_var` has the subsystem's own declaration, or else the one around it.
            if "_var" in around.shape_env:
                Ls.shape_env.setdefault("_var", around.shape_env["_var"])
            Ls.own, Ls.mounted = {}, False
            if mine is not None:
                Ls.own, Ls.mounted, Ls.home = mine.names, mine.mounted, path
                Ls.mounted_only = around.mounted_only - mine.names.keys()
                owners = [mine.names]
                s = around
                while s is not None:
                    owners.append(s.own)
                    s = s.around
                Ls.match_rules, Ls.call_rules, Ls.arities = _build_match_rules(
                    L.named, L.scope, iset_names, Ls.mounted_only, owners
                )
            L.subsystems[path] = Ls
        _open_subsystem_scopes(L, sub, owned, iset_names, path)


def scoped_fields(
    comp: dict, L: _Lowering, path: str = ""
) -> Iterator[tuple[dict, str, _Lowering, str]]:
    """Each field of the component ``comp`` and of its subsystems, as the object
    that holds it and its key, with the state in scope there and its name in a
    diagnostic. The component's ``operators`` block is not one."""
    where = "".join(f".subsystems.{name}" for name in path.split(".") if name)
    for k in list(comp):
        if k == "subsystems" and _is_object(comp[k]):
            for name, sub in comp[k].items():
                if _is_object(sub):
                    yield from scoped_fields(sub, L, f"{path}.{name}" if path else str(name))
        elif k != "operators":
            yield comp, k, L.scope_at(path), f"{L.scope}{where}.{k}"


class _OwnedDefinitions:
    """The registry entries one subsystem owns, each with its place in the
    subsystem's block, and whether a mount left them."""

    __slots__ = ("names", "mounted")

    def __init__(self, names: dict[str, int], mounted: bool) -> None:
        self.names = names
        self.mounted = mounted


def _hoist_mounted_templates(
    comp: dict, cname: str
) -> tuple[
    frozenset[str],
    dict[str, int] | None,
    dict[str, _OwnedDefinitions],
    dict[str, dict[str, str]],
]:
    """Merge into the top-level component ``comp``'s ``expression_templates``
    block the definitions its subsystems carry on their own blocks (esm-spec
    §9.6.4 rule 1): a model mounted as a subsystem (esm-spec §4.7) keeps its
    references and its match-less definitions, and an authored subsystem may
    declare or import its own, ``match`` rules included. Each joins ``comp``'s
    by the registry merge (:func:`_merge_flat_registry`), owner path ``cname``
    for ``comp``'s own entries and the subsystem path below ``comp`` (``Sub``,
    ``Sub.Inner``) for each subsystem block.

    Bodies are taken unchanged, in the subsystem's own names: a body's free
    names are read in the scope of the subsystem that owns the reference, so
    expanding a subsystem's reference is plain substitution, and a leaf mounted
    twice brings one definition. References follow the renames of the owner they
    name (:func:`_rename_subsystem_refs`). The subsystem blocks are removed. In
    place.

    Returns ``(mounted_only, own, owned, renames)``: the names of the merged
    entries only subsystem blocks contributed; the entries ``comp`` owns, each
    with its place in ``comp``'s block (``None`` when nothing was merged into
    it); those each subsystem with a block owns, by path; and the renames in force at each subsystem path.
    Definitions are component-local (esm-spec §9.6.3 constraint 4): a call
    resolves to, a ``match`` rule fires on, and an arity counts, only the
    subtree of an owner, so a subsystem's entries are no definitions of their
    operators elsewhere in ``comp`` (§9.6.12). Mirrors the Julia
    ``_hoist_mounted_templates!``."""
    mounts: list[_SubsystemBlock] = []
    comp.pop(MOUNTED_KEY, None)
    _collect_mounted_blocks(mounts, comp, "")
    if not mounts:
        return frozenset(), None, {}, {}
    newblock, rename, names = _merge_mounted_blocks(comp.get("operators"), cname, mounts)
    rn = rename[""]
    if rn:
        for k in list(comp.keys()):
            if k not in ("operators", "subsystems"):
                comp[k] = _rename_apply_refs(comp[k], rn)
    renames = {"": rn, **_rename_subsystem_refs(comp, rename, rn)}
    comp["operators"] = newblock
    mounted_only = frozenset().union(*names.values()) - names[""].keys()
    owned = {m.path: _OwnedDefinitions(names[m.path], m.mounted) for m in mounts}
    return mounted_only, names[""], owned, renames


def mounted_registries(doc: Any, received: Iterable[Any] = (), keep_all: bool = False) -> Any:
    """The lowered mounted leaf ``doc`` with each top-level component's
    ``expression_templates`` block kept for the mounting document (esm-spec
    §9.6.4 rule 1): the match-less entries (the ``match`` rules have fired in the
    leaf) that a reference reaches, one of the component's own or one in
    ``received``, the coupling transforms the mounted component receives
    (§10.4). ``keep_all`` keeps every match-less entry. In place; returns ``doc``.
    Mirrors the Julia ``_mounted_registries!``."""
    asked = _collect_apply_names([], list(received))
    if not _is_object(doc):
        return doc
    for compkind in ("models", "reaction_systems"):
        comps = doc.get(compkind)
        if not _is_object(comps):
            continue
        for _cname, comp in comps.items():
            if not _is_object(comp):
                continue
            blk = comp.get("operators")
            if not _is_object(blk):
                continue
            keep = _matchless(blk)
            if not keep_all:
                own = [v for k, v in comp.items() if k != "operators"]
                reached = _ref_closure(_collect_apply_names(list(asked), own), keep)
                keep = {n: d for n, d in keep.items() if n in reached}
            if not keep:
                comp.pop("operators", None)
            else:
                comp["operators"] = keep
                comp[MOUNTED_KEY] = True
    return doc


# ===========================================================================
# Closing template bodies (esm-spec §10.7; esm-libraries-spec §4.7.5 step 2)
# ===========================================================================


def _tpl_binders(node: dict) -> set[str]:
    """The loop symbols a raw expression node binds for all of its children:
    its ``output_idx`` names, its ``ranges`` keys and an integral's ``var``."""
    out: set[str] = set()
    for x in node.get("output_idx") or ():
        if isinstance(x, str):
            out.add(x)
    ranges = node.get("ranges")
    if _is_object(ranges):
        out.update(str(k) for k in ranges.keys())
    if node.get("op") == "integral" and isinstance(node.get("var"), str):
        out.add(node["var"])
    return out


def _tpl_children(node: dict) -> Iterator[Any]:
    """A raw expression node's expression children: ``args``, ``lower`` /
    ``upper`` / ``expr`` / ``filter`` / ``key``, ``values``, the ``bindings``
    values of a reference, and the bounds of dense ``ranges`` (the Julia
    ``foreach_child`` set; ``makearray`` ``regions`` and scalar fields such as
    ``wrt`` are not reads)."""
    from .json_walk import iter_child_values

    for field_name, child in iter_child_values(node):
        if field_name != "regions":
            yield child
    ranges = node.get("ranges")
    if _is_object(ranges):
        for bounds in ranges.values():
            if _is_array(bounds):
                for b in bounds:
                    if isinstance(b, (str, dict)):
                        yield b


def _tpl_free_leaves(e: Any) -> set[str]:
    """The variable leaves of the raw expression ``e``, and the ``join`` key
    columns and overlap envelope factors it names (:func:`_tpl_join_names`),
    not bound by an enclosing loop binder or the node's own
    (:func:`_tpl_binders`); binding values of nested references are read.
    Mirrors the Julia ``_tpl_free_leaves`` and ``_tpl_free_join_names``."""
    out: set[str] = set()

    def rec(x: Any, bound: frozenset[str]) -> None:
        if isinstance(x, str):
            if x not in bound:
                out.add(x)
            return
        if not _is_object(x):
            return
        b = _tpl_binders(x)
        inner = bound | b if b else bound
        for n in _tpl_join_names(x):
            if n not in inner and not n.startswith("\0"):
                out.add(n)
        for c in _tpl_children(x):
            rec(c, inner)

    rec(e, frozenset())
    return out


def _tpl_join_names(node: dict) -> list[str]:
    """The plain-string names a raw node's ``join`` clauses carry: each ``on``
    clause's key columns and each ``overlap`` clause's ``src_env`` /
    ``tgt_env`` envelope factors. They name variables exactly as a leaf does
    (the names component namespacing scopes); a clause's ``syms`` are binders.
    Mirrors the Julia ``_tpl_free_join_names``."""
    out: list[str] = []
    join = node.get("join")
    if not _is_array(join):
        return out
    for clause in join:
        if not _is_object(clause):
            continue
        on = clause.get("on")
        if _is_array(on):
            for pair in on:
                if _is_array(pair):
                    out.extend(s for s in pair if isinstance(s, str))
        ov = clause.get("overlap")
        if _is_object(ov):
            for k in ("src_env", "tgt_env"):
                v = ov.get(k)
                if _is_array(v):
                    out.extend(s for s in v if isinstance(s, str))
    return out


def _tpl_bind_explicit(e: Any, added: dict[str, list[str]]) -> Any:
    """``e`` with every reference to a template of ``added`` binding each added
    parameter to the same name (``n: "n"``); a binding the reference already has
    is kept. Identity-preserving: ``e`` itself when nothing changes. Mirrors the
    Julia ``_tpl_bind_explicit``."""
    if not added:
        return e

    def on_object(n: dict, rec) -> Any:
        out: dict = {k: rec(v) for k, v in n.items()}
        if all(out[k] is v for k, v in n.items()):
            out = n
        name = n.get("name")
        if n.get("op") == APPLY_OP and isinstance(name, str) and name in added:
            b = out.get("bindings")
            b = dict(b) if _is_object(b) else {}
            changed = False
            for p in added[name]:
                if p not in b:
                    b[p] = p
                    changed = True
            if changed:
                out = dict(out)
                out["bindings"] = b
        return out

    return _rewrite_json(e, on_object=on_object, share=True)


def tpl_explicit_free(block: Any) -> tuple[Any, dict[str, list[str]]]:
    """``block`` (a component's raw template registry) with every match-less
    body CLOSED (esm-spec §10.7; esm-libraries-spec §4.7.5 step 2): a name the
    body reads from its caller (a variable leaf, or a ``join`` key column or
    overlap envelope factor, that it does not bind and that is not one of its
    ``params``, read directly or through a nested reference) is
    appended, sorted by UTF-8 bytes, to its ``params``, and every nested
    reference in a body binds its callee's added parameters to the same names
    (:func:`_tpl_bind_explicit`). Entries are visited in block order, callees
    (names of the same block a body references) first. Returns the closed block
    and ``added`` (template name -> the parameters it gained), for the
    reference sites. Mirrors the Julia ``_tpl_explicit_free``."""
    added: dict[str, list[str]] = {}
    if not _is_object(block):
        return block, added
    newdecl: dict[str, Any] = {}
    visiting: set[str] = set()

    def visit(name: str) -> None:
        if name in newdecl or name in visiting:
            return
        visiting.add(name)
        decl = block[name]
        body = decl.get("body") if _is_object(decl) else None
        if body is None or decl.get("match") is not None:
            newdecl[name] = decl
            return
        for c in _collect_apply_names([], body):
            if c in block:
                visit(c)
        bound = _tpl_bind_explicit(body, added)
        raw_params = decl.get("params")
        params = [p for p in raw_params if isinstance(p, str)] if _is_array(raw_params) else []
        free = sorted(_tpl_free_leaves(bound) - set(params), key=lambda s: s.encode("utf-8"))
        if bound is body and not free:
            newdecl[name] = decl
            return
        nd = dict(decl)
        if bound is not body:
            nd["body"] = bound
        if free:
            nd["params"] = [*(raw_params if _is_array(raw_params) else []), *free]
            added[name] = free
        newdecl[name] = nd

    for k in block:
        visit(str(k))
    return {str(k): newdecl[str(k)] for k in block}, added


def flatten_template_registries(loaded: Any) -> tuple[dict, dict]:
    """The flatten-time template-registry merge (esm-spec §9.6.4 rule 7, §10.7;
    esm-libraries-spec §4.7.5 step 4). Given an Option-B loaded multi-component
    document ``loaded``, merge every component's match-less
    ``expression_templates`` entries by :func:`_merge_flat_registry` into a
    single document-scoped merged registry:

    - **Deep-equal dedup at first occurrence** — two components importing one
      stencil produce identical folded bodies, kept once under the bare name.
    - **Non-deep-equal same-name collision** — the entries are renamed to
      ``<ComponentPath>.<name>``, one entry per distinct definition, named after
      its first owner, with every owner's ``apply_expression_template``
      references rewritten in lockstep (total, deterministic; no new
      diagnostic).
    - **Collisions propagate along the reference DAG** — a declaration that
      references a colliding name collides too (see
      :func:`_registry_collision_names`), so a byte-identical wrapper over a
      per-component leaf is renamed per owner rather than deduped into one body
      whose nested reference no longer resolves.

    The merged registry is in document order: components as the file declares
    them (models, then reaction systems), entries as their block declares them.
    Returns the rewritten document ``root`` (component reference sites updated,
    blocks removed) and the merged registry as a dict (the FlattenedSystem's
    first-class registry field). ``match`` rules are not merged (only
    match-less templates are referenceable, §9.6.2)."""
    root = copy.deepcopy(loaded)
    comps: list[tuple[str, dict]] = []  # (path, comp)
    blocks: list[tuple[str, Any]] = []
    for compkind in ("models", "reaction_systems"):
        cs = root.get(compkind)
        if not _is_object(cs):
            continue
        for cname, comp in cs.items():
            if not _is_object(comp):
                continue
            comps.append((str(cname), comp))
            tpl = comp.get("operators")
            if _is_object(tpl):
                blocks.append((str(cname), _matchless(tpl)))
    merged, rename = _merge_flat_registry(blocks)

    # Rewrite each component's reference sites in lockstep with its renames,
    # and drop its now-merged block from the flattened form.
    for path, comp in comps:
        rn = rename.get(path)
        if rn:
            for k in list(comp.keys()):
                if k == "operators":
                    continue
                comp[k] = _rename_apply_refs(comp[k], rn)
        comp.pop("operators", None)
    return root, merged
