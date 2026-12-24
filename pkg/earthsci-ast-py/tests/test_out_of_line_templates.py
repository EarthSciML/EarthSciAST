"""Conformance tests for the out-of-line-expression-templates RFC (Option B,
reference-preserving expression templates): esm-spec §9.6.4 (rules 1-8),
§9.6.7 (new fixtures), §9.6.9 (validation discharge), §10.7 (flatten registry
merge). Mirrors pkg/EarthSciAST.jl/test/out_of_line_templates_test.jl and drives
tests/conformance/expression_templates/{emit_*, rewrite_*, rule_writes_reference,
template_instance_variants, unlowered_in_template_body, opacity_*,
per_instantiation_validation, flatten_registry_merge}.
"""

from __future__ import annotations

import copy
import json
import os

import pytest

from earthsci_ast import (
    emit_document,
    emit_esm_string,
    expand_document,
    flatten_template_registries,
    lower_expression_templates,
)
from earthsci_ast.template_imports import resolve_template_machinery

from conftest import CONFORMANCE_DIR

CONF = CONFORMANCE_DIR / "expression_templates"


def _conf(*parts: str) -> str:
    return str(CONF.joinpath(*parts))


def _load(dir_: str, fixture: str = "fixture.esm"):
    """Load a fixture under Option B (references preserved), returning the raw
    loaded document view."""
    fp = _conf(dir_, fixture)
    raw = json.loads(open(fp, encoding="utf-8").read())
    resolved = resolve_template_machinery(raw, os.path.dirname(fp))
    return lower_expression_templates(raw if resolved is None else resolved)


def _emit(dir_: str, fixture: str = "fixture.esm") -> str:
    fp = _conf(dir_, fixture)
    return emit_esm_string(
        emit_document(json.loads(open(fp, encoding="utf-8").read()), os.path.dirname(fp))
    )


def _isapply(x) -> bool:
    return isinstance(x, dict) and x.get("op") == "apply_operator"


def _defining(doc: dict, model: str, var: str):
    """The RHS of the bare-variable-LHS equation defining ``var``.

    esm 1.0.0 removed the variable ``expression`` field: an observed unknown is
    defined by an equation, so a template call site that used to sit on
    ``variables[v]["expression"]`` now sits on that equation's ``rhs``.
    """
    eqs = [e for e in doc["models"][model]["equations"] if e.get("lhs") == var]
    assert len(eqs) == 1, f"expected exactly one defining equation for {var!r}"
    return eqs[0]["rhs"]


# ---------------------------------------------------------------------------
# BRIDGE GATE (esm-spec §9.6.7, RFC §12 gate 1): expand_document(load(fixture))
# is structurally equal to the existing expanded*.esm oracle. The 17 raw-pipeline
# goldens are NOT regenerated — they are the Option-A image Expand must reproduce.
# ---------------------------------------------------------------------------

_BRIDGE_CASES = [
    ("faq_int_ratio_golden", "fixture.esm", "expanded.esm"),
    ("arrhenius_smoke", "fixture.esm", "expanded.esm"),
    ("constrained_match_scope", "fixture.esm", "expanded.esm"),
    ("coupling_transform_expression", "fixture.esm", "expanded.esm"),
    ("fixpoint_nested_deriv", "fixture.esm", "expanded.esm"),
    ("godunov_beats_inner_deriv", "fixture.esm", "expanded.esm"),
    ("import_diamond", "fixture.esm", "expanded.esm"),
    ("import_order_determinism", "fixture_import_order.esm", "expanded_import_order.esm"),
    ("import_order_determinism", "fixture_priority_override.esm", "expanded_priority_override.esm"),
    ("import_rebind_keyed_factors", "fixture.esm", "expanded.esm"),
    ("import_rename_diamond", "fixture.esm", "expanded.esm"),
    ("import_rename_two_instances", "fixture.esm", "expanded.esm"),
    ("import_smoke", "fixture.esm", "expanded.esm"),
    ("import_where_rename_two_instances", "fixture.esm", "expanded.esm"),
    ("metaparam_axis_name_collision", "fixture.esm", "expanded.esm"),
    ("per_variable_scheme_literal_args", "fixture.esm", "expanded.esm"),
    ("scalar_field_param", "fixture.esm", "expanded.esm"),
    ("ranges_param", "fixture.esm", "expanded.esm"),
    ("ranges_from_param", "fixture.esm", "expanded.esm"),
    ("shadowed_match_scope", "fixture.esm", "expanded.esm"),
    ("where_reads_variables", "fixture.esm", "expanded.esm"),
    ("two_div_two_meshes", "fixture.esm", "expanded.esm"),
]


def _core(d: dict) -> dict:
    core = {
        k: copy.deepcopy(d[k])
        for k in ("models", "reaction_systems", "coupling", "index_sets")
        if k in d
    }
    # An observed unknown's defining expression lives on an EQUATION from esm
    # 1.0.0, and which equation defines what is a property of the equation SET,
    # not of traversal order — the expansion appends its lowered definitions in
    # its own order, the golden lists them in the author's. Canonicalize the
    # order so the comparison stays a structural one.
    for section in ("models", "reaction_systems"):
        for comp in (core.get(section) or {}).values():
            eqs = comp.get("equations")
            if isinstance(eqs, list):
                comp["equations"] = sorted(eqs, key=lambda e: json.dumps(e, sort_keys=True))
    return core


@pytest.mark.parametrize("dir_,fix,gold", _BRIDGE_CASES)
def test_bridge_expand_equals_expanded_oracle(dir_, fix, gold):
    got = _core(expand_document(_load(dir_, fix)))
    want = _core(json.loads(open(_conf(dir_, gold), encoding="utf-8").read()))
    assert got == want


# ---------------------------------------------------------------------------
# Expand determinism (§9.6.4 rule 2): two expansions of the same document
# produce structurally identical ASTs; the load view is non-destructive.
# ---------------------------------------------------------------------------
def test_expand_is_deterministic_and_load_is_nondestructive():
    loaded = _load("import_smoke")
    assert expand_document(loaded) == expand_document(loaded)
    # non-destructive: the loaded view still carries surviving references —
    # the rule's firing wrote a reference (esm-spec §9.6.3 constraint 7).
    mk = loaded["models"]["Advection"]["equations"][0]["rhs"]["args"][1]
    assert _isapply(mk)
    expanded = expand_document(loaded)
    assert expanded["models"]["Advection"]["equations"][0]["rhs"]["args"][1]["op"] == "makearray"


# ---------------------------------------------------------------------------
# Rules write references (CONFORMANCE_SPEC §5.60; esm-spec §9.6.3 constraint 7,
# §9.6.4 rule 3): both goldens — the emitted form byte for byte, and
# Expand(load) against the expanded oracle.
# ---------------------------------------------------------------------------
_RULES_WRITE_REFERENCES_CASES = [
    ("rewrite_in_template_body", "fixture.esm", "emitted.esm", "expanded.esm"),
    ("rule_writes_reference", "fixture.esm", "emitted.esm", "expanded.esm"),
    ("template_instance_variants", "fixture.esm", "emitted.esm", "expanded.esm"),
    ("rewrite_shared_by_unreached_entry", "fixture.esm", "emitted.esm", "expanded.esm"),
    ("opacity_rule_replacement", "fixture.esm", "emitted.esm", "expanded.esm"),
    (
        "rewrite_depth_through_bodies",
        "chain_depth_64.esm",
        "emitted_chain_depth_64.esm",
        "expanded_chain_depth_64.esm",
    ),
]


@pytest.mark.parametrize("dir_,fix,emitted,expanded", _RULES_WRITE_REFERENCES_CASES)
def test_rules_write_references_goldens(dir_, fix, emitted, expanded):
    assert _emit(dir_, fix) == open(_conf(dir_, emitted), encoding="utf-8").read()
    # Emit then load is a fixed point: the emitted form reloads and re-emits
    # byte for byte. For the depth-64 chain this holds only because the
    # body-nesting bound equals MAX_REWRITE_PASSES (esm-spec §9.7.3): its
    # emitted form is a 64-template body-reference chain.
    assert _emit(dir_, emitted) == open(_conf(dir_, emitted), encoding="utf-8").read()
    got = _core(expand_document(_load(dir_, fix)))
    want = _core(json.loads(open(_conf(dir_, expanded), encoding="utf-8").read()))
    assert got == want


# ---------------------------------------------------------------------------
# Coupling transforms keep their references (esm-spec §10.4): they resolve
# against the RECEIVING component, whose emitted block materializes the
# templates they name (§9.6.4 rule 5) — the emitted golden byte for byte, and
# Expand(load) against the expanded oracle.
# ---------------------------------------------------------------------------
_COUPLING_TRANSFORM_CASES = [
    "coupling_transform_expression",
    "coupling_transform_rule_and_import",
]


@pytest.mark.parametrize("dir_", _COUPLING_TRANSFORM_CASES)
def test_coupling_transform_goldens(dir_):
    assert _emit(dir_) == open(_conf(dir_, "emitted.esm"), encoding="utf-8").read()
    got = _core(expand_document(_load(dir_)))
    want = _core(json.loads(open(_conf(dir_, "expanded.esm"), encoding="utf-8").read()))
    assert got == want


def test_coupling_transform_keeps_references_and_receiver_registry():
    """The transform keeps both references (the imported template's and the one
    the receiving component's rule wrote), and the receiving component's typed
    registry — built as emit's block — holds the rule and the imported
    template."""
    from earthsci_ast import load_path

    loaded = _load("coupling_transform_rule_and_import")
    tr = loaded["coupling"][0]["transform"]
    assert _isapply(tr["args"][0]) and tr["args"][0]["name"] == "scale_by"
    assert _isapply(tr["args"][1]) and tr["args"][1]["name"] == "half_rule"
    f = load_path(_conf("coupling_transform_rule_and_import", "fixture.esm"))
    assert list(f.component_templates["models.Sink"]) == ["half_rule", "scale_by"]
    assert list(f.component_templates["models.Src"]) == ["scale_by"]


def test_mounted_receiver_resolves_a_transform_as_an_inline_one():
    """A mounted receiver's transform is the inline one's, its rule included, and
    the mount keeps only the definitions a reference reaches (§10.4)."""
    from earthsci_ast import load_path

    dir_ = "coupling_transform_rule_and_import"
    inline, mounted = (load_path(_conf(dir_, f"{n}.esm")) for n in ("fixture", "mounted"))
    assert mounted.coupling[0].transform == inline.coupling[0].transform
    assert mounted.component_templates.keys() == inline.component_templates.keys()

    f = load_path(_conf("coupling_transform_mounted_receiver", "mounted.esm"))
    assert set(f.component_templates["models.Sink"]) == {"half_rule", "twice"}


def test_template_instance_variants_repoint_call_sites():
    """Variants are numbered by canonical bytes and each call site re-pointed."""
    m = _load("template_instance_variants")["models"]["m"]
    assert _defining({"models": {"m": m}}, "m", "du")["name"] == "ddx.variant1"
    assert _defining({"models": {"m": m}}, "m", "dv")["name"] == "ddx.variant2"
    assert m["operators"]["ddx.variant1"]["body"]["name"] == "central_1d"


def test_canonical_compact_numbers_follow_5_5_3_1():
    """Variant numbering sorts these bytes, so non-integral floats take the
    CONFORMANCE_SPEC §5.5.3.1 layout every other binding writes."""
    from earthsci_ast.lower_expression_templates import _canonical_compact

    v = {"b": [1.0e-12, 2.0, 0.25, 1.0e16, 7], "a": -3.5e-6}
    assert _canonical_compact(v) == '{"a":-3.5e-6,"b":[1.0e-12,2,0.25,10000000000000000,7]}'
    # Bodies differing only by 1e-5 and 1.5 sort as the other bindings sort them.
    assert _canonical_compact(1.0e-5) == "1.0e-5"
    assert sorted([_canonical_compact(1.5), _canonical_compact(1.0e-5)]) == ["1.0e-5", "1.5"]
    assert _canonical_compact(1.0e17) == "100000000000000000"
    assert _canonical_compact(2.0**63) == "9.223372036854776e18"


def test_leaf_bodied_rule_writes_its_leaf():
    e = _defining(_load("rule_writes_reference"), "m", "e")
    assert e == {"op": "*", "args": [0.25, "b"]}


@pytest.mark.parametrize(
    "dir_,fix,err",
    [
        ("rewrite_depth_through_bodies", "fixture.esm", "error.json"),
        ("rewrite_depth_through_bodies", "chain_depth_65.esm", "error_chain_depth_65.json"),
    ],
)
def test_rewrite_depth_through_bodies_errors(dir_, fix, err):
    """Nontermination detected through template bodies, and the depth bound
    (64 accepted, 65 rejected)."""
    from earthsci_ast.lower_expression_templates import ExpressionTemplateError

    want = json.loads(open(_conf(dir_, err), encoding="utf-8").read())["code"]
    with pytest.raises(ExpressionTemplateError) as ei:
        _load(dir_, fix)
    assert ei.value.code == want


def test_unlowered_in_template_body_refused_at_build():
    """A rewrite-target op left in a reachable template body is refused by the
    build gate (``unlowered_operator``), as its expansion is."""
    from earthsci_ast import load_path
    from earthsci_ast.problem import esm_problem

    want = json.loads(
        open(_conf("unlowered_in_template_body", "error.json"), encoding="utf-8").read()
    )["code"]
    f = load_path(_conf("unlowered_in_template_body", "fixture.esm"))  # loads clean
    with pytest.raises(Exception) as ei:
        esm_problem(f, (0.0, 1.0))
    assert getattr(ei.value, "code", None) == want


# ---------------------------------------------------------------------------
# emit_materialized_registry (§9.6.4 rule 5, §9.6.7)
# ---------------------------------------------------------------------------
def test_emit_materialized_registry():
    s = _emit("emit_materialized_registry")
    assert s == open(_conf("emit_materialized_registry", "emitted.esm"), encoding="utf-8").read()
    doc = json.loads(s)
    adv = doc["models"]["Advection"]
    # Rule 8 version stamp: an emitted `operators` block or surviving reference
    # is written with the esm-2.4.0 names, so the document declares `esm >=
    # 2.4.0` (esm-spec §9.6.5, §9.6.12). It is a FLOOR, not an assignment: a
    # source already at or above it keeps its own version. This fixture
    # declares 1.1.0, below the floor.
    assert doc["esm"] == "2.4.0"
    assert "operator_imports" not in adv  # imports consumed
    reg = adv["operators"]
    # The firing wrote a reference to its rule, which materializes match-less
    # (esm-spec §9.6.3 constraint 7, §9.6.4 rule 5).
    assert set(reg.keys()) == {
        "central_D_lon_interior",
        "central_D_lon_zero_grad_bc",
        "dlon_deg",
    }
    assert "match" not in reg["central_D_lon_zero_grad_bc"]
    site = adv["equations"][0]["rhs"]["args"][1]
    assert _isapply(site) and site["name"] == "central_D_lon_zero_grad_bc"
    interior = reg["central_D_lon_zero_grad_bc"]["body"]["values"][0]
    assert _isapply(interior) and interior["name"] == "central_D_lon_interior"
    # idempotency (§9.6.4 rule 5 / RFC gate 2)
    s2 = emit_esm_string(emit_document(json.loads(s), _conf("emit_materialized_registry")))
    assert s2 == s


# ---------------------------------------------------------------------------
# emit_rename_dotted_keys (§9.6.4 rule 5, §7.5.6 dotted keys)
# ---------------------------------------------------------------------------
def test_emit_rename_dotted_keys():
    s = _emit("emit_rename_dotted_keys")
    assert s == open(_conf("emit_rename_dotted_keys", "emitted.esm"), encoding="utf-8").read()
    doc = json.loads(s)
    reg = doc["models"]["TwoGrids"]["operators"]
    assert set(reg.keys()) == {
        "fine.dx",
        "coarse.dx",
        "fine.central_D_x",
        "coarse.central_D_x",
    }  # dotted keys
    assert set(doc["index_sets"].keys()) == {"fine.x", "coarse.x"}


# ---------------------------------------------------------------------------
# rewrite_in_template_body (§9.6.4 rule 3, §9.6.7; formerly
# eager_target_bearing): both references survive; the `central` rule rewrites
# `deriv_c`'s body in place to a reference to itself.
# ---------------------------------------------------------------------------
def test_rewrite_in_template_body():
    loaded = _load("rewrite_in_template_body")
    m = loaded["models"]["m"]
    deager = _defining(loaded, "m", "d_eager")
    assert _isapply(deager["args"][0]) and deager["args"][0]["name"] == "deriv_c"
    body = m["operators"]["deriv_c"]["body"]
    assert _isapply(body) and body["name"] == "central" and body["bindings"] == {"f": "f"}
    assert "match" not in m["operators"]["central"]
    dsurv = _defining(loaded, "m", "d_survive")
    assert _isapply(dsurv["args"][0]) and dsurv["args"][0]["name"] == "scale_c"
    assert (
        _emit("rewrite_in_template_body")
        == open(_conf("rewrite_in_template_body", "emitted.esm"), encoding="utf-8").read()
    )


# ---------------------------------------------------------------------------
# opacity_negative (§9.6.4 rule 4): the compound pattern MUST NOT fire across a
# surviving-reference boundary.
# ---------------------------------------------------------------------------
def test_opacity_negative():
    loaded = _load("opacity_negative")
    flux = _defining(loaded, "m", "flux")
    assert (
        flux["op"] == "partial"
    )  # spatial D read as partial; compound did NOT fire (no marker 999)
    assert _isapply(flux["args"][0])  # its arg is the surviving reference
    assert flux["args"][0]["name"] == "flux_prod"
    assert (
        _emit("opacity_negative")
        == open(_conf("opacity_negative", "emitted.esm"), encoding="utf-8").read()
    )


# ---------------------------------------------------------------------------
# opacity_priority_shadowing (§9.6.4 rule 4): the silent divergence — the
# high-priority compound rule does NOT fire; a lower-priority generic rule DOES,
# binding the surviving reference whole.
# ---------------------------------------------------------------------------
def test_opacity_priority_shadowing():
    loaded = _load("opacity_priority_shadowing")
    flux = _defining(loaded, "m", "flux")
    # The generic rule fired and wrote a reference to itself (esm-spec §9.6.3
    # constraint 7), binding the surviving reference WHOLE.
    assert _isapply(flux) and flux["name"] == "generic"
    assert _isapply(flux["bindings"]["f"]) and flux["bindings"]["f"]["name"] == "flux_prod"
    generic = loaded["models"]["m"]["operators"]["generic"]
    assert generic["body"]["args"][0] == 1  # generic marker (NOT compound 999)
    assert (
        _emit("opacity_priority_shadowing")
        == open(_conf("opacity_priority_shadowing", "emitted.esm"), encoding="utf-8").read()
    )


# ---------------------------------------------------------------------------
# flatten_registry_merge (§9.6.4 rule 7, §10.7): dedup + owner-path rename.
# ---------------------------------------------------------------------------
def test_flatten_registry_merge():
    loaded = _load("flatten_registry_merge")
    root, merged = flatten_template_registries(loaded)
    assert set(merged.keys()) == {"sten", "A.s", "B.s"}  # dedup + rename
    assert merged["sten"]["body"] == {"op": "*", "args": [2, "f"]}
    # references rewritten in lockstep
    assert _defining(root, "A", "za")["name"] == "A.s"
    assert _defining(root, "B", "zb")["name"] == "B.s"
    assert _defining(root, "A", "ya")["name"] == "sten"
    assert _defining(root, "B", "yb")["name"] == "sten"
    # per-component blocks surrendered to the merged registry
    assert "operators" not in root["models"]["A"]
    assert "operators" not in root["models"]["B"]


# ---------------------------------------------------------------------------
# flatten_registry_merge_transitive (§9.6.4 rule 7, §10.7): TWO models in ONE
# document import the same rule library. `interior_stencil` folds differently
# per model (B rebinds its free `inv_dx`) and collides; the byte-identical
# `outer_stencil` that REFERENCES it must collide too — a single deduped
# `outer_stencil` would carry a reference the merged registry no longer holds,
# and expansion would fail with `operator_unknown_definition`
# naming a transitively imported stencil no model ever mentioned.
# ---------------------------------------------------------------------------
def test_flatten_registry_merge_transitive_collisions_propagate():
    from earthsci_ast.template_imports import _collect_apply_names

    loaded = _load("flatten_registry_merge_transitive")
    root, merged = flatten_template_registries(loaded)
    assert set(merged.keys()) == {
        "A.interior_stencil",
        "A.outer_stencil",
        "A.d_x_rule",
        "B.interior_stencil",
        "B.outer_stencil",
        "B.d_x_rule",
    }
    # The rule's firing wrote a reference to the rule (esm-spec §9.6.3
    # constraint 7), whose body references the wrapper: it renames with it.
    assert _collect_apply_names([], merged["A.d_x_rule"]["body"]) == ["A.outer_stencil"]
    assert _collect_apply_names([], merged["B.d_x_rule"]["body"]) == ["B.outer_stencil"]
    # Each owner's wrapper reaches its OWN leaf, never the other model's.
    assert _collect_apply_names([], merged["A.outer_stencil"]["body"]) == ["A.interior_stencil"]
    assert _collect_apply_names([], merged["B.outer_stencil"]["body"]) == ["B.interior_stencil"]
    # Component reference sites follow in lockstep.
    assert _collect_apply_names([], root["models"]["A"]["equations"]) == ["A.d_x_rule"]
    assert _collect_apply_names([], root["models"]["B"]["equations"]) == ["B.d_x_rule"]
    # Nothing dangles: every surviving reference resolves in the merged registry.
    for decl in merged.values():
        for ref in _collect_apply_names([], decl):
            assert ref in merged, ref
    for m in ("A", "B"):
        for ref in _collect_apply_names([], root["models"][m]["equations"]):
            assert ref in merged, ref


# ---------------------------------------------------------------------------
# flatten_registry_merge_transitive/fixture_twins.esm (§9.6.4 rule 7, §10.7):
# the SCOPING PRECONDITION, pinned. Two byte-identical models import the same
# rule library; `interior_stencil`'s body references the free name `inv_dx`,
# which is a model-local parameter and so denotes a DIFFERENT variable in each.
#
# `flatten_template_registries` is the UNION half only, over the un-namespaced
# component view: identical bodies dedupe under their bare names, and the pair
# it returns is self-consistent with the un-namespaced document. Python reaches
# this surface only from conformance — `parse` runs Expand-at-build (§9.6.4 rule
# 2) so the typed IR never carries a surviving reference and `flatten` carries no
# registry, which is why no scoping step exists here and none is required
# (§10.7, "Applicability across bindings"). The Julia twin of this test also
# pins the scoping∘merge composition, which its reference-preserving `flatten`
# does carry; if Python ever grows that path it inherits the obligation, and
# this test is what will fail if the merge is fed unscoped bodies from it.
# ---------------------------------------------------------------------------
def test_flatten_registry_merge_is_the_union_half_only():
    from earthsci_ast.template_imports import _collect_apply_names

    loaded = _load("flatten_registry_merge_transitive", "fixture_twins.esm")
    root, merged = flatten_template_registries(loaded)
    # Step-4 answer on identical (unscoped) bodies: dedup under the bare names.
    assert set(merged.keys()) == {"interior_stencil", "outer_stencil", "d_x_rule"}
    assert _collect_apply_names([], merged["outer_stencil"]["body"]) == ["interior_stencil"]
    assert _collect_apply_names([], root["models"]["A"]["equations"]) == ["d_x_rule"]
    assert _collect_apply_names([], root["models"]["B"]["equations"]) == ["d_x_rule"]
    # Nothing dangles at this layer.
    for decl in merged.values():
        for ref in _collect_apply_names([], decl):
            assert ref in merged, ref
    # The carried body's free variable is NOT component-scoped by this surface:
    # `inv_dx`, not `A.inv_dx`. Scoping belongs to the caller that namespaces.
    body = json.dumps(merged["interior_stencil"]["body"])
    assert '"inv_dx"' in body
    assert "A.inv_dx" not in body and "B.inv_dx" not in body


# ---------------------------------------------------------------------------
# Idempotency property over every new emit fixture (RFC §12 gate 2).
# ---------------------------------------------------------------------------
@pytest.mark.parametrize(
    "dir_",
    [
        "emit_materialized_registry",
        "emit_rename_dotted_keys",
        "rewrite_in_template_body",
        "opacity_negative",
        "opacity_priority_shadowing",
        "rule_writes_reference",
        "template_instance_variants",
        "opacity_rule_replacement",
        "unlowered_in_template_body",
        "coupling_transform_expression",
        "coupling_transform_rule_and_import",
    ],
)
def test_emit_load_byte_wise_fixed_point(dir_):
    s1 = _emit(dir_)
    s2 = emit_esm_string(emit_document(json.loads(s1), _conf(dir_)))
    assert s1 == s2
