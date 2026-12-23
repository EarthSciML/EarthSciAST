"""Tests for esm-spec §9.7 — template-library files,
``expression_template_imports``, and load-time ``metaparameters``
(docs/content/rfcs/template-library-imports.md; esm-libraries-spec §2.1c).

Drives the shared conformance fixtures under
``tests/conformance/expression_templates/`` and the resolver-level invalid
fixtures under ``tests/invalid/template_imports/``, mirroring the Julia
reference testset ``EarthSciAST.jl/test/template_imports_test.jl``.
"""

from __future__ import annotations

import copy
import json
import os

import conftest
import numpy as np
import pytest

from earthsci_ast import esm_problem
from earthsci_ast.lower_expression_templates import (
    ExpressionTemplateError,
    emit_document,
    expand_document,
    lower_expression_templates,
)
from earthsci_ast.parse import (
    SchemaValidationError,
    load_path,
    load_string,
    rewrite_old_spellings,
)
from earthsci_ast.serialize import _serialize_esm_file, emit_esm_string, to_json
from earthsci_ast.sympy_bridge import SimulationError
from earthsci_ast.template_imports import (
    _META_SUBST_SKIP_KEYS,
    _NAME_KEYED_MAP_KEYS,
    _OPAQUE_KEYS,
    _RENAME_PROTECTED_KEYS,
    MAX_TEMPLATE_EXPANSION_DEPTH,
    _substitute_metaparams,
    reject_template_imports_pre_v08,
    resolve_template_machinery,
)

CONF = str(conftest.CONFORMANCE_DIR / "expression_templates")
INVALID_DIR = str(conftest.INVALID_DIR / "template_imports")
VALID_DIR = str(conftest.VALID_DIR)


def _defining(doc: dict, model: str, var: str):
    """The RHS of the bare-variable-LHS equation defining ``var``, raw-dict form.

    esm 1.0.0 removed the variable ``expression`` field: an observed unknown is
    defined by an EQUATION, so a template call site that used to sit on
    ``variables[v]["expression"]`` now sits on that equation's ``rhs``.
    """
    eqs = [e for e in doc["models"][model]["equations"] if e.get("lhs") == var]
    assert len(eqs) == 1, f"expected exactly one defining equation for {var!r}"
    return eqs[0]["rhs"]


def _defining_typed(model, var: str):
    """The RHS of the equation defining ``var`` on a parsed ``Model``."""
    eqs = [e for e in model.equations if e.lhs == var]
    assert len(eqs) == 1, f"expected exactly one defining equation for {var!r}"
    return eqs[0].rhs


def _canonical_equation_order(node):
    """Sort every ``equations`` list in a document, recursively.

    From esm 1.0.0 an observed unknown's defining expression is an EQUATION, so
    a document's equation list gained one entry per observed variable — and
    which equation defines what is a property of the equation SET, not of
    traversal order. The resolver appends its folded definitions in its own
    order while the Julia-generated golden lists them in the author's, so the
    comparison is canonicalized here rather than pinned to one traversal.
    """
    if isinstance(node, dict):
        out = {}
        for k, v in node.items():
            v = _canonical_equation_order(v)
            if k == "equations" and isinstance(v, list):
                v = sorted(v, key=lambda e: json.dumps(e, sort_keys=True))
            out[k] = v
        return out
    if isinstance(node, list):
        return [_canonical_equation_order(v) for v in node]
    return node


def _read_json(path: str) -> dict:
    with open(path) as fh:
        return json.load(fh)


def _expand_raw(path: str) -> dict:
    """The raw §9.7 pipeline (resolve → lower → Expand), mirroring the Julia
    golden generator. Under Option B (esm-spec §9.6.4) ``lower`` preserves
    references + registries; ``expand_document`` produces the Option-A image the
    ``expanded*.esm`` goldens pin (RFC out-of-line-expression-templates §12
    gate 1)."""
    raw = _read_json(path)
    resolved = resolve_template_machinery(raw, os.path.dirname(path))
    return expand_document(lower_expression_templates(resolved if resolved is not None else raw))


def _err_code(fn) -> str | None:
    try:
        fn()
        return None
    except ExpressionTemplateError as e:
        return e.code


@pytest.mark.parametrize(
    "group,fixture",
    [
        ("import_rename_two_instances", "fixture.esm"),
        ("import_rename_two_instances", "expanded.esm"),
        ("emit_rename_dotted_keys", "fixture.esm"),
        ("emit_rename_dotted_keys", "emitted.esm"),
    ],
)
def test_two_grid_stencil_covers_the_boundaries(group, fixture):
    file = load_path(os.path.join(CONF, group, fixture))
    u0 = {"TwoGrids.cf": list(range(16)), "TwoGrids.cc": list(range(8))}
    problem = esm_problem(file, (0.0, 1.0), u0=u0)
    build = problem.build
    dy = build.rhs_function(0.0, build.y0)
    for name, n in (("TwoGrids.cf", 16), ("TwoGrids.cc", 8)):
        np.testing.assert_array_equal(dy[build.state_layout[name]], [0, *([n] * (n - 2)), 0])


def test_build_rejects_an_incomplete_whole_state_stencil():
    path = os.path.join(CONF, "import_rename_two_instances", "expanded.esm")
    doc = _read_json(path)
    equation = doc["models"]["TwoGrids"]["equations"][0]
    equation["rhs"] = equation["rhs"]["values"][0]
    with pytest.raises(SimulationError, match=r"D\(TwoGrids\.cf\): RHS produces 14 elements"):
        esm_problem(load_string(json.dumps(doc)), (0.0, 1.0))


def test_build_rejects_a_short_whole_faq_with_a_literal_singleton_axis():
    doc = {
        "esm": "2.6.0",
        "metadata": {"name": "ShortSingletonFaq"},
        "index_sets": {
            "face": {"kind": "interval", "size": 1},
            "column": {"kind": "interval", "size": 3},
        },
        "models": {
            "M": {
                "variables": {"u": {"type": "unknown", "shape": ["face", "column"], "default": 0}},
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                        "rhs": {
                            "op": "faq",
                            "args": [],
                            "output_idx": [1, "j"],
                            "ranges": {"j": [1, 2]},
                            "expr": "j",
                        },
                    }
                ],
            }
        },
    }
    with pytest.raises(SimulationError, match=r"D\(M\.u\): RHS produces 2 elements"):
        esm_problem(load_string(json.dumps(doc)), (0.0, 1.0))


# ---------------------------------------------------------------------------
# Conformance fixture groups vs the committed Julia goldens
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    "group,fixture,golden",
    [
        ("import_smoke", "fixture.esm", "expanded.esm"),
        ("import_diamond", "fixture.esm", "expanded.esm"),
        ("import_order_determinism", "fixture_import_order.esm", "expanded_import_order.esm"),
        (
            "import_order_determinism",
            "fixture_priority_override.esm",
            "expanded_priority_override.esm",
        ),
        # §5.5.3.1 rule 1: integer ratio {op:/,args:[1,N]} inside a nested
        # aggregate expr stays integer on the AST-golden pathway.
        ("faq_int_ratio_golden", "fixture.esm", "expanded.esm"),
        # §9.7.7 import renaming / namespacing / free-name rebinding
        ("import_rename_two_instances", "fixture.esm", "expanded.esm"),
        ("import_where_rename_two_instances", "fixture.esm", "expanded.esm"),
        ("import_rebind_keyed_factors", "fixture.esm", "expanded.esm"),
        ("import_rename_diamond", "fixture.esm", "expanded.esm"),
        ("import_rename_integral_axis", "fixture.esm", "expanded.esm"),
        # §9.7.6 substitution is per-FIELD: a metaparameter named after the
        # structural string field beside it must not rewrite that field.
        ("metaparam_axis_name_collision", "fixture.esm", "expanded.esm"),
        ("metaparam_structural_field_collision", "fixture.esm", "expanded.esm"),
        # §9.7.7 rename through map entries spelled like structural keys.
        ("import_rename_name_keyed_map_entries", "fixture.esm", "expanded.esm"),
        # §9.3: a library's `enum` ops resolve against the library's own block.
        ("import_library_enum", "fixture.esm", "expanded.esm"),
        # Rule 3 lowers an `enum` op spelled by a parameter per template
        # instance, at load (esm-spec §9.6.4 rule 3); the golden carries it.
        (
            "import_library_enum",
            "fixture_importer_redeclares.esm",
            "expanded_importer_redeclares.esm",
        ),
    ],
)
def test_import_conformance_matches_golden(group, fixture, golden):
    """The raw pipeline (resolve → lower) must match the Julia-generated
    golden structurally, for the whole document."""
    got = _canonical_equation_order(_expand_raw(os.path.join(CONF, group, fixture)))
    want = _canonical_equation_order(_read_json(os.path.join(CONF, group, golden)))
    assert got == want


def test_import_smoke_typed_load():
    """§9.7.7 four-file layering: index sets merged and folded at the edge
    bindings; D(c, wrt: lon) lowered to the makearray rule body."""
    f = load_path(os.path.join(CONF, "import_smoke", "fixture.esm"))
    assert f.index_sets["lon"]["size"] == 288
    assert f.index_sets["lat"]["size"] == 181
    eq = f.models["Advection"].equations[0]
    assert eq.lhs.op == "D"
    assert eq.rhs.args[1].op == "makearray"


def test_import_diamond_dedups_at_first_occurrence():
    f = load_path(os.path.join(CONF, "import_diamond", "fixture.esm"))
    assert f.index_sets["cells"]["size"] == 10  # NC default, deduped once


def test_effective_order_pins_tie_break_and_priority_flips_it():
    """Winner sanity, independent of the goldens: earlier import wins the
    equal-priority tie (2*x); explicit priority 10 out-ranks it (5*x)."""
    d1 = _expand_raw(os.path.join(CONF, "import_order_determinism", "fixture_import_order.esm"))
    assert _defining(d1, "M", "y")["args"][0] == 2
    d2 = _expand_raw(
        os.path.join(CONF, "import_order_determinism", "fixture_priority_override.esm")
    )
    assert _defining(d2, "M", "y")["args"][0] == 5


# ---------------------------------------------------------------------------
# Valid suite: library file + minimal consumer
# ---------------------------------------------------------------------------


def test_valid_suite_library_file_loads_clean():
    """A model-less template-library document loads (esm-spec §9.7.1) and its
    top-level DECLARATIONS SURVIVE.

    This test used to assert the opposite — that round-trip "strips every §9.7
    construct, leaving the folded registry" — which enshrined the bug as the
    contract. §9.6.4 rule 5: Option A expands `apply_expression_template` CALL
    SITES; it does not delete DECLARATIONS. The registry and `metaparameters` are
    peers of `index_sets` and survive `parse -> emit` verbatim; a library file
    MUST round-trip to itself. Dropping them emitted `{esm, metadata,
    index_sets}` — none of the five top-level payload keys — which the schema's
    top-level `anyOf` rejects, so a conforming library was unrepresentable.
    """
    lib = load_path(os.path.join(VALID_DIR, "template_import_lib.esm"))
    assert not lib.models
    assert lib.expression_templates, "the template registry is a declaration; it survives"
    assert lib.metaparameters, "the metaparameter block is a declaration; it survives"
    # A library is GENERIC: `N` is bound per import edge, so an unbound load must
    # NOT fold `size: "N"` to the default. Folding it here would hard-wire the
    # library to 8 and destroy the genericity that makes it a library.
    assert lib.index_sets["cells"]["size"] == "N"

    # But a loader-API binding (§9.7.6 site 4) is a request to INSTANTIATE the
    # library at a size, so there the fold is exactly what was asked for.
    lib12 = load_path(os.path.join(VALID_DIR, "template_import_lib.esm"), metaparameters={"N": 12})
    assert lib12.index_sets["cells"]["size"] == 12


def test_valid_suite_minimal_consumer():
    m = load_path(os.path.join(VALID_DIR, "template_import_minimal.esm"))
    assert m.index_sets["cells"]["size"] == 8  # §9.7.5 merge into consumer
    y = _defining_typed(m.models["M"], "y")
    assert y.op == "*"
    assert y.args == ["x", 8]


# ---------------------------------------------------------------------------
# metaparameter_resolutions: subsystem-ref bindings (§9.7.6 site 3)
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    "wrapper,golden,n",
    [("wrapper_n4.esm", "expanded_n4.esm", 4), ("wrapper_n8.esm", "expanded_n8.esm", 8)],
)
def test_metaparameter_resolutions_subsystem_bindings(wrapper, golden, n):
    f = load_path(os.path.join(CONF, "metaparameter_resolutions", wrapper))
    sub = f.models["Sweep"].subsystems["Problem"]
    # Expression position: bare "N" substituted as an integer literal.
    assert _defining_typed(sub, "npts") == n
    # Expression-position division stays an AST division (no folding).
    half = _defining_typed(sub, "half")
    assert half.op == "/"
    assert half.args == [n, 2]
    # Structural site: the aggregate dense range folded exactly.
    ramp = _defining_typed(sub, "ramp")
    assert ramp.op == "faq"
    assert ramp.ranges == {"i": [1, n // 2]}
    # Typed round-trip matches the golden, fully structurally.
    got = _canonical_equation_order(_serialize_esm_file(f))
    want = _canonical_equation_order(
        _read_json(os.path.join(CONF, "metaparameter_resolutions", golden))
    )
    assert got == want


def test_loader_api_bindings_and_defaults():
    """§9.7.6 binding sites 4 (loader API) and 5 (defaults, last)."""
    problem = os.path.join(CONF, "metaparameter_resolutions", "problem.esm")
    fdef = load_path(problem)
    assert _defining_typed(fdef.models["Problem"], "npts") == 2  # default
    fapi = load_path(problem, metaparameters={"N": 6})
    assert _defining_typed(fapi.models["Problem"], "npts") == 6  # API > default
    assert _defining_typed(fapi.models["Problem"], "ramp").ranges == {"i": [1, 3]}
    # Binding a name the document does not declare is an error.
    assert (
        _err_code(lambda: load_path(problem, metaparameters={"Q": 1}))
        == "operator_import_unknown_name"
    )


def test_round_trip_emits_expanded_folded_form():
    """A CONSUMER file round-trips to its expanded, folded form (§9.7.6).

    ``expression_template_imports`` IS an import edge and is consumed, along with
    the ``apply_expression_template`` call sites it lowers. This fixture declares
    NO top-level ``expression_templates`` registry and NO top-level
    ``metaparameters`` block, so there is no DECLARATION here to preserve —
    contrast ``test_template_library_round_trips_to_itself``. NLON / NLAT are
    declared by the IMPORTED grid and closed at the edge, so they fold away.
    """
    f = load_path(os.path.join(CONF, "import_smoke", "fixture.esm"))
    text = to_json(f)
    assert "operator_imports" not in text
    assert "metaparameters" not in text
    assert "operators" not in text
    assert "apply_operator" not in text
    reloaded = load_string(text)
    assert reloaded.index_sets["lon"]["size"] == 288
    assert reloaded.models["Advection"].equations[0].rhs.args[1].op == "makearray"


@pytest.mark.parametrize("lib", ["template_import_lib.esm", "template_import_rename_lib.esm"])
def test_template_library_round_trips_to_itself(lib):
    """A TEMPLATE-LIBRARY file MUST round-trip to ITSELF (§9.6.4 rule 5, §9.7.6).

    The top-level ``expression_templates`` registry and ``metaparameters`` block
    are DECLARATIONS — peers of ``index_sets``, not ``apply_expression_template``
    call sites. Option A expands call sites; it does NOT delete declarations.
    Both survive ``parse -> emit`` VERBATIM.

    ``resolve_template_machinery`` deleted both, so a pure library file emitted
    as ``{esm, metadata, index_sets}`` — NONE of the five top-level payload keys,
    which the schema's top-level ``anyOf`` rejects. A conforming library was
    legal on disk and illegal the instant it was loaded and re-emitted.

    VERBATIM is asserted, not merely "present": the close/fold/compose phases
    mutate the working registry in place (``size: "N"`` -> ``size: 8``), so
    preserving the WORKING copy would emit the folded form and the library would
    still not round-trip to ITSELF. Mirrors the Rust
    ``template_library_round_trips_to_itself`` and the TypeScript
    ``§9.6.4 rule 5: a template library round-trips to itself``.
    """
    path = os.path.join(VALID_DIR, lib)
    on_disk = _read_json(path)
    # The fixture may spell the esm-2.3 names; it is read as a load reads it
    # (esm-spec §9.6.12), and the library round-trips to that reading.
    rewrite_old_spellings(on_disk)
    assert on_disk.get("operators"), f"{lib} must author the registry to pin anything"
    assert on_disk.get("metaparameters"), f"{lib} must author metaparameters to pin anything"

    # The resolver's own output — the tree every downstream pass and the emit
    # surface see.
    resolved = resolve_template_machinery(on_disk, os.path.dirname(path))
    assert resolved is not None
    assert resolved["operators"] == on_disk["operators"]
    assert resolved["metaparameters"] == on_disk["metaparameters"]
    # The import EDGE, by contrast, is consumed.
    assert "operator_imports" not in resolved

    # The reference-preserving EMIT surface (the cross-binding byte-identity
    # surface): the emitted document keeps both declarations and is itself a
    # legal, loadable document — the property that was actually broken.
    emitted = emit_document(_read_json(path), os.path.dirname(path))
    assert emitted["operators"] == on_disk["operators"]
    assert emitted["metaparameters"] == on_disk["metaparameters"]
    assert any(k in emitted for k in ("models", "reaction_systems", "data_sources", "operators")), (
        f"{lib}: emitted form carries none of the five top-level payload keys"
    )
    load_string(emit_esm_string(emitted), base_path=os.path.dirname(path))

    # ...and the typed load -> save surface.
    typed = json.loads(to_json(load_path(path)))
    assert typed["operators"] == on_disk["operators"]
    assert typed["metaparameters"] == on_disk["metaparameters"]


def test_edge_consumed_metaparameter_still_folds_away():
    """The declarations survive, but a metaparameter CONSUMED AT AN IMPORT EDGE
    is still closed and folded away (§9.7.6 binding site 1).

    The imported grid declares NLON / NLAT, the edge binds them, and neither the
    name nor a ``metaparameters`` block may leak into the importing document's
    resolved or emitted scope. The negative half of
    ``test_template_library_round_trips_to_itself``: restoring the authored
    SNAPSHOT must not become "re-export everything the resolver saw".
    """
    path = os.path.join(CONF, "import_smoke", "fixture.esm")
    resolved = resolve_template_machinery(_read_json(path), os.path.dirname(path))
    assert resolved is not None
    assert "metaparameters" not in resolved
    assert resolved["index_sets"]["lon"]["size"] == 288
    assert resolved["index_sets"]["lat"]["size"] == 181

    text = emit_esm_string(emit_document(_read_json(path), os.path.dirname(path)))
    assert "metaparameters" not in text
    assert "NLON" not in text
    assert "NLAT" not in text


def test_import_where_rename_carries_where_shape():
    """§9.7.7: importing a `where`-constrained rule twice under prefix rewrites
    each instance's ``where.F.shape`` from x to meshA.x / meshB.x in lockstep
    with the index set, so each rule registers and fires ONLY on its own field.
    Without the rewrite this raised operator_constraint_unknown_index_set."""
    d = _expand_raw(os.path.join(CONF, "import_where_rename_two_instances", "fixture.esm"))
    va = _defining(d, "TwoGrids", "div_A")
    vb = _defining(d, "TwoGrids", "div_B")
    assert va["op"] == "*" and vb["op"] == "*"  # both div nodes lowered
    assert va["args"][0]["op"] == "/" and va["args"][0]["args"][1] == 16
    assert vb["args"][0]["op"] == "/" and vb["args"][0]["args"][1] == 8
    assert va["args"][1] == "F_A" and vb["args"][1] == "F_B"
    f = load_path(os.path.join(CONF, "import_where_rename_two_instances", "fixture.esm"))
    assert f.index_sets["meshA.x"]["size"] == 16
    assert f.index_sets["meshB.x"]["size"] == 8


def test_import_rename_integral_axis_follows_var_and_bounds():
    """§9.7.7 occurrence list for an ``integral`` rewrite rule: the rename must
    rewrite the AXIS-NAMING scalar fields of the match — the integration
    variable ``var`` AND a bare-axis-name ``lower``/``upper`` bound — alongside
    ``wrt``/``dim``. Otherwise the renamed instance keeps matching the library's
    own axis, never fires on the consumer's renamed one, and the integral
    survives lowering (``unlowered_operator``)."""
    d = _expand_raw(os.path.join(CONF, "import_rename_integral_axis", "fixture.esm"))
    # (the fixture's prose mentions the op by name, so match the op FIELD)
    models = json.dumps(d["models"], separators=(",", ":"))
    assert '"op":"integral"' not in models, "an `integral` survived lowering"
    # Each instance lowered on its OWN axis at its OWN cell measure: the rename
    # carried `var`/`upper` per edge, so col's rule fired on lev, row's on lat.
    for var, axis, n in (("Q", "lev", 4), ("P", "lat", 3)):
        agg = _defining(d, "Column", var)
        assert agg["op"] == "faq"
        assert agg["ranges"]["i"] == {"from": axis}
        assert agg["ranges"]["j"] == {"from": axis}
        assert agg["expr"]["args"][1] == {"op": "/", "args": [1, n]}
    f = load_path(os.path.join(CONF, "import_rename_integral_axis", "fixture.esm"))
    assert f.index_sets["lev"]["size"] == 4
    assert f.index_sets["lat"]["size"] == 3


def test_import_where_rename_unknown_index_set_rejected():
    """A `where` shape naming a set the library never declares survives the
    rename as spelled and is rejected at rule registration (esm-spec §9.6.6)."""
    assert (
        _err_code(
            lambda: load_path(
                os.path.join(CONF, "import_where_rename_unknown_index_set", "fixture.esm")
            )
        )
        == "operator_constraint_unknown_index_set"
    )


def test_library_enum_keeps_the_library_value_under_an_importer_redeclaration():
    """esm-spec §9.3: the importer's same-name enum (g_per_hp_hr = 7) does not
    reach the library's template body, which keeps the library's 1; the
    importer's own `enum` ops, including one bound into the template's
    parameter, resolve against the importer's block."""
    f = load_path(os.path.join(CONF, "import_library_enum", "fixture_importer_redeclares.esm"))
    m = f.models["Consumer"]
    library_body = _defining_typed(m, "isPerHorsepowerHour")
    assert library_body.op == "=="
    assert library_body.args[1].op == "const" and library_body.args[1].value == 1
    importer_own = _defining_typed(m, "importerCode")
    assert importer_own.op == "const" and importer_own.value == 7
    caller_bound = _defining_typed(m, "callerBoundCode")
    assert caller_bound.args[0].value == 7
    assert caller_bound.args[1].value == 1
    # The library's own call binds `g_per_gallon`, so it keeps the library's 2; a
    # symbol the importer binds, directly or through a forwarded parameter, takes 9.
    assert _defining_typed(m, "gallonCode").value == 2
    assert _defining_typed(m, "importerBoundCode").value == 9
    assert _defining_typed(m, "forwardedCode").value == 9


def test_library_enum_own_call_needs_no_importer_enums():
    """esm-spec §9.3: a symbol a library binds in its own call resolves against
    the library's `enums` block, so an importer that declares no enums loads."""
    f = load_path(os.path.join(CONF, "import_library_enum", "fixture.esm"))
    gallon = _defining_typed(f.models["Consumer"], "gallonCode")
    assert gallon.op == "const" and gallon.value == 2


@pytest.mark.parametrize("fixture", ["fixture.esm", "fixture_importer_declares.esm"])
def test_library_enum_undeclared_is_reported_against_the_library(fixture):
    """esm-spec §9.3: a library body naming an enum the library does not declare
    is `unknown_enum` at the import edge, naming the library and the template —
    even when the importer declares that enum."""
    with pytest.raises(ExpressionTemplateError) as excinfo:
        load_path(os.path.join(CONF, "import_library_enum_undeclared", fixture))
    assert excinfo.value.code == "unknown_enum"
    assert "lib.esm" in str(excinfo.value)
    assert "plus_horsepower_code" in str(excinfo.value)


# ---------------------------------------------------------------------------
# Invalid fixtures: every §9.7 diagnostic code, machine-checked
# ---------------------------------------------------------------------------


def _invalid_fixture_names():
    return sorted(f for f in os.listdir(INVALID_DIR) if f.endswith(".esm"))


# ---------------------------------------------------------------------------
# Invalid fixtures in the SHARED corpus whose declared defect the esm 1.0.0
# conversion erased. The corpus is owned by a different work-stream, so this
# package cannot repair them; each is NAMED (never glob-matched) and carries the
# exact defect and its repair, so the list cannot silently absorb an unrelated
# regression. Delete an entry the moment its fixture is repaired upstream.
#
# Currently empty: `import_version_too_old.esm` was the sole entry, and it has
# been resolved upstream by RETIRING the diagnostic rather than restoring the
# fixture -- see `test_invalid_fixture_set_covers_the_reachable_code_table`.
# ---------------------------------------------------------------------------
_CORPUS_DEFECTS: dict[str, str] = {}


@pytest.mark.parametrize("fname", _invalid_fixture_names())
def test_invalid_template_import_fixture(fname):
    if fname in _CORPUS_DEFECTS:
        pytest.xfail(f"{fname}: {_CORPUS_DEFECTS[fname]}")
    expected = _read_json(str(conftest.INVALID_DIR / "expected_errors.json"))
    entry = expected[fname]
    assert entry["resolver_only"] is True
    want = entry["resolver_error_code"]
    with pytest.raises(ExpressionTemplateError) as excinfo:
        load_path(os.path.join(INVALID_DIR, fname))
    assert excinfo.value.code == want


def test_invalid_fixture_set_covers_the_reachable_code_table():
    """The fixture set exercises every REACHABLE §9.6.6 / §9.7 code.

    Two codes are deliberately absent. `operator_import_unresolved` is exercised
    by the unit tests below — a missing file is not representable as a fixture.
    `operator_import_version_too_old` is RETIRED as unreachable: it gated files
    declaring an esm version older than `expression_template_imports`, and from
    1.0.0 such a file is rejected by the major-version gate in `load` long before
    the template resolver sees it, so no document can reach the code. Its fixture
    was deleted upstream. The gate FUNCTION is still covered directly, below, as
    defence in depth.
    """
    expected = _read_json(str(conftest.INVALID_DIR / "expected_errors.json"))
    seen = {expected[f]["resolver_error_code"] for f in _invalid_fixture_names()}
    for code in [
        "operator_import_not_library",
        "operator_library_illegal_payload",
        "subsystem_ref_is_operator_library",
        "operator_import_cycle",
        "operator_import_name_conflict",
        "operator_import_unknown_name",
        "operator_import_index_set_conflict",
        "operator_recursive_body",
        "operator_body_expansion_too_deep",
        "metaparameter_unbound",
        "metaparameter_type_error",
        "metaparameter_name_conflict",
        # §9.7.7 import renaming / namespacing / free-name rebinding
        "operator_import_rename_unknown_name",
        "operator_import_rebind_unknown_name",
        "operator_import_rename_collision",
        "operator_import_rename_invalid",
    ]:
        assert code in seen


# ---------------------------------------------------------------------------
# Unit-level behavior over generated files
# ---------------------------------------------------------------------------


def _model_json(extra_model_fields: str = "", top_fields: str = "") -> str:
    return f"""
    {{
      "esm": "1.0.0",
      "metadata": {{"name": "t"}},{top_fields}
      "models": {{
        "M": {{{extra_model_fields}
          "variables": {{"x": {{"type": "unknown", "units": "1", "default": 0.5}}}},
          "equations": [{{"lhs": {{"op": "D", "args": ["x"], "wrt": "t"}},
                         "rhs": {{"op": "-", "args": ["x"]}}}}]
        }}
      }}
    }}
    """


def test_template_import_unresolved_missing_and_unparsable_ref(tmp_path):
    p = tmp_path / "m.esm"
    p.write_text(_model_json('\n"operator_imports": [{"ref": "./nope.esm"}],'))
    assert _err_code(lambda: load_path(str(p))) == "operator_import_unresolved"
    (tmp_path / "junk.esm").write_text("{not json")
    p.write_text(_model_json('\n"operator_imports": [{"ref": "./junk.esm"}],'))
    assert _err_code(lambda: load_path(str(p))) == "operator_import_unresolved"


def test_only_filters_visibility_not_internal_wiring(tmp_path):
    (tmp_path / "lib.esm").write_text(
        json.dumps(
            {
                "esm": "1.0.0",
                "metadata": {"name": "lib"},
                "operators": {
                    "t_inner": {"params": [], "body": 7},
                    "t_keep": {
                        "params": [],
                        "body": {
                            "op": "*",
                            "args": [
                                2,
                                {
                                    "op": "apply_operator",
                                    "args": [],
                                    "name": "t_inner",
                                    "bindings": {},
                                },
                            ],
                        },
                    },
                    "t_drop": {"params": [], "body": 9},
                },
            }
        )
    )
    # esm-spec §9.6.4 Option B: t_keep's body reference to t_inner resolved in
    # the LIBRARY's own scope. Bodies are no longer inlined (§9.7.3), so
    # importing `only: [t_keep]` carries the internal-wiring reference-closure
    # (t_inner) along and the reference SURVIVES; Expand yields 2 * 7 (the
    # Option-A image, §9.6.4 rule 2).
    p = tmp_path / "m.esm"
    p.write_text(_model_json('\n"operator_imports": [{"ref": "./lib.esm", "only": ["t_keep"]}],'))
    raw = json.loads(p.read_text())
    resolved = resolve_template_machinery(raw, str(tmp_path))
    tpl = resolved["models"]["M"]["operators"]
    # t_keep kept explicitly; t_inner carried by the reference closure;
    # t_drop (unreferenced, filtered) is gone.
    assert set(tpl.keys()) == {"t_keep", "t_inner"}
    assert tpl["t_keep"]["body"] == {
        "op": "*",
        "args": [
            2,
            {"op": "apply_operator", "args": [], "name": "t_inner", "bindings": {}},
        ],
    }
    assert tpl["t_inner"]["body"] == 7
    # The surviving reference expands to the inlined value (2 * 7).
    from earthsci_ast.lower_expression_templates import _expand_all

    assert _expand_all(tpl["t_keep"]["body"], tpl, "only-closure") == {"op": "*", "args": [2, 7]}
    # Referencing a filtered-out name from an expression position fails.
    p2 = tmp_path / "m2.esm"
    p2.write_text(
        _model_json(
            '\n"operator_imports": [{"ref": "./lib.esm", "only": ["t_keep"]}],\n'
            '"operators": {"local_uses_drop": {"params": [],\n'
            '  "body": {"op": "apply_operator", "args": [], '
            '"name": "t_drop", "bindings": {}}}},'
        )
    )
    assert _err_code(lambda: load_path(str(p2))) == "operator_unknown_definition"


def test_diamond_with_conflicting_edge_bindings_rejected(tmp_path):
    (tmp_path / "grid.esm").write_text(
        json.dumps(
            {
                "esm": "1.0.0",
                "metadata": {"name": "grid"},
                "metaparameters": {"NC": {"type": "integer"}},
                "index_sets": {"cells": {"kind": "interval", "size": "NC"}},
                "operators": {"nc": {"params": [], "body": "NC"}},
            }
        )
    )
    p = tmp_path / "m.esm"
    p.write_text(
        _model_json(
            '\n"operator_imports": ['
            '{"ref": "./grid.esm", "bindings": {"NC": 4}},'
            '{"ref": "./grid.esm", "bindings": {"NC": 8}}],'
        )
    )
    assert _err_code(lambda: load_path(str(p))) in (
        "operator_import_name_conflict",
        "operator_import_index_set_conflict",
    )
    # Equal instantiation on both edges dedups cleanly.
    p.write_text(
        _model_json(
            '\n"operator_imports": ['
            '{"ref": "./grid.esm", "bindings": {"NC": 4}},'
            '{"ref": "./grid.esm", "bindings": {"NC": 4}}],'
        )
    )
    f = load_path(str(p))
    assert f.index_sets["cells"]["size"] == 4


def test_edge_bindings_unknown_names_and_non_integers(tmp_path):
    (tmp_path / "lib.esm").write_text(
        json.dumps(
            {
                "esm": "1.0.0",
                "metadata": {"name": "lib"},
                "metaparameters": {"N": {"type": "integer", "default": 8}},
                "operators": {"n": {"params": [], "body": "N"}},
            }
        )
    )
    p = tmp_path / "m.esm"
    p.write_text(_model_json('\n"operator_imports": [{"ref": "./lib.esm", "bindings": {"Q": 1}}],'))
    assert _err_code(lambda: load_path(str(p))) == "operator_import_unknown_name"
    # A non-integer binding is schema-invalid (TemplateImport.bindings is
    # integer-typed), so `load` rejects at schema validation; the
    # resolver-level backstop still reports metaparameter_type_error.
    p.write_text(
        _model_json('\n"operator_imports": [{"ref": "./lib.esm", "bindings": {"N": 2.5}}],')
    )
    with pytest.raises(SchemaValidationError):
        load_path(str(p))
    raw = json.loads(p.read_text())
    assert (
        _err_code(lambda: resolve_template_machinery(raw, str(tmp_path)))
        == "metaparameter_type_error"
    )


def test_metaparameter_fold_ranges_regions_size_exact(tmp_path):
    p = tmp_path / "m.esm"
    p.write_text(
        json.dumps(
            {
                "esm": "1.1.0",
                "metadata": {"name": "fold"},
                "metaparameters": {"N": {"type": "integer", "default": 6}},
                "index_sets": {
                    "cells": {"kind": "interval", "size": {"op": "*", "args": ["N", 2]}}
                },
                "models": {
                    "M": {
                        "variables": {
                            "x": {"type": "unknown", "units": "1", "default": 0.5},
                            "agg": {"type": "unknown", "units": "1"},
                            "ma": {"type": "unknown", "units": "1"},
                        },
                        # `agg` / `ma` are OBSERVED unknowns: their structural
                        # metaparameter sites live on their defining EQUATIONS.
                        "equations": [
                            {
                                "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                                "rhs": {"op": "-", "args": ["x"]},
                            },
                            {
                                "lhs": "agg",
                                "rhs": {
                                    "op": "faq",
                                    "output_idx": ["i"],
                                    "args": ["x"],
                                    "ranges": {"i": [1, {"op": "-", "args": ["N", 1]}]},
                                    "expr": {"op": "*", "args": ["x", "i"]},
                                },
                            },
                            {
                                "lhs": "ma",
                                "rhs": {
                                    "op": "makearray",
                                    "args": [],
                                    "regions": [[[{"op": "/", "args": ["N", 2]}, "N"]]],
                                    "values": [1.5],
                                },
                            },
                        ],
                    }
                },
            }
        )
    )
    f = load_path(str(p))
    assert f.index_sets["cells"]["size"] == 12
    m = f.models["M"]
    assert _defining_typed(m, "agg").ranges == {"i": [1, 5]}
    assert _defining_typed(m, "ma").regions == [[[3, 6]]]


def test_expression_position_substitution_never_folds(tmp_path):
    p = tmp_path / "m.esm"
    p.write_text(
        json.dumps(
            {
                "esm": "1.0.0",
                "metadata": {"name": "subst"},
                "metaparameters": {"N": {"type": "integer", "default": 144}},
                "models": {
                    "M": {
                        "variables": {
                            "x": {"type": "unknown", "units": "1", "default": 0.5},
                            "dlon": {"type": "unknown", "units": "1"},
                        },
                        "equations": [
                            {
                                "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                                "rhs": {"op": "-", "args": ["x"]},
                            },
                            {"lhs": "dlon", "rhs": {"op": "/", "args": [360, "N"]}},
                        ],
                    }
                },
            }
        )
    )
    f = load_path(str(p))
    dlon = _defining_typed(f.models["M"], "dlon")
    assert dlon.op == "/"
    assert dlon.args == [360, 144]


def _chain_doc(n: int) -> dict:
    """An n-template body-reference chain c_01 -> ... -> c_<n>."""
    tpl = {}
    for i in range(1, n + 1):
        name = f"c_{i:02d}"
        if i == n:
            tpl[name] = {"params": [], "body": 1}
        else:
            tpl[name] = {
                "params": [],
                "body": {
                    "op": "apply_operator",
                    "args": [],
                    "name": f"c_{i + 1:02d}",
                    "bindings": {},
                },
            }
    return {
        "esm": "1.0.0",
        "metadata": {"name": "chain"},
        "models": {
            "M": {
                "operators": tpl,
                "variables": {"x": {"type": "unknown", "default": 0.5}},
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                        "rhs": {"op": "-", "args": ["x"]},
                    }
                ],
            }
        },
    }


def test_body_composition_inlines_acyclic_dag_and_depth_bound_is_exact():
    # A 3-deep local chain inlines through the §9.6.3 fixpoint untouched.
    doc = {
        "esm": "1.0.0",
        "metadata": {"name": "chain3"},
        "models": {
            "M": {
                "operators": {
                    "c1": {
                        "params": [],
                        "body": {
                            "op": "+",
                            "args": [
                                1,
                                {
                                    "op": "apply_operator",
                                    "args": [],
                                    "name": "c2",
                                    "bindings": {},
                                },
                            ],
                        },
                    },
                    "c2": {
                        "params": [],
                        "body": {
                            "op": "+",
                            "args": [
                                2,
                                {
                                    "op": "apply_operator",
                                    "args": [],
                                    "name": "c3",
                                    "bindings": {},
                                },
                            ],
                        },
                    },
                    "c3": {"params": [], "body": 3},
                },
                "variables": {
                    "x": {"type": "unknown", "units": "1", "default": 0.5},
                    "y": {"type": "unknown", "units": "1"},
                },
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                        "rhs": {"op": "-", "args": ["x"]},
                    },
                    {
                        "lhs": "y",
                        "rhs": {
                            "op": "apply_operator",
                            "args": [],
                            "name": "c1",
                            "bindings": {},
                        },
                    },
                ],
            }
        },
    }
    # esm-spec §9.6.4 Option B: the 3-deep local chain is CHECKED (acyclic,
    # depth-bounded) but NOT inlined; the references survive lower and Expand
    # denotes the fully-inlined value (§9.6.4 rule 2).
    out = expand_document(lower_expression_templates(copy.deepcopy(doc)))
    assert _defining(out, "M", "y") == {"op": "+", "args": [1, {"op": "+", "args": [2, 3]}]}

    # Exactly MAX_TEMPLATE_EXPANSION_DEPTH templates chain: accepted; one
    # more: operator_body_expansion_too_deep. The depth counts TEMPLATES on
    # the longest chain — a 65-template chain is rejected, 64 accepted (the
    # shared generated fixture pins the reject side; this pins the boundary).
    assert lower_expression_templates(_chain_doc(MAX_TEMPLATE_EXPANSION_DEPTH)) is not None
    assert (
        _err_code(lambda: lower_expression_templates(_chain_doc(MAX_TEMPLATE_EXPANSION_DEPTH + 1)))
        == "operator_body_expansion_too_deep"
    )


def _chainlib_consumer(tmp_path, chain_len):
    """A consumer whose local `uses_head` template references the head of an
    imported `chain_len`-deep library chain (uninlined under Option B)."""
    tmp_path.mkdir(parents=True, exist_ok=True)
    lib = _chain_doc(chain_len)
    lib_doc = {
        "esm": "1.0.0",
        "metadata": {"name": "chainlib"},
        "operators": lib["models"]["M"]["operators"],
    }
    (tmp_path / "chainlib.esm").write_text(json.dumps(lib_doc))
    consumer = tmp_path / "m.esm"
    consumer.write_text(
        _model_json(
            '\n"operator_imports": [{"ref": "./chainlib.esm"}],\n'
            '"operators": {"uses_head": {"params": [],\n'
            '  "body": {"op": "apply_operator", "args": [], '
            '"name": "c_01", "bindings": {}}}},'
        )
    )
    return str(consumer)


def test_cross_file_chains_accumulate_depth_under_option_b(tmp_path):
    """esm-spec §9.6.4 Option B: with bodies NO LONGER inlined (§9.7.3
    check-only), an imported library's chain does NOT arrive closed — its
    references are preserved, so the §9.7.3 depth check in the CONSUMING scope
    spans the full cross-file chain. A consumer template referencing the head of
    a 63-deep library chain composes to depth 64 (accepted); referencing the
    head of a 64-deep chain composes to depth 65 and is rejected with
    `operator_body_expansion_too_deep`. (This inverts the pre-0.9.0 Option-A
    behavior, where inlined-closed library bodies counted as depth-1 leaves; the
    Julia reference dropped the old assertion for the same reason.)"""
    # 63-deep library + head reference = 64 templates on the chain → accepted.
    f = load_path(_chainlib_consumer(tmp_path / "ok", MAX_TEMPLATE_EXPANSION_DEPTH - 1))
    assert "M" in f.models
    # 64-deep library + head reference = 65 → rejected in the consuming scope.
    assert (
        _err_code(
            lambda: load_path(_chainlib_consumer(tmp_path / "bad", MAX_TEMPLATE_EXPANSION_DEPTH))
        )
        == "operator_body_expansion_too_deep"
    )


def test_effective_order_beats_sorted_name_order(tmp_path):
    """§9.7.4: the effective declaration order is imports (array order) then
    locals — NOT sorted template names. The first import's rule name sorts
    AFTER the second's, so a name-sorted tie-break would pick the wrong
    winner; the effective sequence must pin z_rule (2*x)."""
    (tmp_path / "lib_first.esm").write_text(
        json.dumps(
            {
                "esm": "1.0.0",
                "metadata": {"name": "lib_first"},
                "operators": {
                    "z_rule": {
                        "params": ["f"],
                        "match": {"op": "lowerme", "args": ["f"]},
                        "body": {"op": "*", "args": [2, "f"]},
                    }
                },
            }
        )
    )
    (tmp_path / "lib_second.esm").write_text(
        json.dumps(
            {
                "esm": "1.0.0",
                "metadata": {"name": "lib_second"},
                "operators": {
                    "a_rule": {
                        "params": ["f"],
                        "match": {"op": "lowerme", "args": ["f"]},
                        "body": {"op": "*", "args": [3, "f"]},
                    }
                },
            }
        )
    )
    p = tmp_path / "m.esm"
    p.write_text(
        json.dumps(
            {
                "esm": "1.0.0",
                "metadata": {"name": "order"},
                "models": {
                    "M": {
                        "operator_imports": [
                            {"ref": "./lib_first.esm"},
                            {"ref": "./lib_second.esm"},
                        ],
                        "variables": {
                            "x": {"type": "unknown", "units": "1", "default": 1.5},
                            "y": {"type": "unknown", "units": "1"},
                        },
                        "equations": [
                            {
                                "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                                "rhs": {"op": "-", "args": ["x"]},
                            },
                            {"lhs": "y", "rhs": {"op": "lowerme", "args": ["x"]}},
                        ],
                    }
                },
            }
        )
    )
    f = load_path(str(p))
    y = _defining_typed(f.models["M"], "y")
    assert y.op == "*"
    assert y.args == [2, "x"]  # the FIRST import's rule wins the tie


def test_body_may_not_reference_match_rule():
    doc = json.loads(
        _model_json(
            '\n"operators": {'
            '"rule": {"params": ["f"], "match": {"op": "lowerme", "args": ["f"]},'
            ' "body": {"op": "*", "args": [2, "f"]}},'
            '"uses_rule": {"params": [], "body": {"op": "apply_operator",'
            ' "args": [], "name": "rule", "bindings": {"f": 1}}}},'
        )
    )
    assert _err_code(lambda: lower_expression_templates(doc)) == "operator_unknown_definition"


def test_match_pattern_may_not_contain_apply_node():
    """esm-spec §9.7.3: match patterns MUST NOT reference templates — the
    match-with-apply rejection is now operator_invalid_definition."""
    doc = json.loads(
        _model_json(
            '\n"operators": {'
            '"frag": {"params": [], "body": 1},'
            '"rule": {"params": ["f"],'
            ' "match": {"op": "lowerme", "args": [{"op": "apply_operator",'
            ' "args": [], "name": "frag", "bindings": {}}]},'
            ' "body": {"op": "*", "args": [2, "f"]}}},'
        )
    )
    assert _err_code(lambda: lower_expression_templates(doc)) == "operator_invalid_definition"


def test_version_gate_flags_every_v097_construct():
    """The pre-0.8.0 gate, exercised DIRECTLY.

    From 1.0.0 ``load()`` rejects every major-version-0 document outright, so
    this gate is only reached by calling it — the 0.7.0 documents below are
    deliberately spelled in the LEGACY format (``"type": "state"``) they would
    have carried, because that is the only kind of file the gate ever sees.
    """
    for snippet in [
        '"metaparameters": {"N": {"type": "integer"}},',
        '"operators": {"t": {"params": [], "body": 1}},',
        '"reaction_systems": {"R": {"subsystems": {"S": {"operator_imports": []}}}},',
    ]:
        doc = json.loads(f"""
        {{"esm": "0.7.0", "metadata": {{"name": "old"}},{snippet}
         "models": {{"M": {{"variables": {{"x": {{"type": "state", "default": 0.5}}}},
                          "equations": []}}}}}}""")
        assert (
            _err_code(lambda: reject_template_imports_pre_v08(doc))
            == "operator_import_version_too_old"
        )
    # 0.8.0-and-later files pass the gate; 1.0.0 is what a real file declares.
    ok = json.loads("""
    {"esm": "1.0.0", "metadata": {"name": "new"},
     "metaparameters": {"N": {"type": "integer", "default": 1}},
     "operators": {"t": {"params": [], "body": 1}}}""")
    assert reject_template_imports_pre_v08(ok) is None


@pytest.mark.parametrize(
    ("key", "snippet"),
    [
        (
            "models",
            '"models": {"M": {"variables": {"x": {"type": "unknown", "default": 1.0}}, "equations": []}}',
        ),
        ("reaction_systems", '"reaction_systems": {"R": {"species": {}, "reactions": []}}'),
        ("data_sources", '"data_sources": {}'),
        ("coupling", '"coupling": []'),
        ("domain", '"domain": {"temporal": {}}'),
    ],
)
def test_root_templates_beside_component_payload_rejected(key, snippet):
    """A top-level ``expression_templates`` block makes the document a
    template-library file, which declares none of these keys (esm-spec §9.7.1).
    Rules are component-local (§9.6.3 constraint 4), so beside a component the
    block would be visible to nothing; loading refuses it instead."""
    head = '{"esm": "1.0.0", "metadata": {"name": "impure"}, "operators": {"double": {"params": ["a"], "body": {"op": "*", "args": [2, "a"]}}}, '
    assert (
        _err_code(lambda: load_string(head + snippet + "}")) == "operator_library_illegal_payload"
    ), key


def test_zero_parameter_templates_are_legal():
    """esm-spec §9.6.1 (0.8.0): params MAY be empty — a zero-parameter
    template is a named constant fragment."""
    doc = json.loads(
        _model_json(
            '\n"operators": {"two": {"params": [], "body": 2}},"initialization_equations": [],'
        )
    )
    doc["models"]["M"]["variables"]["y"] = {"type": "unknown", "units": "1"}
    doc["models"]["M"]["equations"].append(
        {
            "lhs": "y",
            "rhs": {
                "op": "apply_operator",
                "args": [],
                "name": "two",
                "bindings": {},
            },
        }
    )
    # Option B: `two` is target-free → the reference survives lower; Expand
    # yields the Option-A constant image.
    out = expand_document(lower_expression_templates(doc))
    assert _defining(out, "M", "y") == 2


# ---------------------------------------------------------------------------
# Spec pins: §4.3.2 makearray empty/inverted regions, §4.7 subsystem
# index-set merge (mirrors the Julia reference)
# ---------------------------------------------------------------------------


def test_makearray_empty_region_min_extent_loads_and_rebind_rejects():
    """§4.3.2: an interior region [2, N-1] at the minimum admissible extent
    N = 2 folds to the canonical EMPTY bound [2, 1] and loads clean; re-binding
    N = 1 at the loader API folds it to [2, 0] — INVERTED — and is rejected."""
    path = os.path.join(VALID_DIR, "makearray_empty_region_min_extent.esm")
    load_path(path)  # N = 2 (default) → empty bound, loads clean
    with pytest.raises(ExpressionTemplateError) as exc:
        load_path(path, metaparameters={"N": 1})
    assert exc.value.code == "makearray_region_inverted"


def test_makearray_region_below_one_is_refused_unless_empty():
    """§4.3.2: positions are 1-based, so a NON-EMPTY region starting below 1 is
    refused at load with makearray_region_out_of_range; an empty one is not,
    and an inverted pair keeps its own code."""
    from earthsci_ast.lower_expression_templates import _validate_makearray_regions

    def node(*regions):
        return {
            "op": "makearray",
            "args": [],
            "regions": list(regions),
            "values": [0] * len(regions),
        }

    with pytest.raises(ExpressionTemplateError) as exc:
        _validate_makearray_regions(node([[0, 2]]))
    assert exc.value.code == "makearray_region_out_of_range"
    with pytest.raises(ExpressionTemplateError) as exc:
        _validate_makearray_regions(node([[1, 2], [0, 0]]))
    assert exc.value.code == "makearray_region_out_of_range"
    _validate_makearray_regions(node([[0, -1]]))  # empty: contributes nothing
    _validate_makearray_regions(node([[1, 2], [0, -1]]))  # empty on one axis
    with pytest.raises(ExpressionTemplateError) as exc:
        _validate_makearray_regions(node([[0, -2]]))
    assert exc.value.code == "makearray_region_inverted"


def test_subsystem_index_set_merge_brings_axes_into_registry():
    """§4.7: a mounted subsystem file's top-level index_sets merge into the
    importing document's registry. The host redeclares cells deep-equal
    (idempotent) and gains vertices from the mesh file."""
    f = load_path(os.path.join(VALID_DIR, "subsystem_index_set_merge.esm"))
    assert f.index_sets["cells"]["size"] == 5
    assert f.index_sets["vertices"]["size"] == 4


def test_dim_axis_name_survives_metaparameter_substitution():
    """§9.7.6: a `dim` field names an AXIS / index set (a structural namespace),
    never an expression position. Even when a metaparameter `N` is bound to an
    integer, a body node's `"dim":"N"` must be preserved verbatim — NOT folded
    to the integer value — because `dim` is in `_META_SUBST_SKIP_KEYS`."""
    body = {"op": "sum", "dim": "N", "of": ["x"]}
    out = _substitute_metaparams(body, {"N": 7})
    assert out["dim"] == "N"
    # sanity: the substitution machinery IS active for genuine expression
    # positions (bare variable-reference strings), so this is a real skip.
    assert _substitute_metaparams("N", {"N": 7}) == 7


def test_metaparam_substitution_is_per_field_not_per_node():
    """§9.7.6: a bound metaparameter name is substituted only where it occurs as
    a bare string in an EXPRESSION position. The shared fixture names four
    metaparameters after the structural string field standing beside them —
    ``lev`` (the ``dim``/``wrt``/``var`` axis names), ``max`` (an operator name),
    ``flux`` (a node ``id``) and ``continuous`` (an ``expect_cadence`` enum
    value) — and writes each one in an expression position too, so both halves
    of the split are pinned at once.

    Before the fix an operator name WAS an expression position here: with ``max``
    bound to 3, ``{"op": "max", …}`` became ``{"op": 3, …}`` and the document
    then died in the typed load with a raw "cannot unmarshal number into `op`"
    instead of a diagnostic.
    """
    d = _expand_raw(os.path.join(CONF, "metaparam_axis_name_collision", "fixture.esm"))
    eqs = d["models"]["M"]["equations"]

    # NODE-HEADER fields survive verbatim…
    rhs0 = eqs[0]["rhs"]
    assert rhs0["op"] == "max"
    assert rhs0["id"] == "flux"
    assert rhs0["expect_cadence"] == "continuous"
    # …while the genuine expression position in the SAME node closes: the skip
    # is per-KEY, not per-NODE.
    assert rhs0["args"] == ["c", 3]

    # AXIS fields name a spatial coordinate (§4.9.1, §4.2), never a value.
    gargs = _defining(d, "M", "g")["args"]
    assert gargs[0]["dim"] == "lev"
    assert gargs[1]["wrt"] == "lev"
    assert gargs[2]["var"] == "lev"
    assert gargs[3] == 4

    # The two remaining collisions close in ordinary argument positions.
    assert _defining(d, "M", "s")["args"] == [5, 7]

    # OP-REGISTRY fields: a closed-registry id or literal enum parameterizing the
    # node's op is a name, not a value, so it is not an expression position
    # either. Each node carries a genuine expression position alongside it.
    rargs = _defining(d, "M", "r")["args"]
    assert rargs[0]["reduce"] == "max"
    assert rargs[0]["expr"]["args"] == ["i", 3]
    assert rargs[1]["semiring"] == "min_sum"
    assert rargs[1]["expr"]["args"] == ["i", 6]
    assert rargs[2]["fn"] == "max"
    assert rargs[2]["args"] == ["c", 3]
    # An open rewrite-target op's `attrs` mirror the fixed dim/side/wrt/var
    # slots, not `args` — scalar attribute NAMES, never expressions.
    assert rargs[3]["attrs"] == {"limiter": "max"}
    assert rargs[3]["args"] == ["c", 3]


def test_metaparam_structural_field_collision():
    """§9.7.6: loop symbols, references, enums, units and free text are names,
    and a map key is a declared name rather than a field.

    Four metaparameters are spelled like structural values — ``row_id`` (a join
    key column, free text), ``m`` (a unit symbol), ``edge`` (a placement tag, a
    comment, citation text), ``ode`` (an enum) — and each also sits in an
    expression position, where it closes; so does ``a``, a dense range bound
    beside the loop symbol ``p`` (a metaparameter spelled like a loop symbol is
    ``metaparameter_name_conflict``). Substituting the join clause turns
    ``{"on": [["row_id", "row_id"]], ...}`` into ``{"on": [[22, 22]], ...}``,
    which is not schema-valid.
    """
    fixture = os.path.join(CONF, "metaparam_structural_field_collision", "fixture.esm")
    d = _expand_raw(fixture)
    with open(os.path.join(CONF, "metaparam_structural_field_collision", "expanded.esm")) as fh:
        assert d == json.load(fh)

    m = d["models"]["M"]
    assert m["system_kind"] == "ode"
    assert m["reference"] == {"citation": "edge", "doi": "edge", "url": "edge", "notes": "row_id"}
    assert m["variables"]["u"]["default_units"] == "m"
    assert m["variables"]["u"]["location"] == "edge"
    (deq,) = [eq for eq in m["equations"] if not isinstance(eq["lhs"], str)]
    assert deq["_comment"] == "edge"
    assert deq["rhs"]["args"] == ["c", 3]

    r = _defining(d, "M", "r")
    assert r["output_idx"] == ["p"]
    assert r["join"] == [{"on": [["row_id", "row_id"]], "syms": ["p", "b"]}]
    assert r["expr"]["args"] == [22, 5]
    k = _defining(d, "M", "k")
    assert k["reduce"] == "max"
    assert k["output_idx"] == []
    assert k["ranges"]["p"] == [1, 11]
    assert k["expr"]["args"] == ["c", 7]

    # A map key is a declared name, not a field: variables named `source` and
    # `type` still have their guesses substituted.
    assert m["guesses"] == {
        "source": {"op": "*", "args": [5, 2]},
        "type": {"op": "*", "args": [5, 3]},
    }
    assert _defining(d, "M", "source")["args"] == ["c", 22]
    assert _defining(d, "M", "type")["args"] == ["c", 7]


def test_metaparameter_substitution_tables_match_shared_classification():
    """The skip set and the name-keyed map set are derived from a classification
    of every string-capable schema property
    (``scripts/check-metaparameter-substitution-fields.py``); all five bindings
    compare against the same file."""
    path = (
        conftest.CONFORMANCE_DIR.parent / "metaparameter_substitution" / "field_classification.json"
    )
    cls = json.loads(path.read_text())
    assert set(_META_SUBST_SKIP_KEYS) == set(cls["skip_keys"])
    assert set(_NAME_KEYED_MAP_KEYS) == set(cls["name_keyed_map_keys"])
    # The substitution-only kind must not leak into the rename walk's protected
    # set: that set is derived from the kinds, not from the skip set.
    assert not (_OPAQUE_KEYS & _RENAME_PROTECTED_KEYS)


def test_import_rename_walks_name_keyed_map_entries():
    """§9.7.7 + §9.7.6 map-key rule: the rename walk never dispatches on a map
    entry name. A `ranges` entry spelled `dim` still has its `from` follow the
    prefix, and apply-node `bindings` entries spelled `units` / `dim` are
    variable-reference positions, so their free names are rebindable."""
    d = _expand_raw(os.path.join(CONF, "import_rename_name_keyed_map_entries", "fixture.esm"))
    total = _defining(d, "M", "total")
    assert total["ranges"] == {"dim": {"from": "L.cells"}}
    assert total["expr"]["args"][1] == {"op": "*", "args": ["kk", "kk2"]}
