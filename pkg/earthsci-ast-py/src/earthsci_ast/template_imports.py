"""Load-time resolution for esm-spec §9.7: template-library files, cross-file
``expression_template_imports``, and load-time ``metaparameters``
(docs/content/rfcs/template-library-imports.md; esm-libraries-spec §2.1c).

Everything here resolves BEFORE the §9.6.3 rewrite fixpoint
(:mod:`earthsci_ast.lower_expression_templates`) and before any validator
sees the tree. Per document the order is innermost-first (esm-spec §9.7.6):

1. resolve imports (recursively, depth-first post-order, instantiating the
   imported subtree with the edge's metaparameter ``bindings`` at each edge);
2. merge imported ``index_sets`` into the document registry;
3. close and fold this document's metaparameters (loader-API bindings, then
   defaults; ``metaparameter_unbound`` if still open);
4. §9.7.3 registration-time body composition (:func:`_compose_template_bodies`,
   invoked per component from ``lower_expression_templates``);
5. the §9.6.3 fixpoint on fully-concrete trees.

Round-trip is Option A: ``expression_template_imports``, ``metaparameters``,
and top-level ``expression_templates`` do not survive ``parse → emit``; the
emitted form is the expanded, folded document.

All diagnostics are raised as :class:`ExpressionTemplateError` with the stable
§9.6.6 codes so they are machine-checkable across bindings. Mirrors the Julia
reference implementation ``EarthSciAST.jl/src/template_imports.jl``.
"""

from __future__ import annotations

import copy
import json
import os
import re
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from typing import Any

from .error_handling import (
    METAPARAMETER_NAME_CONFLICT,
    METAPARAMETER_TYPE_ERROR,
    METAPARAMETER_UNBOUND,
    OPERATOR_BODY_EXPANSION_TOO_DEEP,
    OPERATOR_IMPORT_CYCLE,
    OPERATOR_IMPORT_INDEX_SET_CONFLICT,
    OPERATOR_IMPORT_IS_COUPLING_LIBRARY,
    OPERATOR_IMPORT_NAME_CONFLICT,
    OPERATOR_IMPORT_NOT_LIBRARY,
    OPERATOR_IMPORT_REBIND_UNKNOWN_NAME,
    OPERATOR_IMPORT_RENAME_COLLISION,
    OPERATOR_IMPORT_RENAME_INVALID,
    OPERATOR_IMPORT_RENAME_UNKNOWN_NAME,
    OPERATOR_IMPORT_UNKNOWN_NAME,
    OPERATOR_IMPORT_UNRESOLVED,
    OPERATOR_IMPORT_VERSION_TOO_OLD,
    OPERATOR_INJECT_TARGET_NOT_COMPONENT,
    OPERATOR_INJECT_TARGET_UNKNOWN,
    OPERATOR_LIBRARY_ILLEGAL_PAYLOAD,
    OPERATOR_RECURSIVE_BODY,
    OPERATOR_UNKNOWN_DEFINITION,
    SUBSYSTEM_INDEX_SET_RENAME_UNKNOWN_NAME,
)
from .esm_types import NODE_ANNOTATION_KEYS

# Shared leaf primitives (also used by lower_expression_templates). Importing
# them from the json_walk leaf — rather than from lower_expression_templates —
# is what lets lower_expression_templates import ``_compose_template_bodies``
# from here at module level without a cycle. ``APPLY_OP``,
# ``_validate_templates`` and ``reject_expression_templates_pre_v04`` that this
# module still needs from lower_expression_templates are imported lazily at
# their (function-scoped) use sites for the same reason.
from .json_walk import (
    APPLY_OP,
    ExpressionTemplateError,
    _is_array,
    _is_object,
    _rewrite_json,
    _walk_json,
    decode_document,
    expand_ref_env,
    load_ref_raw,
    pointer_token,
)

__all__ = [
    "MAX_TEMPLATE_EXPANSION_DEPTH",
    "apply_scope_injections",
    "reject_template_imports_pre_v08",
    "resolve_template_machinery",
]

#: Maximum template-body reference-chain depth (counted in TEMPLATES along the
#: longest chain, so a 65-template chain is rejected and a 64-template chain is
#: accepted) before a file is rejected with ``template_body_expansion_too_deep``
#: (esm-spec §9.7.3). Pinned identically across all bindings. It equals
#: ``MAX_REWRITE_PASSES``: a rewrite of depth ``d`` writes a body-reference chain
#: ``d`` templates deep, so every document the rewriter accepts also reloads
#: once emitted with its references.
MAX_TEMPLATE_EXPANSION_DEPTH = 64

_COMPONENT_KINDS = ("models", "reaction_systems")

#: A template-library file MUST NOT declare any of these (esm-spec §9.7.1).
_LIBRARY_FORBIDDEN_KEYS = (
    "models",
    "reaction_systems",
    "data_sources",
    "coupling",
    "domain",
)

_INT64_MIN = -(2**63)
_INT64_MAX = 2**63 - 1


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


# ---------------------------------------------------------------------------
# Spec-version gate (esm-spec §9.6.5)
# ---------------------------------------------------------------------------


def reject_template_imports_pre_v08(view: Any) -> None:
    """Reject the §9.7 constructs in files declaring esm < 0.8.0.

    ``expression_template_imports``, top-level ``expression_templates``
    (template-library files), and ``metaparameters`` arrive at ``esm: 0.8.0``;
    files declaring an earlier version that carry any of them are rejected with
    ``template_import_version_too_old`` (esm-spec §9.6.5). Mirrors
    :func:`reject_expression_templates_pre_v04` for the §9.7 constructs.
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
    if not (major == 0 and minor < 8):
        return

    offences: list[str] = []
    if "operators" in view:
        offences.append("/operators")
    if "metaparameters" in view:
        offences.append("/metaparameters")
    if "operator_imports" in view:
        offences.append("/operator_imports")
    offences += [
        f"/{path}/operator_imports"
        for path, comp in _component_scopes(view)
        if "operator_imports" in comp
    ]
    if offences:
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_VERSION_TOO_OLD,
            "operator_imports / top-level operators / "
            f"metaparameters require esm >= 0.8.0; file declares {esm}. "
            f"Offending paths: {', '.join(offences)}",
        )


def _is_template_library_doc(raw: Any) -> bool:
    """True when ``raw`` has the template-library-file FORM (top-level
    ``expression_templates``, esm-spec §9.7.1). Purity (no models / reaction
    systems / loaders / coupling / domain) is checked separately at import
    edges."""
    return _is_object(raw) and "operators" in raw


def reject_impure_template_library(view: Any) -> None:
    """Reject top-level ``expression_templates`` beside a component payload.

    A document carrying top-level ``expression_templates`` is a template-library
    file (esm-spec §9.7.1), which MUST NOT declare ``models``,
    ``reaction_systems``, ``data_sources``, ``coupling``, or ``domain``. Rewrite
    rules are component-local (§9.6.3 constraint 4), so beside a component the
    block is visible to nothing: the document is rejected with
    ``template_library_illegal_payload`` rather than loaded with the templates
    silently inert. An import target is held to the same rule at the edge, as
    ``template_import_not_library``.
    """
    if not _is_template_library_doc(view):
        return
    present = [k for k in _LIBRARY_FORBIDDEN_KEYS if k in view]
    if not present:
        return
    raise ExpressionTemplateError(
        OPERATOR_LIBRARY_ILLEGAL_PAYLOAD,
        "top-level `operators` makes this document a template-library file, which MUST NOT declare "
        + ", ".join(f"`{k}`" for k in present)
        + " (esm-spec §9.7.1); templates declared there are visible to no"
        " component. Declare them in the component's own `expression_template"
        "s` block (§9.6.1), or move them to a template-library file and import it with `expression_template_imports` (§9.7.2)",
    )


# ---------------------------------------------------------------------------
# Metaparameters (esm-spec §9.7.6)
# ---------------------------------------------------------------------------


def _require_int(v: Any, ctx: str) -> int:
    if _is_int(v):
        return v
    raise ExpressionTemplateError(
        METAPARAMETER_TYPE_ERROR,
        f"{ctx}: value {v!r} is not an integer (esm-spec §9.7.6)",
    )


def _collect_metaparam_decls(raw: Any, origin: str) -> dict[str, Any]:
    out: dict[str, Any] = {}
    mp = raw.get("metaparameters") if _is_object(raw) else None
    if mp is None:
        return out
    if not _is_object(mp):
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{origin}: `metaparameters` must be an object",
        )
    for name, decl in mp.items():
        if not _is_object(decl):
            raise ExpressionTemplateError(
                METAPARAMETER_TYPE_ERROR,
                f'{origin}: metaparameters.{name} must be an object with `type: "integer"`',
            )
        if decl.get("type") != "integer":
            raise ExpressionTemplateError(
                METAPARAMETER_TYPE_ERROR,
                f'{origin}: metaparameters.{name}: `type` must be "integer" (the only kind)',
            )
        d = decl.get("default")
        if d is not None:
            _require_int(d, f"{origin}: metaparameters.{name} default")
        out[name] = copy.deepcopy(decl)
    return out


# ---------------------------------------------------------------------------
# Canonical structural-field table
# ---------------------------------------------------------------------------
# The ONE registry of raw-JSON object keys whose VALUES are structural — never
# ordinary expression positions — for the two load-time rewrite passes in this
# module (metaparameter substitution, esm-spec §9.7.6, and the import-edge
# rename walk, esm-spec §9.7.7). The skip/protect sets are DERIVED from it;
# nothing else hand-maintains key membership. Mirrors ``_STRUCTURAL_FIELDS`` in
# the Julia reference (``EarthSciAST.jl/src/template_imports.jl``) kind for kind.
#
# NEW Expression structural fields MUST be registered here with the right kind,
# or metaparameter substitution / import-edge renaming will rewrite their string
# values as if they were variable references.

#: Opaque to metaparameter substitution AND copied verbatim by the rename walk.
#: ``name`` and ``where`` additionally get a positional rename-walk branch.
_PROTECTED_KEYS = frozenset(
    {
        "metadata",
        "params",
        "type",
        "units",
        "kind",
        "description",
        "name",
        "operator_imports",
        "metaparameters",
        "only",
        # `where` match-scoping constraints (esm-spec §9.6.1) carry index-set
        # NAMES, a structural namespace — never expression positions.
        "where",
    }
)

#: Scalar value NAMES an index set / axis: the rename walk maps it through
#: ``isetmap``, and it is opaque to metaparameter substitution (an axis name is
#: never an integer-valued metaparameter reference). ``var`` is ``integral``'s
#: integration variable (esm-spec §4.2), the same kind of axis-naming scalar as
#: ``wrt``/``dim`` (§4.9.1).
_AXIS_KEYS = frozenset({"wrt", "dim", "var"})

#: NODE-HEADER fields: they describe the Expression node itself rather than
#: parameterizing whatever op it carries — ``op`` (which operator this node IS),
#: ``id`` (this node's identity) and ``expect_cadence`` (an assertion about this
#: node). None is an expression position (esm-spec §9.7.6), so a metaparameter
#: that happens to share a name with an operator — ``max``, say — must not
#: rewrite ``{"op": "max", …}`` into ``{"op": 3, …}``, which then dies in the
#: typed load with a raw "cannot unmarshal number into `op`" instead of a
#: diagnostic. ``defines`` (esm 2.4.0, esm-spec §9.6.1) names the defined
#: operator a definition defines, the same kind of name as ``op``. Opaque to
#: substitution AND copied verbatim by the rename walk.
_NODE_HEADER_KEYS = frozenset({"op", "defines"}) | NODE_ANNOTATION_KEYS

#: Closed-registry ids / literal enums PARAMETERIZING the node's op. Like the
#: node-header fields these are names rather than values, so they are opaque to
#: metaparameter substitution AND copied verbatim by the rename walk; the kind
#: is kept distinct because the two answer different questions about a node
#: (what it IS vs how its op is parameterized).
_REGISTRY_KEYS = frozenset(
    {
        "reduce",
        "semiring",
        "fn",
        "side",
        "attrs",
        "members",
        "from_faq",
    }
)

#: Loop symbols, references, ids, enums, units and free text: not expression
#: positions, but not protected by the rename walk either, so opaque to
#: metaparameter substitution ONLY. ``of`` and ``on`` keep their dedicated
#: rename-walk branches. Mirrors the ``:opaque`` kind of ``_STRUCTURAL_FIELDS``
#: in the Julia reference.
_OPAQUE_KEYS = frozenset(
    {
        # Loop symbols and bound index names of a `faq` node.
        # `metaparameter_name_conflict` refuses a metaparameter spelled like a
        # loop symbol, so a metaparameter reaches these fields only as an `on`
        # data-column name; they are names wherever they appear, so they are
        # skipped rather than left to that check.
        "on",
        "syms",
        "output_idx",
        "of",
        "handler_id",
        # References to files, components, data sources, data columns and the
        # import-edge rename vocabulary.
        "ref",
        "model",
        "reaction_system",
        "prefix",
        "rename",
        "rebind",
        "index_set_rename",
        "lift_over",
        "url_substitutions",
        "source",
        "file_variable",
        "path",
        # Closed enums.
        "direction",
        "hook",
        "root_find",
        "system_kind",
        "element_type",
        "scale",
        "format",
        "unmapped",
        # Units (unit symbols such as `m`, `s`, `K` are valid identifiers) and
        # free text.
        "default_units",
        "label",
        "location",
        "notes",
        "citation",
        "doi",
        "url",
        "_comment",
    }
)

#: Keys whose VALUES are never expression positions: metaparameter names are
#: substituted as bare variable-reference strings, so structural string fields
#: must not be rewritten. Template ``params`` shadowing is handled separately
#: in :func:`_substitute_metaparams_decl`.
#:
#: All five bindings MUST hold the SAME set here — a divergence is silent until
#: a document happens to name a metaparameter after a structural field's value
#: (``tests/conformance/expression_templates/metaparam_axis_name_collision``).
#: The classification it is derived from lives in
#: ``tests/metaparameter_substitution/field_classification.json``, and the test
#: suite fails when this set or :data:`_NAME_KEYED_MAP_KEYS` disagrees with it.
#:
#: Every structural kind but ``bound`` and ``positional`` is in: an expression
#: position is the ONLY thing substitution may rewrite, and ``bound`` is the one
#: structural-table entry that IS one. :data:`_OPAQUE_KEYS` is in this set but
#: not in :data:`_RENAME_PROTECTED_KEYS`, so the two are derived separately.
_META_SUBST_SKIP_KEYS = (
    _PROTECTED_KEYS | _AXIS_KEYS | _NODE_HEADER_KEYS | _REGISTRY_KEYS | _OPAQUE_KEYS
)

#: Keys whose value is a map keyed by AUTHOR-CHOSEN names (variables, species,
#: loop symbols, template params, …). A map key is a declared name, not a
#: field, so it is never looked up in :data:`_META_SUBST_SKIP_KEYS`: a variable
#: named ``source`` or a template param named ``label`` still has its value
#: substituted. A key in both sets (``where``, ``rename``, …) is skipped whole.
_NAME_KEYED_MAP_KEYS = frozenset(
    {
        "variables",
        "species",
        "parameters",
        "guesses",
        "subsystems",
        "operators",
        # The old spelling of `operators`, read as it at the wire boundary
        # (esm-spec §9.6.12); a map of definitions keyed by author-chosen names.
        "expression_templates",
        "ranges",
        "bindings",
        "config",
        "coords",
        "initial_conditions",
        "parameter_overrides",
        "pinned_coords",
        "map",
        "rename",
        "rebind",
        "index_set_rename",
        "url_substitutions",
        "where",
    }
)


def _substitute_metaparams(x: Any, values: dict[str, int]) -> Any:
    """Substitute closed metaparameter names — appearing as bare strings, the
    variable-reference surface syntax — with their integer values, everywhere
    except the :data:`_META_SUBST_SKIP_KEYS` structural fields (esm-spec
    §9.7.6: expression-position substitution; no folding here)."""

    # Routed through the shared functional rebuild
    # (:func:`json_walk._rewrite_json`, ``share=False``): these trees are
    # UNSHARED (pre-fixpoint) so every dict / list is rebuilt fresh with no memo,
    # and the :data:`_META_SUBST_SKIP_KEYS` structural fields are deep-copied
    # verbatim rather than recursed. Every bare string elsewhere folds to its
    # closed integer value.
    def _item(_node: dict, key: str, value: Any, recurse) -> Any:
        return _substitute_metaparams_field(key, value, values, recurse)

    return _rewrite_json(x, on_str=lambda s: values.get(s, s), on_value=_item, share=False)


def _substitute_metaparams_field(key: str, value: Any, values: dict[str, int], recurse=None) -> Any:
    """:func:`_substitute_metaparams` applied to the value of the object field
    ``key``, for a caller that iterates an object's fields itself: the field is
    skipped, walked as a name-keyed map, or walked, exactly as inside the
    recursive walk."""
    if key in _META_SUBST_SKIP_KEYS:
        return copy.deepcopy(value)
    if key in _NAME_KEYED_MAP_KEYS and _is_object(value):
        return {name: _substitute_metaparams(entry, values) for name, entry in value.items()}
    return recurse(value) if recurse is not None else _substitute_metaparams(value, values)


def _substitute_metaparams_decl(decl: Any, values: dict[str, int]) -> Any:
    """Metaparameter substitution over one ``expression_templates`` entry: the
    template's own ``params`` shadow like-named metaparameters inside its
    ``body`` and ``match`` (a param is the inner binder; substitution must not
    capture it)."""
    params = decl.get("params") if _is_object(decl) else None
    shadowed = values
    if _is_array(params) and any(str(p) in values for p in params):
        shadowed = {k: v for k, v in values.items() if k not in {str(p) for p in params}}
    return _substitute_metaparams(decl, shadowed)


def _checked_int64(v: int, ctx: str) -> int:
    if v < _INT64_MIN or v > _INT64_MAX:
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{ctx}: 64-bit integer overflow while folding a metaparameter expression",
        )
    return v


def _try_fold(x: Any, ctx: str) -> int | None:
    """Fold a metaparameter expression (integer literal, name, or ``{op,
    args}`` over ``+ - * /``) to a concrete integer with exact 64-bit
    arithmetic (esm-spec §9.7.6). Returns ``None`` when the expression still
    contains a bare name (an open metaparameter awaiting a later binding site,
    or a template-param slot inside a rule body) — the site is left symbolic
    for a later pass. Raises ``metaparameter_type_error`` for a non-integer
    literal, an op outside ``+ - * /`` over concrete args, inexact division,
    or 64-bit overflow."""
    if _is_int(x):
        return _checked_int64(x, ctx)
    if isinstance(x, str):
        return None
    if isinstance(x, (float, bool)):
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{ctx}: non-integer literal {x} in a structural integer site (esm-spec §9.7.6)",
        )
    if not _is_object(x):
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{ctx}: invalid metaparameter expression (expected integer, name, or {{op, args}})",
        )
    op = x.get("op")
    args = x.get("args")
    if op is None or args is None or not _is_array(args) or len(args) == 0:
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{ctx}: invalid metaparameter expression (expected {{op: +|-|*|/, args: [...]}})",
        )
    vals = [_try_fold(a, ctx) for a in args]
    if any(v is None for v in vals):
        return None
    op = str(op)
    if op not in ("+", "-", "*", "/"):
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{ctx}: op '{op}' is not allowed in a metaparameter expression (only + - * /)",
        )
    acc = vals[0]
    if op == "-" and len(vals) == 1:
        return _checked_int64(-acc, ctx)
    for v in vals[1:]:
        if op == "+":
            acc = _checked_int64(acc + v, ctx)
        elif op == "-":
            acc = _checked_int64(acc - v, ctx)
        elif op == "*":
            acc = _checked_int64(acc * v, ctx)
        else:  # "/"
            if v == 0:
                raise ExpressionTemplateError(
                    METAPARAMETER_TYPE_ERROR,
                    f"{ctx}: division by zero",
                )
            if acc % v != 0:
                raise ExpressionTemplateError(
                    METAPARAMETER_TYPE_ERROR,
                    f"{ctx}: {acc} / {v} does not divide exactly (esm-spec §9.7.6)",
                )
            # Exact division: floor == truncation when the remainder is zero.
            acc = _checked_int64(acc // v, ctx)
    return acc


#: In a metaparameter expression the only string that is NOT a name reference
#: is the ``op`` operator label; every other bare string is a name.
_META_EXPR_SKIP_KEYS = frozenset({"op"})


def _collect_names(out: list[str], x: Any) -> list[str]:
    _walk_json(x, on_str=out.append, skip_keys=_META_EXPR_SKIP_KEYS)
    return out


def _validate_meta_expr(x: Any, ctx: str) -> None:
    """Structural grammar check for a metaparameter expression (esm-spec §9.7.6),
    independent of whether its names are yet concrete: integer literal, name
    string, or ``{op: +|-|*|/, args: [...non-empty...]}`` recursively. Unlike
    :func:`_try_fold` (which defers op-validation until every arg is concrete),
    this catches an inadmissible op (`%`, missing `args`, float literal) at the
    binding EDGE even when an arg is still a symbolic importer name."""
    if _is_int(x) or isinstance(x, str):
        return
    if isinstance(x, (bool, float)):
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{ctx}: non-integer literal {x!r} in a metaparameter expression (esm-spec §9.7.6)",
        )
    if not _is_object(x):
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{ctx}: invalid metaparameter expression (expected integer, name, or {{op, args}})",
        )
    op, args = x.get("op"), x.get("args")
    if op not in ("+", "-", "*", "/") or not _is_array(args) or len(args) == 0:
        raise ExpressionTemplateError(
            METAPARAMETER_TYPE_ERROR,
            f"{ctx}: invalid metaparameter expression (expected {{op: +|-|*|/, args: [...]}})",
        )
    for a in args:
        _validate_meta_expr(a, ctx)


def require_meta_expr(v: Any, ctx: str) -> Any:
    """Validate that ``v`` is a *metaparameter expression* (esm-spec §9.7.6):
    an integer literal, a metaparameter-name string, or a ``{"op": <"+"|"-"|
    "*"|"/">, "args": [...]}`` tree over the same. Returns ``v`` unchanged
    (UNFOLDED) — its free names close at a later binding site. Raises
    ``metaparameter_type_error`` on an inadmissible node.

    This is the relaxed replacement for :func:`_require_int` at the metaparameter
    *binding* sites (import edge / subsystem edge). Before this, binding values
    were bare integers; a binding may now derive a child metaparameter from an
    arithmetic combination of the importer's metaparameters (e.g.
    ``NTGT = NX*NY``), which import renaming (name→name) could not express."""
    _validate_meta_expr(v, ctx)
    return v


def eval_meta_expr(expr: Any, env: dict[str, int], ctx: str) -> int:
    """Fold a metaparameter expression to a concrete integer against a CLOSED
    environment ``env`` (name → int) — the importing document's metaparameter
    scope (esm-spec §9.7.6 binding value flow). Substitutes the env names, then
    folds with the exact-integer :func:`_try_fold` arithmetic (``/`` must divide
    exactly; 64-bit overflow is an error). Raises ``template_import_unknown_name``
    if the expression references a name absent from ``env`` — the mount-edge typo
    failure, keeping error locality at the edge that authored the expression."""
    folded = _try_fold(_substitute_metaparams(expr, env), ctx)
    if folded is None:
        free = sorted({n for n in _collect_names([], expr) if n not in env})
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_UNKNOWN_NAME,
            f"{ctx}: metaparameter expression references "
            f"{', '.join(free) or 'a name'} not in the importing document's "
            "metaparameter scope (esm-spec §9.7.6)",
        )
    return folded


def _fold_structural_sites(x: Any, ctx: str) -> None:
    """Fold metaparameter expressions in the structural integer sites —
    ``faq`` dense ``ranges`` tuple entries and ``makearray`` ``regions``
    bound pairs — to concrete integers, in place, wherever they are already
    closed. Entries still carrying a bare name (a template-param slot, or an
    open metaparameter in a not-yet-fully-bound library) are left symbolic for
    a later binding site. Index-set sizes are folded separately by
    :func:`_fold_index_set_sizes`."""
    # Bespoke (not on :func:`_walk_json`): MUTATES specific op-shaped sites in
    # place (aggregate ranges / makearray bounds), not a read-only observation.
    if _is_array(x):
        for v in x:
            _fold_structural_sites(v, ctx)
        return
    if not _is_object(x):
        return
    op = x.get("op")
    op_str = op if isinstance(op, str) else ""
    if op_str == "faq":
        ranges = x.get("ranges")
        if _is_object(ranges):
            for k, rv in ranges.items():
                if not _is_array(rv):
                    continue  # {from: ...} index-set refs untouched
                for i, entry in enumerate(rv):
                    if _is_int(entry):
                        continue
                    f = _try_fold(entry, f"{ctx}: aggregate ranges.{k}")
                    if f is not None:
                        rv[i] = f
    elif op_str == "makearray":
        regions = x.get("regions")
        if _is_array(regions):
            for region in regions:
                if not _is_array(region):
                    continue
                for bounds in region:
                    if not _is_array(bounds):
                        continue
                    for i, entry in enumerate(bounds):
                        if _is_int(entry):
                            continue
                        f = _try_fold(entry, f"{ctx}: makearray regions bound")
                        if f is not None:
                            bounds[i] = f
    for v in x.values():
        _fold_structural_sites(v, ctx)


def fold_mount_contribution(decl: Any, env: dict[str, int]) -> Any:
    """Fold ONE §4.7 mount contribution's interval ``size`` against the MOUNTING
    document's already-closed metaparameter environment, before the deep-equal
    comparison that merges it (esm-spec §4.7 "Index-set merge").

    This is the step that makes the merge order answerable. A §4.7 mount
    resolves POST-CLOSE (§9.7.6 site 3: "the mounting document closes its own
    metaparameters before its refs resolve"), so by the time a contribution
    arrives the registry side has already folded to integers. Comparing an
    unfolded contribution against a folded registry entry makes two IDENTICAL
    declarations collide, which is issue #198; and leaving the contribution
    unfolded publishes a resolved document whose axis still carries a
    metaparameter name, which contradicts "the mounted form is fully concrete
    when it splices in" and §9.7.6 site 5's "closed at some enclosing document's
    close". Folding here answers both.

    A ``size`` that is already an integer is returned untouched. A ``size`` whose
    free names are NOT all in ``env`` stays symbolic rather than raising: the
    enclosing document is not obliged to be able to close a name the assembly
    never declared, and leaving it open preserves what loads today."""
    if not _is_object(decl):
        return decl
    sz = decl.get("size")
    if sz is None or _is_int(sz):
        return decl
    folded = _try_fold(_substitute_metaparams(sz, env), "index set size")
    if folded is None:
        return decl
    out = dict(decl)
    out["size"] = folded
    return out


def _has_open_index_set_size(raw: Any) -> bool:
    """Whether the document's own ``index_sets`` carry a ``size`` that is not an
    integer literal: a metaparameter name, or an expression still to fold."""
    isets = raw.get("index_sets") if _is_object(raw) else None
    if not _is_object(isets):
        return False
    return any(
        _is_object(decl) and decl.get("size") is not None and not _is_int(decl.get("size"))
        for decl in isets.values()
    )


def _fold_index_set_sizes(index_sets: dict[str, Any], ctx: str, *, strict: bool) -> None:
    """Fold interval ``size`` metaparameter expressions in an ``index_sets``
    registry. With ``strict=True`` (the root document, after its
    metaparameters closed) any remaining bare name is ``metaparameter_unbound``;
    with ``strict=False`` (a library instantiated at an edge that left some
    metaparameters open) open sizes stay symbolic and close at a later binding
    site."""
    for name, decl in index_sets.items():
        if not _is_object(decl):
            continue
        sz = decl.get("size")
        if sz is None or _is_int(sz):
            continue
        f = _try_fold(sz, f"{ctx}: index_sets.{name}.size")
        if f is None:
            if strict:
                names = ", ".join(dict.fromkeys(_collect_names([], sz)))
                raise ExpressionTemplateError(
                    METAPARAMETER_UNBOUND,
                    f"{ctx}: index_sets.{name}.size references unbound "
                    f"name(s) {names} (esm-spec §9.7.6)",
                )
        else:
            decl["size"] = f


# ---------------------------------------------------------------------------
# Registration-time body composition (esm-spec §9.7.3)
# ---------------------------------------------------------------------------


def _collect_apply_names(out: list[str], x: Any) -> list[str]:
    def _visit(node: dict[str, Any], _path: str) -> None:
        if node.get("op") == APPLY_OP:
            nm = node.get("name")
            if nm is not None:
                out.append(str(nm))

    _walk_json(x, on_obj=_visit)
    return out


def _compose_template_bodies(templates: dict[str, Any], scope: str) -> None:
    """Registration-time body **checking** (esm-spec §9.7.3, Option B /
    esm 0.9.0): template bodies MAY reference other in-scope MATCH-LESS
    templates via ``apply_expression_template`` nodes. Builds the
    body-reference graph, rejects cycles
    (``apply_expression_template_recursive_body``), references to undeclared or
    ``match``-bearing templates (``apply_expression_template_unknown_template``),
    and chains deeper than :data:`MAX_TEMPLATE_EXPANSION_DEPTH` templates
    (``template_body_expansion_too_deep``).

    From ``esm: 0.9.0`` (RFC out-of-line-expression-templates §7.1 step 4)
    bodies are **NOT inlined** — the references are preserved uninlined and
    denote their expansion (§9.6.4 rule 2). This runs BEFORE the §9.6.3 fixpoint ever consults a ``match`` rule; it now
    only validates the DAG."""
    if not templates:
        return
    refs: dict[str, list[str]] = {}
    for name, decl in templates.items():
        body = decl.get("body") if _is_object(decl) else None
        refs[name] = _collect_apply_names([], body)
    if not any(refs.values()):
        return

    for name in sorted(refs):
        for r in refs[name]:
            tdecl = templates.get(r)
            if tdecl is None:
                raise ExpressionTemplateError(
                    OPERATOR_UNKNOWN_DEFINITION,
                    f"{scope}.operators.{name}: body references "
                    f"undeclared template '{r}' (esm-spec §9.7.3)",
                )
            if _is_object(tdecl) and tdecl.get("match") is not None:
                raise ExpressionTemplateError(
                    OPERATOR_UNKNOWN_DEFINITION,
                    f"{scope}.operators.{name}: body references "
                    f"'{r}', a `match` rewrite rule — only match-less "
                    "templates are invocable by name (esm-spec §9.7.3)",
                )

    # DFS over the reference graph: cycle detection and chain-depth bound. Under
    # esm 0.9.0 (Option B) bodies are NOT inlined — the references are preserved
    # and consumed later by ``Expand`` (§9.6.4 rule 2) — so no post-order accumulation is needed; this is a pure
    # validation of the DAG (acyclic, depth-bounded, resolves to match-less).
    state: dict[str, int] = {}  # 1 = on stack, 2 = done
    depth: dict[str, int] = {}  # templates on the longest chain from this node
    chain: list[str] = []

    def visit(name: str) -> int:
        st = state.get(name, 0)
        if st == 1:
            cyc = chain[chain.index(name) :] + [name]
            raise ExpressionTemplateError(
                OPERATOR_RECURSIVE_BODY,
                f"{scope}.expression_templates: template-body reference cycle "
                f"{' -> '.join(cyc)} (esm-spec §9.7.3)",
            )
        if st == 2:
            return depth[name]
        state[name] = 1
        chain.append(name)
        d = 1
        for r in refs[name]:
            d = max(d, 1 + visit(r))
        chain.pop()
        state[name] = 2
        depth[name] = d
        if d > MAX_TEMPLATE_EXPANSION_DEPTH:
            raise ExpressionTemplateError(
                OPERATOR_BODY_EXPANSION_TOO_DEEP,
                f"{scope}.operators.{name}: body-reference chain "
                f"of {d} templates exceeds MAX_TEMPLATE_EXPANSION_DEPTH="
                f"{MAX_TEMPLATE_EXPANSION_DEPTH} (esm-spec §9.7.3)",
            )
        return d

    for name in sorted(refs):
        visit(name)


# ---------------------------------------------------------------------------
# Import-graph resolution (esm-spec §9.7.2 / §9.7.4 / §9.7.5)
# ---------------------------------------------------------------------------


class _TemplateScope:
    """Everything one template-library file exports after resolution in its
    OWN scope: its effective template sequence (imports depth-first
    post-order, then own declarations; esm-spec §9.7.4), its instantiated
    ``index_sets``, and its still-open metaparameter declarations (re-exported
    to the importer, esm-spec §9.7.6 binding site 2). All three dicts preserve
    insertion order — the effective declaration order is normative for the
    §9.6.3 tie-break."""

    __slots__ = ("templates", "index_sets", "metaparams")

    def __init__(self) -> None:
        self.templates: dict[str, Any] = {}
        self.index_sets: dict[str, Any] = {}
        self.metaparams: dict[str, Any] = {}


def _drop_false_records(decl: Any) -> Any:
    if _is_object(decl) and decl.get("records") is False:
        return {k: v for k, v in decl.items() if k != "records"}
    return decl


def _merge_named(
    dst: dict[str, Any], name: str, decl: Any, code: str, what: str, origin: str
) -> None:
    if name in dst:
        # Deep-equal redeclaration (a diamond import) dedups at first
        # occurrence; a non-equal collision is a conflict (§9.7.4/§9.7.5).
        if dst[name] == decl:
            return
        # `"records": false` and an absent `records` are one index-set
        # declaration (esm-spec §8.5.1).
        if what == "index set" and _drop_false_records(dst[name]) == _drop_false_records(decl):
            return
        raise ExpressionTemplateError(
            code,
            f"{origin}: {what} '{name}' collides with a non-deep-equal "
            "existing definition (esm-spec §9.7.4/§9.7.5)",
        )
    dst[name] = decl


def _merge_scope(dst: _TemplateScope, src: _TemplateScope, origin: str) -> None:
    for n, d in src.templates.items():
        _merge_named(dst.templates, n, d, OPERATOR_IMPORT_NAME_CONFLICT, "template", origin)
    for n, d in src.index_sets.items():
        _merge_named(dst.index_sets, n, d, OPERATOR_IMPORT_INDEX_SET_CONFLICT, "index set", origin)
    for n, d in src.metaparams.items():
        _merge_named(dst.metaparams, n, d, OPERATOR_IMPORT_NAME_CONFLICT, "metaparameter", origin)


def _instantiate_scope(scope: _TemplateScope, values: dict[str, Any], ctx: str) -> None:
    """Per-edge metaparameter instantiation (esm-spec §9.7.6 binding site 1):
    substitute the bound names throughout the exported templates and index sets,
    then fold the structural sites that are now closed. A bound VALUE is a
    metaparameter expression (usually an integer literal, but possibly a symbolic
    ``NX*NY`` over the importer's still-open metaparameters); ``_fold_*`` leaves
    any site still carrying a free name symbolic for the importer's close."""
    newt: dict[str, Any] = {}
    for n, d in scope.templates.items():
        nd = _substitute_metaparams_decl(d, values)
        _fold_structural_sites(nd, ctx)
        newt[n] = nd
    scope.templates = newt
    newis: dict[str, Any] = {}
    for n, d in scope.index_sets.items():
        newis[n] = _substitute_metaparams(d, values)
    _fold_index_set_sizes(newis, ctx, strict=False)
    scope.index_sets = newis


# ---------------------------------------------------------------------------
# Import-edge renaming / namespacing + free-name rebinding (esm-spec §9.7.7)
# ---------------------------------------------------------------------------

_NAME_SEGMENT_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")


def _is_valid_dotted_name(s: str) -> bool:
    """Grammar for a ``prefix`` and for ``rename``/``rebind`` TARGETS (esm-spec
    §9.7.7): one or more ``[A-Za-z_][A-Za-z0-9_]*`` segments joined by single
    dots — the §4.6 scoped-reference shape. Keys are never grammar-checked: they
    must match whatever the target actually exports (or whatever occurs free)."""
    return bool(s) and all(_NAME_SEGMENT_RE.match(seg) for seg in s.split("."))


def _name_map(raw: Any, field: str, where: str) -> dict[str, str]:
    out: dict[str, str] = {}
    if raw is None:
        return out
    if not _is_object(raw):
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_RENAME_INVALID,
            f"{where}: `{field}` must be an object mapping names to names (esm-spec §9.7.7)",
        )
    for k, v in raw.items():
        ks = str(k)
        if ks == "":
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_RENAME_INVALID,
                f"{where}: `{field}` has an empty key (esm-spec §9.7.7)",
            )
        if not (isinstance(v, str) and _is_valid_dotted_name(v)):
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_RENAME_INVALID,
                f"{where}: `{field}`.{ks} target {v!r} is not a valid dotted "
                "identifier (segments [A-Za-z_][A-Za-z0-9_]* joined by single "
                "dots; esm-spec §9.7.7)",
            )
        out[ks] = str(v)
    return out


#: Scalar Expression-node fields whose string value names an AXIS / index set
#: (rewritten by the index-set rename map, param-shadowed like §9.6.1).
#: ``var`` is ``integral``'s integration variable (esm-spec §4.2) — the same
#: kind of axis-naming scalar as ``wrt``/``dim``, so an imported `integral`
#: rewrite rule follows its axis under rename exactly as a ``D`` rule does.
_RENAME_AXIS_KEYS = _AXIS_KEYS

#: ``integral`` bound fields (esm-spec §4.2). Unlike ``var`` these are full
#: Expression positions — a numeric literal, a parameter reference, an AST
#: subtree — so they stay variable-reference positions for ``varmap``; only a
#: bare string naming a RENAMED index set (the cumulative form
#: ``"upper": "x"``) is an axis occurrence and follows the rename (§9.7.7).
_RENAME_BOUND_KEYS = ("lower", "upper")

#: Object keys whose values are never variable-reference positions for the
#: rename walk: the protected, axis, node-header and op-parameterizing registry
#: kinds (``_RENAME_PROTECTED_KEYS`` in the Julia reference). ``from``,
#: ``wrt``/``dim``, apply-``name``, and ``of`` are handled positionally in the
#: walk.
_RENAME_PROTECTED_KEYS = _PROTECTED_KEYS | _AXIS_KEYS | _NODE_HEADER_KEYS | _REGISTRY_KEYS

#: Object keys whose values a variable-reference collector must NOT descend
#: into: ``from`` / ``wrt`` / ``dim`` name index sets, ``of`` names bound index
#: symbols, and the protected structural fields are never variable positions.
#: Mirrors the positional skips of :func:`_rename_walk` for the reference
#: inventory of :func:`_collect_ref_names`.
_REF_NAME_SKIP_KEYS = (
    _RENAME_PROTECTED_KEYS | frozenset({"from", "of"}) | frozenset(_RENAME_AXIS_KEYS)
)


def _is_join_on_pairs(value: Any) -> bool:
    """Is ``value`` a join clause's ``on`` — a list of ``[left, right]`` key-column
    pairs (esm-spec §4.9.5)? ``on`` occurs in exactly one place in the schema, a
    ``join`` clause, and its shape is unambiguous, so the key plus this test is a
    sound positional guard."""
    return _is_array(value) and all(_is_array(pair) and len(pair) == 2 for pair in value)


def _rename_join_on(value: Any, isetmap: dict[str, str], fallback=None) -> Any:
    """Rewrite a join clause's ``on`` key columns under an index-set rename
    (esm-spec §9.7.7 / §4.7 transitivity list).

    An ``on`` name resolves as a LOOP SYMBOL, then the INDEX SET one of the
    node's ranges draws ``{from}``, then a DATA COLUMN (CONFORMANCE_SPEC §5.5.8).
    Only the middle class is an axis occurrence, and a rename map is keyed by
    axis name, so an entry follows the rename **iff** it is a key of ``isetmap``.
    Anything else — a loop symbol, a data-column name — is handed to
    ``fallback`` (the caller's ordinary treatment for a bare string in this
    position: the §9.7.7 ``varmap`` fold, or identity at a mount edge), so this
    rule only ever ADDS the axis case. The ``isetmap`` test runs on the name AS
    SPELLED, before any fallback, so the two maps cannot chain.

    Without this, an ``on`` column naming a renamed axis would keep naming the
    pre-rename axis and resolve against nothing."""
    if fallback is None:

        def fallback(e):
            return e

    def one(e):
        if isinstance(e, str):
            return isetmap[e] if e in isetmap else fallback(e)
        return e

    return [[one(e) for e in pair] for pair in value]


def _rename_walk(
    x: Any, varmap: dict[str, str], isetmap: dict[str, str], tplmap: dict[str, str]
) -> Any:
    """One transitive-substitution pass over an imported declaration (esm-spec
    §9.7.7): ``varmap`` (renamed open metaparameters + rebound free names)
    rewrites bare strings in variable-reference positions; ``isetmap`` rewrites
    index-set reference positions (``{"from": …}`` values, the ``wrt``/``dim``/
    ``var`` axis fields, a bare-axis-name ``integral`` ``lower``/``upper``
    bound, and the ``where.*.shape`` match-scoping index-set names, in
    ``body`` and ``match`` alike); ``tplmap`` rewrites
    ``apply_expression_template.name``. Structural scalar fields
    (:data:`_RENAME_PROTECTED_KEYS`) and bound-index lists (range ``of``) are
    never rewritten. Pure syntactic substitution — no evaluation.

    ``where`` is handled positionally (never by the protected-key copy that
    metaparameter substitution uses, esm-spec §9.7.7): a ``where`` block is a
    map ``{paramName: {shape: [indexSetName, …]}}``. Rename renames templates,
    index sets, and metaparameters — NOT template-internal param names — so the
    constraint KEYS (param names) are copied verbatim while each constraint's
    ``shape`` entries are mapped through ``isetmap`` exactly like a ``wrt``/
    ``from`` reference (an unmapped name stays as spelled). Without this the rule
    body/registry would use the renamed set while ``where`` still named the
    original, and registration would fail with
    ``template_constraint_unknown_index_set``."""

    # Routed through the shared functional rebuild
    # (:func:`json_walk._rewrite_json`, ``share=False``): these imported-decl
    # trees are UNSHARED, so every dict / list is rebuilt fresh with no memo, and
    # each dict item is dispatched positionally — ``from`` / ``wrt`` / ``dim``
    # name index sets (``isetmap``), an apply ``name`` names a template
    # (``tplmap``), ``where`` is a match-scoping block, ``of`` + the protected
    # scalar fields are copied verbatim, and every other bare string in a
    # variable-reference position folds through ``varmap``.
    def _item(node: dict, key: str, value: Any, recurse) -> Any:
        ks = str(key)
        if ks == "from" and isinstance(value, str):
            return isetmap.get(value, value)
        if ks in _RENAME_AXIS_KEYS and isinstance(value, str):
            return isetmap.get(value, value)
        if ks in _RENAME_BOUND_KEYS and isinstance(value, str) and value in isetmap:
            return isetmap[value]
        if ks == "name" and isinstance(value, str) and str(node.get("op")) == APPLY_OP:
            return tplmap.get(value, value)
        if ks == "where" and _is_object(value):
            return _rename_where(value, isetmap)
        if ks == "on" and _is_join_on_pairs(value):
            # A join clause's key columns (esm-spec §4.9.5). Only an entry that
            # is a KEY of `isetmap` is an axis occurrence; a loop symbol or a
            # data-column name keeps the varmap fold it had before this rule
            # existed.
            return _rename_join_on(value, isetmap, lambda e: varmap.get(e, e))
        if ks in _NAME_KEYED_MAP_KEYS and _is_object(value):
            # A map keyed by author-chosen names (a `ranges` loop symbol, an
            # apply-node `bindings` param): an entry name is a declared name, not
            # a field, so it is never dispatched on (esm-spec §9.7.6 map-key
            # rule). A `ranges` entry named `dim` still has its `from` renamed.
            return {
                name: _rename_walk(entry, varmap, isetmap, tplmap) for name, entry in value.items()
            }
        if ks == "of" or ks in _RENAME_PROTECTED_KEYS:
            return copy.deepcopy(value)
        return recurse(value)

    return _rewrite_json(x, on_str=lambda s: varmap.get(s, s), on_value=_item, share=False)


def _rename_where(whr: Any, isetmap: dict[str, str]) -> Any:
    """Rewrite a ``where`` match-scoping block (esm-spec §9.6.1) under an
    import-edge index-set rename (esm-spec §9.7.7). Constraint KEYS (param names)
    are copied verbatim — rename never touches template-internal param names —
    and each constraint's ``shape`` entries (index-set names) are mapped through
    ``isetmap``, with any unmapped name left as spelled (the body-reference
    rule)."""
    out: dict[str, Any] = {}
    for p, cobj in whr.items():
        if _is_object(cobj):
            cout: dict[str, Any] = {}
            for ck, cv in cobj.items():
                if str(ck) == "shape" and _is_array(cv):
                    cout[str(ck)] = [
                        isetmap.get(e, e) if isinstance(e, str) else copy.deepcopy(e) for e in cv
                    ]
                else:
                    cout[str(ck)] = copy.deepcopy(cv)
            out[str(p)] = cout
        else:
            out[str(p)] = copy.deepcopy(cobj)
    return out


def _rename_decl(
    decl: Any, varmap: dict[str, str], isetmap: dict[str, str], tplmap: dict[str, str]
) -> Any:
    """:func:`_rename_walk` over one template declaration with the §9.6.1
    shadowing rule: the template's own ``params`` shadow like-named entries of
    ``varmap`` and ``isetmap`` inside its ``body``/``match``. ``tplmap`` is never
    shadowed — params do not bind template names."""
    params = decl.get("params") if _is_object(decl) else None
    v2, i2 = varmap, isetmap
    if _is_array(params) and params:
        pset = {str(p) for p in params if isinstance(p, str)}
        if any(p in varmap for p in pset):
            v2 = {k: val for k, val in varmap.items() if k not in pset}
        if any(p in isetmap for p in pset):
            i2 = {k: val for k, val in isetmap.items() if k not in pset}
    return _rename_walk(decl, v2, i2, tplmap)


# ---------------------------------------------------------------------------
# Mount-edge index-set renaming (esm-spec §4.7 "Mount-edge index-set renaming")
# ---------------------------------------------------------------------------


def _mount_rename_walk(x: Any, m: dict[str, str]) -> None:
    """One index-set substitution pass, IN PLACE, over a fully resolved mounted
    document (esm-spec §4.7 "Mount-edge index-set renaming", transitivity list).

    Deliberately NOT :func:`_rename_walk`: that walk is written for template and
    index-set DECLARATIONS, where ``from`` only ever occurs as a range reference
    and every bare string is a variable-reference position. A mount carries a
    whole component, where ``from`` also names a data source
    (``Parameter.update.from``), a coupling endpoint (``variable_map.from``) and
    a connector endpoint, and where ``shape`` lists, ``Assertion.coords`` keys
    and ``DataSourceSelectAxis.gated_by`` name axes no declaration walk ever
    sees. So this walk touches ONLY positions that are index-set names *by
    position* and never rewrites a bare string on its own account — a name it
    does not recognise is left exactly as spelled."""
    if isinstance(x, list):
        for v in x:
            _mount_rename_walk(v, m)
        return
    if not _is_object(x):
        return

    # An ExpressionNode is identified by its ``op``; only there are wrt/dim/var,
    # the ``integral`` bounds and ``ranges`` axis positions (§4.2 / §4.3.1).
    is_node = isinstance(x.get("op"), str)
    if is_node:
        for k in (*_RENAME_AXIS_KEYS, *_RENAME_BOUND_KEYS):
            v = x.get(k)
            if isinstance(v, str) and v in m:
                x[k] = m[v]
        ranges = x.get("ranges")
        if _is_object(ranges):
            for rv in ranges.values():
                # ``{"from": <index set>}``; a range's own ``of`` is a list of
                # BOUND SYMBOLS, never index-set names.
                if _is_object(rv):
                    frm = rv.get("from")
                    if isinstance(frm, str) and frm in m:
                        rv["from"] = m[frm]
        # ``join.<i>.on`` key columns (§4.9.5): an entry follows the rename iff
        # it names a renamed index set; a loop symbol or a data-column name is
        # left as spelled. A clause's ``syms`` are bound symbols, never axes.
        join = x.get("join")
        if _is_array(join):
            for clause in join:
                if _is_object(clause) and _is_join_on_pairs(clause.get("on")):
                    clause["on"] = _rename_join_on(clause["on"], m)
    else:
        # ``ModelVariable``/``Parameter`` ``shape`` and a ``where`` constraint's
        # ``shape`` are ordered index-set names; an ExpressionNode ``shape``
        # (``reshape``'s target extents) and a ``FunctionTable`` ``shape`` are
        # integers, so the ``is_node`` guard plus the string test cover both.
        shape = x.get("shape")
        if _is_array(shape):
            x["shape"] = [m.get(e, e) if isinstance(e, str) else e for e in shape]

    # ``DataSourceSelectAxis.gated_by`` names a ``kind: "derived"`` set.
    gated = x.get("gated_by")
    if isinstance(gated, str) and gated in m:
        x["gated_by"] = m[gated]

    # A nested mount edge's ``lift_over`` names axes of the document renamed.
    lift = x.get("lift_over")
    if _is_array(lift):
        x["lift_over"] = [m.get(e, e) if isinstance(e, str) else e for e in lift]

    # ``Assertion.coords`` KEYS are spatial index-set names (§6.6.5).
    coords = x.get("coords")
    if _is_object(coords) and any(k in m for k in coords):
        x["coords"] = {m.get(k, k): v for k, v in coords.items()}

    for v in x.values():
        _mount_rename_walk(v, m)


@dataclass(frozen=True)
class NestedAxisEdge:
    """The mount edge that can rename an axis a document holds only through a
    mount nested inside it (esm-spec §4.7 "Renaming is per edge")."""

    #: The document that carries the edge.
    file: str
    #: The edge's ``ref``, as written there.
    ref: str
    #: The axis's name in the document the edge mounts: the key an
    #: ``index_set_rename`` on this edge uses.
    key: str


def rename_advice(edges: list[NestedAxisEdge], axis: str, to: str) -> str:
    prefix = "Rename all contributing edges together.\n" if len(edges) > 1 else ""
    return prefix + "\n".join(
        f"Index set '{axis}' reaches the mounted document only through a mount nested "
        f"inside it, so rename it at that nested mount's edge, in {edge.file}, not at "
        f"the outer edge: {rename_example(edge.ref, edge.key, to)}."
        for edge in edges
    )


def rename_example(ref: str, key: str, to: str) -> str:
    """A mount edge renaming one axis, as a diagnostic shows it."""
    return json.dumps({"ref": ref, "index_set_rename": {key: to}})


def apply_mount_index_set_rename(
    doc: Any,
    rename_raw: Any,
    where: str,
    nested_edge: Callable[[str], list[NestedAxisEdge] | None] = lambda _name: None,
) -> None:
    """Apply a mount edge's ``index_set_rename`` to a FULLY RESOLVED mounted
    document, in place (esm-spec §4.7 "Mount-edge index-set renaming").

    Runs at pipeline step 2: after the referenced document has resolved as a
    complete document (its own imports, this edge's ``bindings`` and §9.7.10
    injection, its metaparameter close and the §9.6.3 fixpoint) and BEFORE its
    ``index_sets`` merge into the mounting registry — so the map's KEYS speak
    the mounted document's own post-resolution vocabulary, exactly as §9.7.7's
    ``rename`` speaks the import target's export vocabulary.

    An absent, ``None`` or empty map is the identity and leaves ``doc``
    untouched, which is what makes the field purely additive.

    ``nested_edge`` finds the edge an axis only a nested mount contributes is
    renamed at, for the diagnostic that refuses to rename it here."""
    if rename_raw is None or not _is_object(doc):
        return
    requested = _name_map(rename_raw, "index_set_rename", where)

    declared = list((doc.get("index_sets") or {}).keys()) if _is_object(doc) else []

    # Renames never invent names (esm-spec §4.7, mirroring §9.7.7).
    for key, to in requested.items():
        if key not in declared:
            nested = nested_edge(key)
            advice = "" if nested is None else f". {rename_advice(nested, key, to)}"
            raise ExpressionTemplateError(
                SUBSYSTEM_INDEX_SET_RENAME_UNKNOWN_NAME,
                f"{where}: `index_set_rename` names index set {key!r}, which the "
                "resolved mounted document does not declare (it declares: "
                f"{', '.join(declared) if declared else 'none'}). Keys speak the "
                "MOUNTED document's own post-resolution vocabulary (esm-spec §4.7 "
                f'"Mount-edge index-set renaming"){advice}',
            )

    rename_index_sets(doc, requested, where)


def rename_index_sets(doc: dict[str, Any], renames: dict[str, str], where: str) -> None:
    """Rewrite the index sets ``renames`` names throughout the mounted document
    ``doc``, in place. A name ``doc`` does not declare is no error here: the map
    of an enclosing edge speaks the vocabulary of the document around ``doc``."""
    declared = list(doc.get("index_sets") or {})
    # Identity entries are no-ops; everything else must land on a distinct name.
    changed = {o: n for o, n in renames.items() if o != n}
    if not changed:
        return
    finals: list[str] = []
    for name in declared:
        final = changed.get(name, name)
        if final in finals:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_RENAME_COLLISION,
                f"{where}: `index_set_rename` maps two index sets onto {final!r}; "
                "post-rename names must be distinct within one mount edge "
                "(esm-spec §4.7 / §9.7.7)",
            )
        finals.append(final)

    _mount_rename_walk(doc, changed)

    # Re-key the registry last, preserving declaration order, and rewrite each
    # ragged/derived ``of`` parent list (an index-set-name list — unlike a
    # range's ``of``, which the walk deliberately leaves alone).
    sets = doc.get("index_sets")
    if _is_object(sets):
        renamed: dict[str, Any] = {}
        for name, decl in sets.items():
            if _is_object(decl) and _is_array(decl.get("of")):
                decl["of"] = [changed.get(e, e) if isinstance(e, str) else e for e in decl["of"]]
            renamed[changed.get(name, name)] = decl
        doc["index_sets"] = renamed


def _collect_bound_syms(out: set, x: Any) -> set:
    """Bound index symbols (loop symbols) of a subtree: the ``output_idx`` entries
    and ``ranges`` keys of every Expression node, at any nesting depth — the
    binder definition of the ``reserved_index_symbol`` rule (esm-spec §4.9.1.1),
    which is not limited to ``faq`` (``argmin`` / ``argmax`` bind the same way).
    Rebinding one would desynchronize the ranges KEYS from their ``expr``
    occurrences, so it is rejected outright; a metaparameter spelled like one is
    ``metaparameter_name_conflict``."""

    def _visit(node: dict[str, Any], _path: str) -> None:
        if node.get("op") is not None:
            oi = node.get("output_idx")
            if _is_array(oi):
                for e in oi:
                    if isinstance(e, str):
                        out.add(str(e))
            rg = node.get("ranges")
            if _is_object(rg):
                for k in rg.keys():
                    out.add(str(k))

    _walk_json(x, on_obj=_visit)
    return out


def _collect_ref_names(out: set, x: Any, shadowed: set) -> set:
    """Every bare string in a variable-reference position of a declaration (the
    positions ``varmap`` would rewrite), minus the per-template ``params`` shadow
    set. Used for the rebind occurs-check and the freshness (collision) guard.
    Prunes exactly what :func:`_rename_walk` does not rewrite through ``varmap``,
    including its name-keyed map rule: an entry name is never tested against
    the skip set."""

    def rec(node: Any) -> None:
        if isinstance(node, str):
            if node not in shadowed:
                out.add(node)
        elif _is_array(node):
            for child in node:
                rec(child)
        elif _is_object(node):
            for key, value in node.items():
                if key in _REF_NAME_SKIP_KEYS:
                    continue
                if key in _NAME_KEYED_MAP_KEYS and _is_object(value):
                    for entry in value.values():
                        rec(entry)
                else:
                    rec(value)

    rec(x)
    return out


def _apply_edge_renames(scope: _TemplateScope, entry: Any, origin: str, ref: str) -> _TemplateScope:
    """Apply one import edge's ``prefix`` / ``rename`` / ``rebind`` (esm-spec
    §9.7.7) to the target's SURVIVING export scope — templates after ``only``,
    all index sets, and metaparameters still open after this edge's ``bindings``
    — transitively through every occurrence inside the surviving declarations.
    Runs after ``bindings`` instantiation and ``only`` filtering, before the
    §9.7.4/§9.7.5 merge, so dedup and conflict detection operate on post-rename
    names. Pure load-time substitution."""
    where = f"{origin}: import of '{ref}'"
    prefix_raw = entry.get("prefix")
    rename = _name_map(entry.get("rename"), "rename", where)
    rebind = _name_map(entry.get("rebind"), "rebind", where)
    if prefix_raw is not None and not (
        isinstance(prefix_raw, str) and _is_valid_dotted_name(prefix_raw)
    ):
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_RENAME_INVALID,
            f"{where}: `prefix` {prefix_raw!r} is not a valid dotted identifier "
            "(segments [A-Za-z_][A-Za-z0-9_]* joined by single dots; "
            "esm-spec §9.7.7)",
        )
    prefix = None if prefix_raw is None else str(prefix_raw)
    if prefix is None and not rename and not rebind:
        return scope

    # --- `rename` keys must name a surviving exported name (typo protection) ---
    exported: set = set()
    exported.update(scope.templates.keys())
    exported.update(scope.index_sets.keys())
    exported.update(scope.metaparams.keys())
    for k in rename:
        if k not in exported:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_RENAME_UNKNOWN_NAME,
                f"{where}: `rename` names '{k}', which the target does not "
                "export at this edge (the surviving exports are templates after "
                "`only`, index sets, and metaparameters left open by this "
                "edge's `bindings`; esm-spec §9.7.7)",
            )

    def _final(n: str) -> str:
        if n in rename:
            return rename[n]
        return n if prefix is None else f"{prefix}.{n}"

    tplmap = {n: _final(n) for n in scope.templates}
    isetmap = {n: _final(n) for n in scope.index_sets}
    metamap = {n: _final(n) for n in scope.metaparams}

    # --- per-namespace final-name uniqueness ---
    for what, m in (("template", tplmap), ("index set", isetmap), ("metaparameter", metamap)):
        seen: dict[str, str] = {}
        for o, n in m.items():
            if n in seen:
                raise ExpressionTemplateError(
                    OPERATOR_IMPORT_RENAME_COLLISION,
                    f"{where}: {what} names '{seen[n]}' and '{o}' both map to "
                    f"'{n}' after renaming (esm-spec §9.7.7)",
                )
            seen[n] = o

    # --- free / bound name inventory over the surviving declarations ---
    free: set = set()
    bound: set = set()
    params_all: set = set()
    for d in scope.templates.values():
        _collect_bound_syms(bound, d)
        shadowed: set = set()
        params = d.get("params") if _is_object(d) else None
        if _is_array(params):
            for p in params:
                if isinstance(p, str):
                    shadowed.add(str(p))
        params_all.update(shadowed)
        _collect_ref_names(free, d, shadowed)
    for d in scope.index_sets.values():
        for f in ("offsets", "values"):
            v = d.get(f) if _is_object(d) else None
            if isinstance(v, str):
                free.add(str(v))
    free -= set(scope.metaparams.keys())  # declared names are not free

    # --- `rebind` keys must denote free names (typo protection) ---
    for k in rebind:
        if k in exported:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_REBIND_UNKNOWN_NAME,
                f"{where}: `rebind` names '{k}', a declared name of the target "
                "(template / index set / metaparameter) — `rebind` addresses "
                "only free names; use `rename` for declared names "
                "(esm-spec §9.7.7)",
            )
        if k in bound:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_RENAME_INVALID,
                f"{where}: `rebind` key '{k}' is a bound index symbol "
                "(`output_idx` / `ranges`) of an imported template, not a free "
                "name (esm-spec §9.7.7)",
            )
        if k not in free:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_REBIND_UNKNOWN_NAME,
                f"{where}: `rebind` names '{k}', which does not occur free in "
                "the imported declarations (esm-spec §9.7.7)",
            )

    # --- freshness guard: new bare names must not capture / merge ---
    taken: set = set(free - set(rebind.keys())) | bound | params_all
    newnames: list[str] = []
    for o, n in metamap.items():
        if o != n:
            newnames.append(n)
    for o, n in rebind.items():
        if o != n:
            newnames.append(n)
    for t in newnames:
        if t in taken:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_RENAME_COLLISION,
                f"{where}: renamed/rebound name '{t}' collides with a name "
                "still in use inside the imported declarations (a remaining "
                "free name, a bound index symbol, a template param, or another "
                "rename/rebind target; esm-spec §9.7.7)",
            )
        taken.add(t)

    # --- apply (identity entries dropped; one simultaneous substitution) ---
    varmap: dict[str, str] = {}
    for o, n in metamap.items():
        if o != n:
            varmap[o] = n
    for o, n in rebind.items():
        if o != n:
            varmap[o] = n
    iset_changed = {o: n for o, n in isetmap.items() if o != n}
    tpl_changed = {o: n for o, n in tplmap.items() if o != n}

    newt: dict[str, Any] = {}
    for n, d in scope.templates.items():
        nd = _rename_decl(d, varmap, iset_changed, tpl_changed)
        # esm 2.4.0 (esm-spec §9.6.12 "Provenance"): the defined operator a
        # definition defines is decided in the library's own scope, so renaming
        # its key on import does not change it.
        if tplmap[n] != n and _is_object(nd) and nd.get("defines") is None:
            from .lower_expression_templates import _definition_defines

            nd = dict(nd)
            nd["defines"] = _definition_defines(n, d)
        newt[tplmap[n]] = nd
    scope.templates = newt

    newi: dict[str, Any] = {}
    for n, d in scope.index_sets.items():
        nd = _rename_walk(d, varmap, iset_changed, tpl_changed)
        of = nd.get("of") if _is_object(nd) else None
        if _is_array(of):
            nd["of"] = [iset_changed.get(e, e) if isinstance(e, str) else e for e in of]
        newi[isetmap[n]] = nd
    scope.index_sets = newi

    newm: dict[str, Any] = {}
    for n, d in scope.metaparams.items():
        newm[metamap[n]] = d
    scope.metaparams = newm
    return scope


def _load_import_raw(ref: str, base_dir: str, origin: str):
    """Resolve a §9.7 template-library ``ref`` to ``(raw, new_base_dir)`` via the
    shared §4.7 loader (:func:`json_walk.load_ref_raw`), reporting failures with
    ``template_import_unresolved``."""
    return load_ref_raw(
        ref, base_dir, code=OPERATOR_IMPORT_UNRESOLVED, subject="template-library", origin=origin
    )


def _canonical_ref(ref: str, base_dir: str) -> str:
    """Canonical key for a reference, used for import-cycle detection: URLs
    as-is; local paths resolved to absolute paths (as §4.7). A standard-library
    ref keys on its bundled file, one-to-one with its ``esm:std/<file>`` name."""
    ref = expand_ref_env(ref, base_dir)
    if ref.startswith("http://") or ref.startswith("https://"):
        return ref
    return os.path.abspath(os.path.join(base_dir, ref))


def _validate_import_target_schema(raw: Any, ref: str, origin: str) -> None:
    # Lazy import: parse.py imports lower_expression_templates lazily, and
    # template_imports is imported from parse.load — avoid a module cycle.
    import jsonschema

    from .parse import _get_schema

    try:
        jsonschema.validate(raw, _get_schema())
    except jsonschema.ValidationError as e:
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_UNRESOLVED,
            f"{origin}: import target '{ref}' failed schema validation: {e.message}",
        ) from e


def _resolve_import_entry(
    entry: Any, base_dir: str, stack: list[str], origin: str
) -> _TemplateScope:
    """Resolve ONE ``expression_template_imports`` entry (esm-spec §9.7.2):
    load the target (path-scoped cycle detection over canonical refs, as
    §4.7), verify library purity, resolve the target recursively in its own
    scope, instantiate at this edge's ``bindings``, then apply ``only``
    visibility filtering."""
    from .lower_expression_templates import reject_expression_templates_pre_v04
    from .units import reject_const_units_pre_v12

    if not _is_object(entry):
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_UNRESOLVED,
            f"{origin}: operator_imports entries must be objects with a `ref` field",
        )
    ref = entry.get("ref")
    if not isinstance(ref, str) or not ref:
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_UNRESOLVED,
            f"{origin}: operator_imports entry requires a non-empty string `ref`",
        )
    canonical = _canonical_ref(ref, base_dir)
    if canonical in stack:
        cyc = stack[stack.index(canonical) :] + [canonical]
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_CYCLE,
            f"{origin}: import-graph cycle detected: {' -> '.join(cyc)} (esm-spec §9.7.2)",
        )

    raw, target_dir = _load_import_raw(ref, base_dir, origin)
    # Version gates on the target, judged against the library's own `esm`
    # (esm-spec §9.6.5, §4.7 "Each file is held to its own declared `esm`
    # version"): the template-machinery constructs, and declared `units` on an
    # expression node in a template body (§4.8.5 item 6).
    reject_expression_templates_pre_v04(raw)
    reject_template_imports_pre_v08(raw)
    reject_const_units_pre_v12(raw)

    # Library purity (esm-spec §9.7.1): the reference mechanisms are disjoint —
    # a coupling-library file (top-level `coupling_roles`) is imported via a
    # coupling_import coupling entry, never as a template library (esm-spec
    # §10.9). Checked before the generic not-library diagnostic so the more
    # specific cause is reported.
    if _is_object(raw) and "coupling_roles" in raw:
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_IS_COUPLING_LIBRARY,
            f"{origin}: import target '{ref}' is a coupling-library file "
            "(has `coupling_roles`), not a template library (esm-spec §10.9)",
        )

    # Library purity (esm-spec §9.7.1): the two reference mechanisms are
    # disjoint — a component/subsystem file is not importable as a library.
    if not _is_template_library_doc(raw):
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_NOT_LIBRARY,
            f"{origin}: import target '{ref}' lacks top-level "
            "`operators` — not a template-library file "
            "(esm-spec §9.7.1)",
        )
    for k in _LIBRARY_FORBIDDEN_KEYS:
        if k in raw:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_NOT_LIBRARY,
                f"{origin}: import target '{ref}' declares `{k}` — not a "
                "pure template-library file (esm-spec §9.7.1)",
            )
    _validate_import_target_schema(raw, ref, origin)

    stack.append(canonical)
    try:
        scope = _process_library(raw, target_dir, stack, f"{origin} -> {ref}")
    finally:
        stack.pop()

    # Edge metaparameter bindings (esm-spec §9.7.6 binding site 1). A binding
    # VALUE may be a metaparameter expression over the importer's metaparameters
    # (e.g. `NX*NY`); at an import edge the importer's names are not yet closed
    # (innermost-first), so the value is carried SYMBOLICALLY into the child and
    # folds when the importing document closes (§9.7.6 "Binding value flow").
    bindings_raw = entry.get("bindings")
    values: dict[str, Any] = {}
    if _is_object(bindings_raw):
        for name, v in bindings_raw.items():
            if name not in scope.metaparams:
                raise ExpressionTemplateError(
                    OPERATOR_IMPORT_UNKNOWN_NAME,
                    f"{origin}: import of '{ref}' binds metaparameter "
                    f"'{name}', which the target neither declares nor "
                    "re-exports (esm-spec §9.7.6)",
                )
            values[name] = require_meta_expr(v, f"{origin}: import of '{ref}', binding '{name}'")
    if values:
        _instantiate_scope(scope, values, f"{origin} -> {ref}")
        for name in values:
            scope.metaparams.pop(name, None)

    # `only` visibility filtering (esm-spec §9.7.2) — after the target's own
    # internal wiring resolved in its own scope.
    only = entry.get("only")
    if _is_array(only):
        keep = [str(n) for n in only]
        for n in keep:
            if n not in scope.templates:
                raise ExpressionTemplateError(
                    OPERATOR_IMPORT_UNKNOWN_NAME,
                    f"{origin}: `only` names template '{n}', which '{ref}' "
                    "does not declare (esm-spec §9.7.2)",
                )
        keepset = set(keep)
        # esm-spec §9.7.2 / §9.6.4 rule 5 (Option B): `only` filters the
        # importer's EXPLICIT visibility, but the kept templates' bodies may
        # reference other "internal-wiring" templates that resolved in the
        # target's own scope (a BC rule referencing an interior stencil). With
        # bodies no longer inlined (§9.7.3), those referenced templates must be
        # carried along as the transitive reference closure, or the surviving
        # references would dangle. `only` is respected automatically —
        # materialization is by reference closure. Carried entries participate
        # in §9.7.4 dedup/conflict checks like any import.
        closure: set[str] = set()
        wstack: list[str] = []
        for n in keep:
            body = scope.templates[n].get("body") if _is_object(scope.templates[n]) else None
            wstack.extend(_collect_apply_names([], body))
        while wstack:
            r = wstack.pop()
            if r in keepset or r in closure or r not in scope.templates:
                continue
            closure.add(r)
            rbody = scope.templates[r].get("body") if _is_object(scope.templates[r]) else None
            wstack.extend(_collect_apply_names([], rbody))
        scope.templates = {n: d for n, d in scope.templates.items() if n in keepset or n in closure}

    # Import-edge renaming / namespacing / free-name rebinding (esm-spec
    # §9.7.7): after `bindings` instantiation and `only` filtering, before the
    # §9.7.4/§9.7.5 merge, so dedup and conflict detection operate on
    # post-rename names.
    _apply_edge_renames(scope, entry, origin, ref)
    return scope


def _process_library(raw: Any, base_dir: str, stack: list[str], origin: str) -> _TemplateScope:
    """Resolve a template-library document in its OWN scope: its imports
    (depth-first post-order), then its own templates / index sets /
    metaparameters appended in declaration order (esm-spec §9.7.4), then
    §9.7.3 body composition — so a BC-layer body reference to an imported
    interior stencil closes here, before any ``only`` filtering by a
    downstream importer."""
    scope = _TemplateScope()
    imports = raw.get("operator_imports")
    if _is_array(imports):
        for entry in imports:
            sub = _resolve_import_entry(entry, base_dir, stack, origin)
            _merge_scope(scope, sub, origin)

    own: dict[str, Any] = {}
    tpl = raw.get("operators")
    if _is_object(tpl):
        for n, d in tpl.items():
            own[str(n)] = copy.deepcopy(d)
    # Lazy import (see the module-level json_walk note): keeps this module free
    # of a module-level lower_expression_templates import, so lower can import
    # ``_compose_template_bodies`` from here without a cycle.
    from .lower_expression_templates import _validate_templates

    _validate_templates(own, origin)
    for n, d in own.items():
        _lower_library_template_enums(raw, n, d, origin)
    for n, d in own.items():
        _merge_named(scope.templates, n, d, OPERATOR_IMPORT_NAME_CONFLICT, "template", origin)

    isets = raw.get("index_sets")
    if _is_object(isets):
        for n, d in isets.items():
            _merge_named(
                scope.index_sets,
                str(n),
                copy.deepcopy(d),
                OPERATOR_IMPORT_INDEX_SET_CONFLICT,
                "index set",
                origin,
            )

    for n, d in _collect_metaparam_decls(raw, origin).items():
        _merge_named(scope.metaparams, n, d, OPERATOR_IMPORT_NAME_CONFLICT, "metaparameter", origin)

    # §9.7.3 body composition in the library's own scope (decl objects are
    # mutated in place, so scope.templates sees the closed bodies).
    _compose_template_bodies(scope.templates, origin)
    _expand_library_enum_calls(raw, scope.templates, list(own), origin)
    # In the library's own scope, before an importing edge's ``bindings``
    # instantiate the templates and consume the names it closes.
    _reject_metaparameter_loop_symbols(scope.metaparams, origin, scope.templates)
    return scope


def _expand_library_enum_calls(
    library: Any, named: dict[str, Any], own_names: list[str], origin: str
) -> None:
    """Resolve the ``enum`` symbols a template library binds in its OWN calls
    (esm-spec §9.3, §9.7.5). After :func:`_lower_library_template_enums`, the
    only ``enum`` ops left in the library's scope are spelled with a template
    parameter. A call that binds such a parameter to a symbol is an instance
    (esm-spec §9.6.4 rule 3: the instance includes the symbols the call binds):
    the called template's body is lowered against the library's block for that
    instance, without expanding the call, and the call is re-pointed to the
    lowered body, registered as ``<name>.variant<k>``. The authored template
    keeps its body: the importer may still call it with a symbol of its own,
    which resolves at the importer's call site. Instances follow the reference
    DAG (a call that forwards a bound symbol into another call lowers that one
    too). An op the lowering leaves spelled with the calling template's own
    parameter stays open for the importer's binding. Runs after
    :func:`_compose_template_bodies`, so the reference DAG is acyclic."""
    from .lower_expression_templates import _canonical_compact, _template_bearing

    bearing = _template_bearing(named, lambda op: op == "enum")
    # (template, canonical bound symbols) -> (lowered body, the instance key of
    # each re-pointed reference in it, by node identity); children first.
    insts: dict[tuple[str, str], tuple[Any, dict[int, tuple[Any, tuple[str, str]]]]] = {}

    def bound_symbols(n: dict, caller_params: set, lits: dict) -> tuple[str, dict] | None:
        nm = n.get("name")
        if not (isinstance(nm, str) and bearing.get(nm, False)):
            return None
        b = n.get("bindings")
        if not _is_object(b):
            return None
        syms: dict[str, str] = {}
        for k, v in b.items():
            if not isinstance(v, str):
                continue
            if v in caller_params:
                if v in lits:
                    syms[str(k)] = lits[v]
            else:
                syms[str(k)] = v
        if not syms:
            return None
        return nm, syms

    def rebuild(n: dict, recurse, keep: str | None = None) -> dict:
        changed = False
        out: dict = {}
        for k, v in n.items():
            if k == keep:
                out[k] = v
                continue
            rv = recurse(v)
            if rv is not v:
                changed = True
            out[k] = rv
        return out if changed else n

    def repoint(body: Any, caller_params: set, lits: dict):
        refs: dict[int, tuple[Any, tuple[str, str]]] = {}

        def on_object(n: dict, recurse) -> Any:
            if n.get("op") != APPLY_OP:
                return rebuild(n, recurse)
            nn = rebuild(n, recurse, keep="name")
            bs = bound_symbols(n, caller_params, lits)
            if bs is None:
                return nn
            key = instance(bs[0], bs[1])
            if nn is n:
                nn = dict(n)
            refs[id(nn)] = (nn, key)
            return nn

        return _rewrite_json(body, on_object=on_object, share=True), refs

    def instance(name: str, syms: dict[str, str]) -> tuple[str, str]:
        decl = named[name]
        params = [p for p in decl.get("params", []) if isinstance(p, str)]
        lits = {p: syms[p] for p in params if p in syms}
        key = (name, _canonical_compact(lits))
        if key in insts:
            return key
        body = decl.get("body")

        # The bound symbols, written into the `enum` ops that spell them.
        def on_object(n: dict, recurse) -> Any:
            if n.get("op") != "enum":
                return rebuild(n, recurse)
            args = n.get("args")
            if not _is_array(args):
                return n
            na = [lits[a] if (isinstance(a, str) and a in lits) else a for a in args]
            if na == list(args):
                return n
            n2 = dict(n)
            n2["args"] = na
            return n2

        subst = _rewrite_json(body, on_object=on_object, share=True)
        open_decl = {"params": [p for p in params if p not in lits], "body": subst}
        lowered = _lower_library_template_body(library, name, open_decl, subst, origin)
        lowered, refs = repoint(lowered, set(params), lits)
        insts[key] = (lowered, refs)
        return key

    own_refs: dict[str, tuple[Any, dict]] = {}
    for n in own_names:
        decl = named.get(n)
        if not _is_object(decl) or "body" not in decl:
            continue
        if not any(bearing.get(r, False) for r in _collect_apply_names([], decl["body"])):
            continue
        params = {p for p in decl.get("params", []) if isinstance(p, str)}
        own_refs[n] = repoint(decl["body"], params, {})
    if not insts:
        return

    # Name the instances children first: a template after every template its
    # instances' bodies reference; each distinct lowered body of a template is
    # `<name>.variant<k>`, k in the order of the bodies' canonical bytes.
    final: dict[tuple[str, str], str] = {}

    def rename(body: Any, refs: dict) -> Any:
        def on_object(n: dict, recurse) -> Any:
            if n.get("op") != APPLY_OP:
                return rebuild(n, recurse)
            nn = rebuild(n, recurse, keep="name")
            hit = refs.get(id(n))
            if hit is None:
                return nn
            out = dict(nn)
            out["name"] = final[hit[1]]
            return out

        return _rewrite_json(body, on_object=on_object, share=True)

    by_name: dict[str, list[tuple[str, str]]] = {}
    for key in insts:
        by_name.setdefault(key[0], []).append(key)
    done: set[str] = set()

    def name_template(t: str) -> None:
        if t in done:
            return
        done.add(t)
        for key in by_name[t]:
            for _node, ck in insts[key][1].values():
                name_template(ck[0])
        bodies = [rename(*insts[k]) for k in by_name[t]]
        canon = [_canonical_compact(b) for b in bodies]
        distinct = sorted(set(canon))
        names: dict[str, str] = {}
        for i, c in enumerate(distinct, start=1):
            vn = f"{t}.variant{i}"
            while vn in named:
                vn += "_"
            nd = dict(named[t])
            nd["body"] = bodies[canon.index(c)]
            named[vn] = nd
            names[c] = vn
        for k, c in zip(by_name[t], canon):
            final[k] = names[c]

    for t in list(by_name):
        name_template(t)
    for n, (body, refs) in own_refs.items():
        named[n] = {**named[n], "body": rename(body, refs)}


def _lower_library_template_enums(library: Any, name: str, decl: Any, origin: str) -> None:
    """Lower the ``enum`` ops in one of a template library's OWN template bodies
    against the library's ``enums`` block (esm-spec §9.3), before the template
    reaches an importer whose block is a different one. An op spelled with one
    of the template's ``params`` stays open and resolves at the call site."""
    if not _is_object(decl) or "body" not in decl:
        return
    decl["body"] = _lower_library_template_body(library, name, decl, decl["body"], origin)


def _lower_library_template_body(library: Any, name: str, decl: Any, body: Any, origin: str) -> Any:
    """``body``, a body of the library's template ``name`` (``decl``), with its
    ``enum`` ops lowered against the library's ``enums`` block. An op spelled
    with one of ``decl``'s ``params`` stays open."""
    params = decl.get("params")
    open_names = (
        frozenset(p for p in params if isinstance(p, str)) if _is_array(params) else frozenset()
    )
    from .enums import EnumLoweringError, lower_enum_ops_for_file

    try:
        return lower_enum_ops_for_file(library, body, open_names)
    except EnumLoweringError as e:
        raise ExpressionTemplateError(
            e.code,
            f"{origin}: template '{name}': {e.message} — an `enum` op in a template "
            "library resolves against that library's own `enums` block (esm-spec §9.3)",
        ) from e


# ---------------------------------------------------------------------------
# Root-document resolution (the load-time entry point)
# ---------------------------------------------------------------------------


def _has_import_machinery(raw: Any) -> bool:
    if not _is_object(raw):
        return False
    if "operators" in raw or "metaparameters" in raw or "operator_imports" in raw:
        return True
    return any("operator_imports" in comp for _path, comp in _component_scopes(raw))


def _component_scopes(raw: Any) -> Iterator[tuple[str, dict]]:
    """The scopes of ``raw`` that may carry ``operator_imports`` (esm-spec
    §9.7.2): each model and reaction system and each subsystem below it at any
    depth, a component before its subsystems, with its document path
    (``models/A/subsystems/B``)."""

    def walk(comps: Any, prefix: str) -> Iterator[tuple[str, dict]]:
        if not _is_object(comps):
            return
        for name, comp in comps.items():
            if _is_object(comp):
                path = f"{prefix}/{pointer_token(name)}"
                yield path, comp
                yield from walk(comp.get("subsystems"), f"{path}/subsystems")

    if _is_object(raw):
        for compkind in _COMPONENT_KINDS:
            yield from walk(raw.get(compkind), compkind)


def _resolve_root_library(
    root: dict[str, Any],
    base_dir: str,
    stack: list[str],
    doc_meta: dict[str, Any],
    doc_isets: dict[str, Any],
) -> tuple[bool, dict[str, Any]]:
    """§9.7.4 (root template-library file): resolve the root document's OWN
    top-level ``expression_templates`` + imports in document scope, merging the
    imported ``index_sets`` and re-exported metaparameters into ``doc_isets`` /
    ``doc_meta`` (both mutated in place). Returns ``(is_library, top_templates)``;
    ``top_templates`` is empty when the root is not a library file."""
    is_library = "operators" in root
    top_templates: dict[str, Any] = {}
    if is_library:
        topscope = _TemplateScope()
        imports = root.get("operator_imports")
        if _is_array(imports):
            for entry in imports:
                sub = _resolve_import_entry(entry, base_dir, stack, "document")
                _merge_scope(topscope, sub, "document")
        own: dict[str, Any] = {}
        tpl = root["operators"]
        if _is_object(tpl):
            for n, d in tpl.items():
                own[str(n)] = d
        from .lower_expression_templates import _validate_templates

        _validate_templates(own, "document")
        for n, d in own.items():
            _merge_named(
                topscope.templates, n, d, OPERATOR_IMPORT_NAME_CONFLICT, "template", "document"
            )
        for n, d in topscope.index_sets.items():
            _merge_named(
                doc_isets, n, d, OPERATOR_IMPORT_INDEX_SET_CONFLICT, "index set", "document"
            )
        for n, d in topscope.metaparams.items():
            _merge_named(doc_meta, n, d, OPERATOR_IMPORT_NAME_CONFLICT, "metaparameter", "document")
        top_templates = topscope.templates
    return is_library, top_templates


def _resolve_component_imports(
    root: dict[str, Any],
    base_dir: str,
    stack: list[str],
    doc_meta: dict[str, Any],
    doc_isets: dict[str, Any],
) -> None:
    """§9.7.2 (per-component imports): resolve the ``operator_imports`` of each
    model / reaction system, and of each inline subsystem below it, in that
    scope, fold the
    effective template sequence into the scope's ``operators``
    block, and merge imported index sets / metaparameters into ``doc_isets`` /
    ``doc_meta``. ``root`` and the two registries are mutated in place."""
    for path, comp in _component_scopes(root):
        # A §4.7 ref-stub component (``{"ref": ...}``) is a mount edge, not a
        # concrete component: its optional ``expression_template_imports``
        # are a §9.7.10 form-A injection to be applied to the REFERENCED leaf
        # at ref-resolution time (parse._load_ref_data), never root-level
        # template machinery for the stub itself — which carries no
        # expression positions to lower. Consuming them here (folding into
        # the stub's ``expression_templates``) would strand the discretization
        # on the empty stub and leave the spliced leaf's rewrite-targets
        # unlowered. Leave them intact so resolve_model_refs /
        # resolve_subsystem_refs inject them into the spliced leaf.
        if "ref" in comp:
            continue
        imports = comp.get("operator_imports")
        if imports is None:
            continue
        cscope = _TemplateScope()
        corigin = path.replace("/", ".")
        if _is_array(imports):
            for entry in imports:
                sub = _resolve_import_entry(entry, base_dir, stack, corigin)
                _merge_scope(cscope, sub, corigin)
        tpl = comp.get("operators")
        if _is_object(tpl):
            own = {str(n): d for n, d in tpl.items()}
            from .lower_expression_templates import _validate_templates

            _validate_templates(own, corigin)
            for n, d in own.items():
                _merge_named(
                    cscope.templates, n, d, OPERATOR_IMPORT_NAME_CONFLICT, "template", corigin
                )
        for n, d in cscope.index_sets.items():
            _merge_named(doc_isets, n, d, OPERATOR_IMPORT_INDEX_SET_CONFLICT, "index set", corigin)
        for n, d in cscope.metaparams.items():
            _merge_named(doc_meta, n, d, OPERATOR_IMPORT_NAME_CONFLICT, "metaparameter", corigin)
        # The effective sequence (imports depth-first post-order, then
        # local declarations) becomes the component's template block; the
        # dict insertion order IS the §9.6.3 declaration order.
        comp["operators"] = cscope.templates
        del comp["operator_imports"]


def _close_document_metaparameters(
    doc_meta: dict[str, Any],
    api_raw: dict[str, Any],
    mount_declared: frozenset[str] = frozenset(),
) -> dict[str, int]:
    """§9.7.6 sites 4-5: close the document's metaparameters — already-closed
    edge bindings won earlier; now loader-API bindings (``api_raw``) win over
    declared defaults, and a name still open after both is
    ``metaparameter_unbound``. Returns the closed ``name -> int`` value map.

    ``mount_declared`` is the set of metaparameter names declared by the
    documents this one MOUNTS (§4.7, either mount form, transitively). A
    loader-API binding may name one of those: it is meaningful even though this
    document does not declare it, because the mount edge forwards it into the
    leaf's own close for the names the leaf declares. Such a name is accepted
    and CONSUMED here — it closes nothing in this scope, so it is absent from
    the returned map. A name in neither set is still a typo and still raises
    ``template_import_unknown_name``: bindings never invent metaparameters."""
    api: dict[str, int] = {}
    for k, v in api_raw.items():
        api[str(k)] = _require_int(v, f"loader API metaparameter '{k}'")
    for k in sorted(api):
        if k not in doc_meta and k not in mount_declared:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_UNKNOWN_NAME,
                f"loader API binds metaparameter '{k}', which neither this "
                "document nor any document it mounts declares "
                "(esm-spec §9.7.6)",
            )
    values: dict[str, int] = {}
    open_names: list[str] = []
    for name, decl in doc_meta.items():
        if name in api:
            values[name] = api[name]
        else:
            d = decl.get("default")
            if d is None:
                open_names.append(name)
            else:
                values[name] = d
    if open_names:
        raise ExpressionTemplateError(
            METAPARAMETER_UNBOUND,
            f"metaparameter(s) {', '.join(open_names)} still open after edge "
            "bindings, loader-API bindings, and defaults (esm-spec §9.7.6)",
        )
    return values


def _reject_metaparameter_loop_symbols(names: Any, origin: str, *trees: Any) -> None:
    """§9.7.6: a metaparameter name MUST NOT spell a loop symbol (a ``ranges``
    key or ``output_idx`` entry of an Expression node) anywhere in ``trees``
    (``metaparameter_name_conflict``). Substitution rewrites every bare string
    that spells a bound metaparameter, and inside the node that binds it a loop
    symbol is exactly such a string, so no field rule can tell the two apart."""
    if not names:
        return
    bound: set[str] = set()
    for t in trees:
        _collect_bound_syms(bound, t)
    for name in names:
        if name in bound:
            raise ExpressionTemplateError(
                METAPARAMETER_NAME_CONFLICT,
                f"{origin}: metaparameter '{name}' collides with a loop symbol "
                "(a `ranges` key or `output_idx` entry) (esm-spec §9.7.6)",
            )


def _reject_metaparameter_shadowing(
    root: dict[str, Any],
    top_templates: dict[str, Any],
    doc_meta: dict[str, Any],
    doc_isets: dict[str, Any],
) -> None:
    """§9.7.6 name-collision check: a document metaparameter MUST NOT shadow a
    visible index-set / variable / species / parameter name or a loop symbol
    (``metaparameter_name_conflict``)."""
    if doc_meta:
        visible = set(doc_isets.keys())
        for compkind in _COMPONENT_KINDS:
            comps = root.get(compkind)
            if not _is_object(comps):
                continue
            for comp in comps.values():
                if not _is_object(comp):
                    continue
                for blk in ("variables", "species", "parameters"):
                    b = comp.get(blk)
                    if _is_object(b):
                        visible.update(str(vn) for vn in b.keys())
        for name in doc_meta:
            if name in visible:
                raise ExpressionTemplateError(
                    METAPARAMETER_NAME_CONFLICT,
                    f"metaparameter '{name}' collides with a visible "
                    "variable/parameter/species/index-set name "
                    "(esm-spec §9.7.6)",
                )
        # Components carry their imported templates by now; ``top_templates``
        # is a root library's effective top-level sequence, imports included.
        _reject_metaparameter_loop_symbols(doc_meta, "document", root, top_templates)


def _substitute_closed_metaparameters(
    root: dict[str, Any],
    top_templates: dict[str, Any],
    doc_isets: dict[str, Any],
    values: dict[str, int],
) -> dict[str, Any]:
    """Expression-position substitution of the closed metaparameter ``values``
    across every component (template blocks via ``_substitute_metaparams_decl``,
    all other fields via ``_substitute_metaparams``), the root library templates,
    and the index-set registry. Returns the (possibly rebuilt) ``doc_isets``."""
    if values:
        for compkind in _COMPONENT_KINDS:
            comps = root.get(compkind)
            if not _is_object(comps):
                continue
            for comp in comps.values():
                if not _is_object(comp):
                    continue
                for k in list(comp.keys()):
                    if k == "operators" and _is_object(comp[k]):
                        tpl = comp[k]
                        for tn in list(tpl.keys()):
                            tpl[tn] = _substitute_metaparams_decl(tpl[tn], values)
                    else:
                        comp[k] = _substitute_metaparams_field(k, comp[k], values)
        for tn in list(top_templates.keys()):
            top_templates[tn] = _substitute_metaparams_decl(top_templates[tn], values)
        doc_isets = {n: _substitute_metaparams(d, values) for n, d in doc_isets.items()}
    return doc_isets


def _fold_closed_document(
    root: dict[str, Any],
    top_templates: dict[str, Any],
    doc_isets: dict[str, Any],
    *,
    strict: bool = True,
) -> None:
    """Fold the structural integer sites (``faq`` ranges, ``makearray``
    regions) across components + root templates, and the interval ``size``
    expressions in the index-set registry. Mutates in place.

    ``strict`` says whether this document is the LAST scope that could close a
    name. At a root document it is, so a still-open ``size`` is
    ``metaparameter_unbound``. At a §4.7 mount edge it is NOT: the leaf resolves
    in its own scope, but its ``index_sets`` then merge into the MOUNTING
    document's registry (§4.7 "Index-set merge") and close there, so a name the
    leaf cannot bind stays symbolic and travels up rather than failing here.
    That is §9.7.6 site 5's "a metaparameter an edge leaves unbound ... is
    closed at some enclosing document's close", applied to the axis the name
    sizes."""
    for compkind in _COMPONENT_KINDS:
        comps = root.get(compkind)
        if not _is_object(comps):
            continue
        for cname, comp in comps.items():
            if _is_object(comp):
                _fold_structural_sites(comp, f"{compkind}.{cname}")
    for tn, td in top_templates.items():
        _fold_structural_sites(td, f"document.expression_templates.{tn}")
    _fold_index_set_sizes(doc_isets, "document", strict=strict)


def _finalize_document(
    root: dict[str, Any],
    is_library: bool,
    top_templates: dict[str, Any],
    doc_isets: dict[str, Any],
    declarations: dict[str, Any],
) -> dict[str, Any]:
    """Root library body composition (VALIDATION only), consume the import EDGE,
    restore the DECLARATIONS verbatim, attach the merged ``index_sets``
    registry, and return ``root``.

    esm-spec §9.6.4 rule 5: OPTION A EXPANDS CALL SITES; IT DOES NOT DELETE
    DECLARATIONS. ``expression_template_imports`` IS an import edge — a directive
    consumed by the fixpoint — and correctly does not survive ``parse → emit``.
    But a top-level ``expression_templates`` registry and a top-level
    ``metaparameters`` block (§9.7.1) are DECLARATIONS, peers of ``index_sets``:
    both survive ``parse → emit`` VERBATIM, and a template-library file MUST
    round-trip to ITSELF (§9.7.6 "Ordering within load").

    This code deleted both, reading "no §9.7 construct survives parse → emit" —
    a retracted revision — as covering the declarations too. A pure library file
    then emitted as ``{esm, metadata, index_sets}``, carrying NONE of the five
    top-level payload keys, which the schema's top-level ``anyOf`` rejects: a
    conforming library was legal on disk and illegal the instant it was loaded
    and re-emitted.

    The authored SNAPSHOTS are restored, not the working copies: ``top_templates``
    has had its bodies composed and its metaparameters substituted, and emitting
    that would round-trip a library to a DIFFERENT (expanded) library. Verbatim
    means verbatim. Assignment (never pop-then-insert) keeps each block in its
    authored key position.
    """
    if is_library:
        _compose_template_bodies(top_templates, "document")
    root.pop("operator_imports", None)
    for key in ("operators", "metaparameters"):
        if key in declarations:
            root[key] = declarations[key]
        else:
            root.pop(key, None)
    if doc_isets:
        root["index_sets"] = doc_isets
    return root


def _unreadable_nested_ref(ref_str: str, exc: Exception) -> Exception:
    """``exc``, raised reading a nested mount's file, as the
    ``unresolved_subsystem_ref`` it is (see
    :func:`collect_mount_declared_metaparameters` ``strict``)."""
    from .error_handling import UNRESOLVED_SUBSYSTEM_REF
    from .parse import SubsystemRefError

    if isinstance(exc, SubsystemRefError):
        exc.code = exc.code or UNRESOLVED_SUBSYSTEM_REF
        return exc
    if isinstance(exc, ValueError):  # json.JSONDecodeError
        return SubsystemRefError(
            f"nested ref '{ref_str}' did not parse as JSON: {exc}",
            code=UNRESOLVED_SUBSYSTEM_REF,
        )
    return exc


def collect_mount_declared_metaparameters(
    raw: Any,
    base_path: str,
    _seen: set[str] | None = None,
    *,
    follow_imports: bool = False,
    strict: bool = False,
) -> frozenset[str]:
    """The metaparameter names declared by every document ``raw`` MOUNTS, at
    either §4.7 mount form, transitively through the mount DAG.

    A §4.7 mount edge consumes the referenced document's ``metaparameters`` at
    the edge (§9.7.6 binding site 3), so those names never reach the mounting
    document's own declared set — which is why a loader-API binding for one of
    them used to be refused at a root that had no reason to redeclare it. This
    walk is what lets the site-4 check (and the §8.9.4 ``extent`` check) ask
    "does ANYONE in this assembly declare that name?" instead of "does the root".

    Reads only each referenced file's top-level ``metaparameters`` keys. Refs
    are located and fetched exactly as the ref loader does
    (:func:`earthsci_ast.parse._ref_location`): a URL ref is fetched, and a
    relative ref inside a URL-loaded document joins that document's URL
    directory. A ref that cannot be read is ignored: this walk exists to WIDEN
    acceptance, and the resolution error belongs to the ref resolver, which
    reports it with the proper mount pointer. ``strict`` instead propagates the
    read (or JSON) error: a mount edge asks this walk whether to forward an edge
    binding BEFORE its leaf's own mounts load, so ignoring an unreadable nested
    ref there would report ``template_import_unknown_name`` for a name the
    unread document may declare, rather than the read failure. Cycles
    terminate on ``_seen``.

    ``follow_imports`` additionally follows ``expression_template_imports``
    refs (§9.7.2), at the document and the component level. That is a DIFFERENT
    question from the mount one and only :func:`check_data_source_extents` asks
    it: a metaparameter an imported library declares and the edge leaves unbound
    is RE-EXPORTED into this document's own scope (§9.7.6 site 2), so the loader
    API may bind it here — which the site-4 check already allows, because by the
    time it runs the re-export has joined the document's declared set. The
    static ``extent`` check runs on the AUTHORED tree, before any of that, so it
    has to reach the same names by walking. It must NOT widen the site-4 check
    itself: a name an import edge BINDS is consumed rather than re-exported, and
    site 4 is right to refuse it."""
    from .parse import (
        _fetch_ref_content,
        _ref_directory,
        _ref_location,
        expand_ref_env,
        rewrite_old_spellings,
    )

    if not _is_object(raw):
        return frozenset()
    seen: set[str] = set() if _seen is None else _seen
    out: set[str] = set()

    def visit_ref(ref_value: Any) -> None:
        if not _is_object(ref_value):
            return
        ref_str = ref_value.get("ref")
        if not isinstance(ref_str, str):
            return
        try:
            expanded = expand_ref_env(ref_str, str(base_path))
            key = _ref_location(expanded, str(base_path))
            if key in seen:
                return
            seen.add(key)
            child = decode_document(_fetch_ref_content(expanded, str(base_path)), expanded)
        except Exception as exc:
            if strict:
                # A nested mount this walk cannot read is an unresolvable ref.
                # The pointer stays empty: only the resolver walking the nested
                # document knows where that edge sits.
                raise _unreadable_nested_ref(ref_str, exc) from exc
            return
        if not _is_object(child):
            return
        # Read the esm-2.3 spellings as the esm-2.4.0 ones, so an import
        # written as `expression_template_imports` is followed too. The load
        # of that document warns about them; this walk stays silent.
        try:
            rewrite_old_spellings(child)
        except ExpressionTemplateError:
            if strict:
                raise
            return
        decls = child.get("metaparameters")
        if _is_object(decls):
            out.update(str(n) for n in decls)
        out.update(
            collect_mount_declared_metaparameters(
                child, _ref_directory(key), seen, follow_imports=follow_imports, strict=strict
            )
        )

    def visit_imports(holder: Any) -> None:
        """The §9.7.2 import edges one scope carries, when asked for."""
        if not follow_imports or not _is_object(holder):
            return
        entries = holder.get("operator_imports")
        if not isinstance(entries, list):
            return
        for entry in entries:
            visit_ref(entry)

    def visit_subsystems(holder: Any) -> None:
        """A subsystem map, to any depth: an inline entry may itself hold the
        `{ref}` mount whose leaf declares the name."""
        subs = holder.get("subsystems")
        if not _is_object(subs):
            return
        for sub in subs.values():
            if not _is_object(sub):
                continue
            visit_ref(sub)  # a `subsystems.<k>` {ref}
            visit_imports(sub)
            visit_subsystems(sub)

    visit_imports(raw)  # a DOCUMENT-level `expression_template_imports`
    for compkind in _COMPONENT_KINDS:
        comps = raw.get(compkind)
        if not _is_object(comps):
            continue
        for comp in comps.values():
            if not _is_object(comp):
                continue
            visit_ref(comp)  # a top-level `models.<k>` / `reaction_systems.<k>` {ref}
            visit_imports(comp)
            visit_subsystems(comp)
    return frozenset(out)


def _document_has_unresolved_mount(raw: Any) -> bool:
    """Whether ``raw`` still carries an unresolved §4.7 mount — a top-level
    ``models.<k>`` / ``reaction_systems.<k>`` ``{ref}`` or a ``subsystems.<k>``
    ``{ref}``."""
    if not _is_object(raw):
        return False
    for compkind in _COMPONENT_KINDS:
        comps = raw.get(compkind)
        if not _is_object(comps):
            continue
        for comp in comps.values():
            if not _is_object(comp):
                continue
            if "ref" in comp:
                return True
            subs = comp.get("subsystems")
            if _is_object(subs) and any(_is_object(x) and "ref" in x for x in subs.values()):
                return True
    return False


def _index_sets_are_fully_folded(raw: Any) -> bool:
    """Whether ``raw`` declares at least one index set and every interval
    ``size`` in the registry is already a concrete integer — the state a
    document reaches only after its metaparameters have closed and folded.
    Requiring at least one entry keeps the vacuous case (no ``index_sets`` at
    all, where nothing has been folded) on the checked path."""
    isets = raw.get("index_sets") if _is_object(raw) else None
    if not _is_object(isets) or not isets:
        return False
    for decl in isets.values():
        if not _is_object(decl):
            continue
        size = decl.get("size")
        if size is None:
            continue
        if isinstance(size, bool) or not isinstance(size, int):
            return False
    return True


def document_is_in_resolved_shape(raw: Any) -> bool:
    """Whether ``raw`` is in the shape only a RESOLVED document has: no
    unresolved §4.7 mount left, and at least one index set with every interval
    ``size`` already a concrete integer.

    :func:`check_data_source_extents` is an AUTHORING check and has to stay
    idempotent. A §4.7 mount CONSUMES the leaf's ``metaparameters`` (§9.7.6 site
    3), so once a document has been resolved, a name only the leaf declared is
    declared nowhere and the ``{ref}`` stub the mount walk reads is gone — while
    the ``extent`` that named it is still there, having already done its job. A
    binding that re-loads its own resolved document (Rust does, at build) must
    not be told that document is invalid. esm-spec §8.9.4 states the exemption
    normatively, so all five bindings answer the same document the same way."""
    return not _document_has_unresolved_mount(raw) and _index_sets_are_fully_folded(raw)


def document_declares_an_extent(raw: Any) -> bool:
    """Whether any ``data_sources`` entry carries an ``extent`` (§8.9.4).

    The cheap guard on the mount walk below: the widened site-4 check and the
    ``extent`` check are the only two callers, and neither can matter unless the
    load either carries loader-API bindings or the document declares an
    ``extent``. A document with neither pays no ref reads for this at all."""
    if not _is_object(raw):
        return False
    sources = raw.get("data_sources")
    if not _is_object(sources):
        return False
    return any(_is_object(s) and _is_object(s.get("extent")) for s in sources.values())


def extent_bound_index_sets(raw: Any) -> frozenset[str]:
    """The document's ``index_sets`` whose authored ``size`` names a
    metaparameter that some data source's ``extent`` binds (§8.9.4).

    Such a size is the data's record count, discovered when the source is read
    at build; the metaparameter's default is a placeholder, so the axis has no
    load-time extent (esm-spec §6.3). Read on the AUTHORED tree: the §9.7.6
    close folds the name away."""
    if not document_declares_an_extent(raw):
        return frozenset()
    bound = {
        s["extent"].get("metaparameter")
        for s in raw["data_sources"].values()
        if _is_object(s) and _is_object(s.get("extent"))
    }
    isets = raw.get("index_sets")
    if not _is_object(isets):
        return frozenset()
    return frozenset(
        name
        for name, decl in isets.items()
        if _is_object(decl)
        and not _is_int(decl.get("size"))
        and bound.intersection(_collect_names([], decl.get("size")))
    )


def check_data_source_extents(
    raw: Any, base_path: str, mount_declared: frozenset[str] | None = None
) -> None:
    """esm-spec §8.9.4: every ``data_sources.<k>.extent.metaparameter`` MUST name
    a metaparameter this document declares, or one a document it mounts declares.

    A discovered extent is a §9.7.6 site-4 loader-API binding, and "binding an
    unknown name is an error" — but that error could only be raised once the
    source had been SAMPLED, which happens at build. So an ``extent`` naming a
    metaparameter nobody declares used to validate clean and fail only when the
    file was read, with a diagnostic about the loader API rather than about the
    typo. This is the same condition checked statically, off the document alone,
    so ``validate`` refuses it: ``template_import_unknown_name``, the code
    §9.7.6 already gives an unknown name at a binding site."""
    if not _is_object(raw):
        return
    sources = raw.get("data_sources")
    if not _is_object(sources):
        return
    if document_is_in_resolved_shape(raw):
        return
    declared = set(_collect_metaparam_decls(raw, "document"))
    if mount_declared is None:
        mount_declared = collect_mount_declared_metaparameters(raw, base_path)
    declared |= set(mount_declared)
    # Widened LAZILY, only for a name about to be refused: a metaparameter an
    # imported library declares and the edge leaves unbound is RE-EXPORTED into
    # this document's scope (§9.7.6 site 2) and is a perfectly good loader-API
    # binding target — but this check runs on the AUTHORED tree, before the
    # imports resolve, so it has to walk for it. A conforming document pays
    # nothing: the walk runs only on the path that would otherwise raise.
    reachable: frozenset[str] | None = None
    for key, src in sources.items():
        if not _is_object(src):
            continue
        extent = src.get("extent")
        if not _is_object(extent):
            continue
        name = extent.get("metaparameter")
        if not isinstance(name, str) or name in declared:
            continue
        if reachable is None:
            reachable = collect_mount_declared_metaparameters(raw, base_path, follow_imports=True)
        if name in reachable:
            continue
        raise ExpressionTemplateError(
            OPERATOR_IMPORT_UNKNOWN_NAME,
            f"data_sources.{key}.extent binds metaparameter '{name}', which "
            "neither this document nor any document it mounts declares "
            "(esm-spec §8.9.4, §9.7.6)",
        )


def resolve_template_machinery(
    raw: Any,
    base_path: str,
    metaparameters: dict[str, int] | None = None,
    *,
    mount_declared: frozenset[str] | None = None,
    mounted_leaf: bool = False,
) -> dict[str, Any] | None:
    """Resolve every esm-spec §9.7 construct of the ROOT document ``raw``
    (relative import refs resolve against ``base_path``): imports recursively
    with per-edge instantiation, ``index_sets`` merge, metaparameter close
    (``metaparameters`` is the loader-API binding site 4; already-closed edge
    bindings win, then API bindings, then defaults) and fold,
    expression-position substitution, and — for a root library file — §9.7.3
    body composition.

    Returns a new order-preserving dict tree ready for
    :func:`~earthsci_ast.lower_expression_templates.lower_expression_templates`
    with ``expression_template_imports`` consumed — that IS an import edge — and
    the top-level ``expression_templates`` / ``metaparameters`` DECLARATIONS
    restored VERBATIM from a pre-folding snapshot (esm-spec §9.6.4 rule 5:
    Option A expands call sites, it does not delete declarations). ``None`` when
    the document carries no §9.7 machinery. Does not
    mutate the input.

    ``mount_declared`` widens the site-4 check to the names declared by the
    documents this one mounts — see
    :func:`collect_mount_declared_metaparameters`. ``mounted_leaf`` says this
    call IS a §4.7 mount edge, so index-set sizes this scope cannot close stay
    symbolic for the mounting registry to close (§9.7.6 site 5).
    """

    # Old spellings (esm-spec §9.6.12) when the caller skipped the wire boundary.
    from .parse import wire_old_spellings

    raw = wire_old_spellings(raw)
    api_raw = dict(metaparameters or {})
    mounted = frozenset() if mount_declared is None else mount_declared
    if not _has_import_machinery(raw):
        # A binding naming something a MOUNTED document declares is meaningful
        # even here: this document has no §9.7 machinery of its own, and the
        # mount edge forwards the name into the leaf's close. Only a name no
        # document in the assembly declares is the typo this refuses.
        unknown = sorted(str(k) for k in api_raw if str(k) not in mounted)
        if unknown:
            raise ExpressionTemplateError(
                OPERATOR_IMPORT_UNKNOWN_NAME,
                f"loader API binds metaparameter(s) {', '.join(unknown)} which "
                "neither this document nor any document it mounts declares "
                "(esm-spec §9.7.6)",
            )
        # A ROOT document has no enclosing scope to close an axis it cannot
        # size, so a ``size`` naming a metaparameter nothing declares is
        # ``metaparameter_unbound`` here too (esm-spec §4.7, §9.7.6). A mounted
        # leaf's stays symbolic for the mounting registry to close.
        if not mounted_leaf and _has_open_index_set_size(raw):
            folded: dict[str, Any] = copy.deepcopy(raw)
            _fold_index_set_sizes(folded["index_sets"], "document", strict=True)
            return folded
        return None

    root: dict[str, Any] = copy.deepcopy(raw)
    stack: list[str] = []
    base_dir = str(base_path)

    # Snapshot the §9.7.1 DECLARATIONS exactly as authored, BEFORE any phase
    # below composes a body, folds a metaparameter, or otherwise mutates the
    # working copies. Restored verbatim by ``_finalize_document`` (esm-spec
    # §9.6.4 rule 5 — see the rationale there).
    declarations = {k: copy.deepcopy(root[k]) for k in ("operators", "metaparameters") if k in root}

    doc_meta = _collect_metaparam_decls(root, "document")
    doc_isets: dict[str, Any] = {}
    if _is_object(root.get("index_sets")):
        for n, d in root["index_sets"].items():
            doc_isets[str(n)] = d

    # Innermost-first resolution (esm-spec §9.7.6), one phase per helper. Each
    # threads the shared registries (root / doc_meta / doc_isets, mutated in
    # place); the two phases that rebind a registry return the new value.
    is_library, top_templates = _resolve_root_library(root, base_dir, stack, doc_meta, doc_isets)
    _resolve_component_imports(root, base_dir, stack, doc_meta, doc_isets)
    values = _close_document_metaparameters(doc_meta, api_raw, mounted)
    _reject_metaparameter_shadowing(root, top_templates, doc_meta, doc_isets)
    if is_library:
        from .lower_expression_templates import reject_negative_index_set_sizes

        # Without loader-API bindings the load is generic: the library's
        # metaparameters stay open (esm-spec §9.7.6), and a size that names one
        # is not checked until it folds at a binding site.
        env = values if api_raw else {}
        reject_negative_index_set_sizes(
            {n: fold_mount_contribution(d, env) for n, d in doc_isets.items()}
        )
    # Expression-position substitution folds THIS document's own closed
    # metaparameters and nothing else. An `expression_template_imports[k].bindings`
    # entry closes the metaparameters of the IMPORTED document (esm-spec §9.7.6
    # binding site 1) — the imported subtree is instantiated with those values and
    # the name is consumed there. It does NOT enter the importing document's own
    # scope: site 2 re-exports only the names an edge leaves OPEN. So a bare name
    # in the consumer's own expressions that merely coincides with an edge binding
    # is a free variable reference and MUST stay symbolic (Julia, the reference
    # binding, plus Go and TypeScript all leave it symbolic). Folding it here would
    # also bypass the §9.7.6 `metaparameter_name_conflict` no-shadowing check —
    # a leaked binding could silently replace a *declared* variable of the same
    # name with an integer literal. A consumer that genuinely wants to share a size
    # with the library declares its own `metaparameters` entry and passes it down
    # as the edge binding VALUE (`{"N": "NY"}`), which §9.7.6 resolves in the
    # importing scope.
    doc_isets = _substitute_closed_metaparameters(root, top_templates, doc_isets, values)
    # `mounted_leaf` says a MOUNTING document's registry will receive these
    # index sets and close them (§4.7 "Index-set merge"), so an axis this scope
    # cannot size stays symbolic instead of being `metaparameter_unbound` here.
    # Without it, whether a mounted leaf accepts an assembler-scoped axis turned
    # on `_has_import_machinery` — a whole-document boolean — so adding an
    # `expression_template_imports` entry for a library the leaf never calls
    # changed whether the leaf's shape resolved.
    _fold_closed_document(root, top_templates, doc_isets, strict=not mounted_leaf)
    return _finalize_document(root, is_library, top_templates, doc_isets, declarations)


# ===========================================================================
# Scope-directed template injection (esm-spec §9.7.10)
#
# The consuming surface — a §4.7 subsystem-ref edge (form A), a §10 coupling
# entry (form B), or a §6.6/§6.7 test/analysis (form C) — may register imports
# into a TARGET component's own scope without editing the leaf. Forms A/B are
# applied here, at the raw-data level, BEFORE :func:`resolve_template_machinery`:
# each widens the target component's ``expression_template_imports`` in the
# §9.7.10 merge order, so the ordinary import resolver + §9.6.3 fixpoint lower
# the target's rewrite-targets with no engine change. Form C is applied by the
# PDE test runner (``inline_tests.py``) in a per-test ephemeral build.
# Mirrors the Julia reference ``template_imports.jl`` injection section.
# ===========================================================================


def _has_scope_injection(raw: Any, injected: Any) -> bool:
    """True iff a scope-directed injection (esm-spec §9.7.10) must be applied to
    ``raw`` before template resolution: a non-empty subsystem-ref edge list
    ``injected`` (form A), or any ``coupling`` entry carrying an
    ``expression_template_imports`` map (form B)."""
    if injected:
        return True
    if not _is_object(raw):
        return False
    coupling = raw.get("coupling")
    if not _is_array(coupling):
        return False
    for entry in coupling:
        if _is_object(entry) and "operator_imports" in entry:
            return True
    return False


def _append_component_imports(comp: dict[str, Any], imports: Any) -> dict[str, Any]:
    """Append raw §9.7.2 import entries to a component's own
    ``expression_template_imports`` (esm-spec §9.7.10 merge order: the target's
    own imports first, then the injected list). ``comp`` is a mutable dict."""
    existing = comp.get("operator_imports")
    base = list(existing) if _is_array(existing) else []
    for e in imports:
        base.append(copy.deepcopy(e))
    comp["operator_imports"] = base
    return comp


def _apply_subsystem_ref_injection(root: dict[str, Any], injected: Any) -> dict[str, Any]:
    """esm-spec §9.7.10 form A: append the subsystem-ref edge's injected §9.7.2
    import entries to the single top-level component's own
    ``expression_template_imports``, so the referenced document is lowered under
    the assembler-chosen discretization. A referenced subsystem file holds
    exactly one top-level model or reaction system (§4.7), the implicit target.
    A data-loader-only file has no expression positions, so the injection finds
    no home and the mount fails cleanly downstream."""
    if not injected:
        return root
    for compkind in _COMPONENT_KINDS:
        comps = root.get(compkind)
        if not (_is_object(comps) and comps):
            continue
        cname = next(iter(comps))
        comp = comps[cname]
        if not _is_object(comp):
            continue
        _append_component_imports(comp, injected)
        return root
    return root


def _collect_scoped_owners(out: set, x: Any) -> set:
    """Walk ``x`` and add the owning-system segment of every scoped reference (a
    string ``"System.var"``) to ``out``. Used for ``event`` entries whose system
    references are spread across conditions / affects."""

    def _add(s: str) -> None:
        if "." in s:
            out.add(s.split(".", 1)[0])

    _walk_json(x, on_str=_add)
    return out


def _coupling_referenced_systems(entry: dict[str, Any]) -> set:
    """The set of system names one coupling entry references (esm-spec §10.8):
    ``operator_compose``/``couple`` → ``systems``; ``variable_map`` → owning
    systems of ``from``/``to``; ``event`` → owning systems of any scoped
    reference in the entry. A ``callback`` references none."""
    out: set = set()
    ctype = str(entry.get("type", ""))
    if ctype in ("operator_compose", "couple"):
        syss = entry.get("systems")
        if _is_array(syss):
            for s in syss:
                s = str(s)
                out.add(s)
                out.add(s.split(".", 1)[0])
    elif ctype == "variable_map":
        for k in ("from", "to"):
            v = entry.get(k)
            if v is None:
                continue
            out.add(str(v).split(".", 1)[0])
    elif ctype == "event":
        _collect_scoped_owners(out, entry)
    return out


def _apply_coupling_injections(root: dict[str, Any]) -> dict[str, Any]:
    """esm-spec §9.7.10 form B / §10.8: for each ``coupling`` entry carrying an
    ``expression_template_imports`` map ``{ <target>: [imports...] }``, resolve
    each target key to a top-level system and append its imports to that
    system's own ``expression_template_imports`` (merge order §9.7.10). The map
    is consumed here (deleted from the entry) so form B does not survive
    ``parse → emit``.

    Diagnostics (esm-spec §9.6.6): a key naming no system the entry references
    is ``template_inject_target_unknown``; a key resolving to a data loader is
    ``template_inject_target_is_loader``; a key resolving to neither model,
    reaction system is ``template_inject_target_not_component``.
    Only top-level system targets are resolved by this binding — a nested
    ``Parent.Child`` key is out of scope and reported as
    ``template_inject_target_not_component``."""
    coupling = root.get("coupling")
    if not _is_array(coupling):
        return root
    models = root.get("models")
    rsystems = root.get("reaction_systems")

    def _is_top(d: Any, k: str) -> bool:
        return _is_object(d) and k in d

    for entry in coupling:
        if not _is_object(entry):
            continue
        inj = entry.get("operator_imports")
        if inj is None:
            continue
        if not _is_object(inj):
            raise ExpressionTemplateError(
                OPERATOR_INJECT_TARGET_NOT_COMPONENT,
                "coupling entry `operator_imports` must be a map from "
                "a target system name to a list of imports (esm-spec §9.7.10 / "
                "§10.8)",
            )
        referenced = _coupling_referenced_systems(entry)
        for target, imports in inj.items():
            tname = str(target)
            if tname not in referenced:
                ref_list = "(none)" if not referenced else ", ".join(sorted(referenced))
                raise ExpressionTemplateError(
                    OPERATOR_INJECT_TARGET_UNKNOWN,
                    f"coupling entry `operator_imports` key '{tname}' "
                    "names no system referenced by that entry (esm-spec §9.7.10 "
                    f"/ §10.8). The entry references: {ref_list}.",
                )
            if _is_top(models, tname):
                comp = models[tname]
            elif _is_top(rsystems, tname):
                comp = rsystems[tname]
            else:
                # `template_inject_target_is_loader` is RETIRED in 1.0.0: a data
                # source is not a component, so it can no longer be an injection
                # target at all and needs no diagnostic of its own.
                raise ExpressionTemplateError(
                    OPERATOR_INJECT_TARGET_NOT_COMPONENT,
                    f"coupling entry `operator_imports` key '{tname}' "
                    "resolves to neither a top-level model nor a reaction system "
                    "(esm-spec §9.7.10). Nested `Parent.Child` targets are out of "
                    "scope.",
                )
            if not _is_object(comp):
                raise ExpressionTemplateError(
                    OPERATOR_INJECT_TARGET_NOT_COMPONENT,
                    f"coupling entry `operator_imports` key '{tname}' "
                    "does not name a component object (esm-spec §9.7.10).",
                )
            if not _is_array(imports):
                raise ExpressionTemplateError(
                    OPERATOR_IMPORT_NOT_LIBRARY,
                    "coupling entry `operator_imports` value for "
                    f"'{tname}' must be a list of §9.7.2 import entries "
                    "(esm-spec §9.7.10 / §10.8).",
                )
            _append_component_imports(comp, imports)
        del entry["operator_imports"]
    return root


def apply_scope_injections(raw: Any, injected: Any = None) -> dict[str, Any] | None:
    """esm-spec §9.7.10 forms A + B: if ``raw`` needs a scope-directed injection
    (a non-empty subsystem-ref edge list ``injected``, or a coupling entry
    carrying an injection map), return a deep-copied dict tree with the injected
    imports folded into the target components' own
    ``expression_template_imports``, ready for
    :func:`resolve_template_machinery`. Returns ``None`` when no injection
    applies, so the caller keeps its original fast path. Does not mutate the
    input."""
    injected = injected or []
    if not _has_scope_injection(raw, injected):
        return None
    root: dict[str, Any] = copy.deepcopy(raw)
    _apply_subsystem_ref_injection(root, injected)
    _apply_coupling_injections(root)
    return root
