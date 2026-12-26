"""Coupling-library files + ``coupling_import`` role binding (esm-spec §10.9–§10.11).

Python counterpart of ``pkg/earthsci-ast-ts/src/coupling-imports.test.ts``:
detection, expansion, import-vs-inline flatten equivalence, multiple
instantiation, the §4.2 substitution surface, and each §10.11 diagnostic code.
"""

from __future__ import annotations

import json
import os
import re
from pathlib import Path

import pytest

from earthsci_ast import (
    flatten,
    is_coupling_library_doc,
    load_document,
    load_path,
    load_string,
    validate,
    validate_text,
)
from earthsci_ast.coupling_imports import (
    _rewrite_entry_in_place,
    _rewrite_scoped_ref,
    expand_coupling_imports,
)
from earthsci_ast.esm_types import CouplingImport, VariableMapCoupling
from earthsci_ast.flatten import (
    OperatorComposeUnresolvedTranslateError,
    VariableMapUnresolvedEndpointError,
)
from earthsci_ast.lower_expression_templates import ExpressionTemplateError

# A coupling-library file: roles + role-scoped edges, no models/data sources.
LIB = {
    "esm": "1.0.0",
    "metadata": {"name": "RothermelFuelCoupling"},
    "coupling_roles": {
        "Fuel": {"description": "fuel-property source"},
        "Spread": {"description": "Rothermel spread model"},
    },
    "coupling": [
        {
            "type": "variable_map",
            "from": "Fuel.sigma",
            "to": "Spread.sigma",
            "transform": "param_to_var",
        },
        {
            "type": "variable_map",
            "from": "Fuel.w_0",
            "to": "Spread.w0",
            "transform": "param_to_var",
        },
    ],
}


def _assembly(coupling):
    """An assembly mounting the two components the library wires."""
    return load_document(
        {
            "esm": "1.0.0",
            "metadata": {"name": "wildfire"},
            "models": {
                "FuelModelLookup": {
                    "variables": {
                        "sigma": {"type": "parameter", "units": "1/m", "default": 1},
                        "w_0": {"type": "parameter", "units": "kg/m^2", "default": 1},
                    },
                    "equations": [],
                },
                "RothermelFireSpread": {
                    "variables": {
                        "sigma": {"type": "parameter", "units": "1/m", "default": 0},
                        "w0": {"type": "parameter", "units": "kg/m^2", "default": 0},
                    },
                    "equations": [],
                },
            },
            "coupling": coupling,
        }
    )


def _load_ref(ref, base_path):
    return LIB


def _err_code(fn):
    try:
        fn()
        return "NO_ERROR"
    except (ExpressionTemplateError, OperatorComposeUnresolvedTranslateError) as e:
        return e.code
    except Exception:  # noqa: BLE001
        return "NON_CODE_ERROR"


def _import_entry(bind, ref="lib.esm"):
    return [{"type": "coupling_import", "ref": ref, "bind": bind}]


# ---------------------------------------------------------------------------
# is_coupling_library_doc
# ---------------------------------------------------------------------------


def test_is_coupling_library_doc_identifies_by_coupling_roles():
    assert is_coupling_library_doc(LIB) is True
    assert is_coupling_library_doc({"esm": "1.0.0", "models": {}}) is False
    assert is_coupling_library_doc(None) is False


# ---------------------------------------------------------------------------
# expand_coupling_imports
# ---------------------------------------------------------------------------


def test_expand_substitutes_roles_into_library_edges():
    f = _assembly(_import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"}))
    expanded = expand_coupling_imports(f, load_ref=_load_ref)
    assert all(isinstance(e, VariableMapCoupling) for e in expanded)
    assert [(e.from_var, e.to_var, e.transform) for e in expanded] == [
        ("FuelModelLookup.sigma", "RothermelFireSpread.sigma", "param_to_var"),
        ("FuelModelLookup.w_0", "RothermelFireSpread.w0", "param_to_var"),
    ]


def test_bare_expression_operand_spelled_like_a_role_survives_expansion():
    """esm-spec §10.10.2: inside an Expression only the top-level segment of a
    SCOPED reference is a role site. A bare operand spelled like a role name is
    neither substituted nor counted as a use, so validation and expansion agree."""
    lib = {
        "esm": "1.0.0",
        "metadata": {"name": "BareOperand"},
        "coupling_roles": {"Fuel": {}, "Spread": {}},
        "coupling": [
            {
                "type": "couple",
                "systems": ["Fuel", "Spread"],
                "connector": {
                    "equations": [
                        {
                            "from": "Fuel.sigma",
                            "to": "Spread.sigma",
                            "transform": "additive",
                            "expression": {"op": "*", "args": ["Fuel", "Fuel.sigma"]},
                        }
                    ]
                },
            }
        ],
    }
    f = _assembly(_import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"}))
    [edge] = expand_coupling_imports(f, load_ref=lambda ref, base: lib)
    expr = edge.connector.equations[0].expression
    assert [str(a) for a in expr.args] == ["Fuel", "FuelModelLookup.sigma"]


def test_bare_event_affect_lhs_is_not_a_role_site():
    """esm-spec §10.10.2: an affect's ``lhs`` is a role site only when scoped.
    A bare left side, ``_var`` included, is neither checked nor substituted."""
    from earthsci_ast.coupling_imports import _collect_role_segments

    event = {
        "type": "event",
        "conditions": [{"op": ">", "args": ["Fuel.sigma", 1]}],
        "affects": [{"lhs": "_var", "rhs": 0}, {"lhs": "Spread.sigma", "rhs": 0}],
    }
    assert _collect_role_segments(event) == {"Fuel", "Spread"}
    _rewrite_entry_in_place(event, lambda r: "X" + r, lambda r: r)
    assert [a["lhs"] for a in event["affects"]] == ["_var", "XSpread.sigma"]


def test_expand_leaves_file_without_import_untouched():
    coupling = [
        {
            "type": "variable_map",
            "from": "FuelModelLookup.sigma",
            "to": "RothermelFireSpread.sigma",
            "transform": "param_to_var",
        }
    ]
    f = _assembly(coupling)
    out = expand_coupling_imports(f)  # no options needed, never touches disk
    assert out == list(f.coupling)
    assert all(not isinstance(e, CouplingImport) for e in out)


def test_expand_supports_multiple_instantiation():
    f = _assembly(
        [
            {
                "type": "coupling_import",
                "ref": "lib.esm",
                "bind": {"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"},
            },
            {
                "type": "coupling_import",
                "ref": "lib.esm",
                "bind": {"Fuel": "RothermelFireSpread", "Spread": "FuelModelLookup"},
            },
        ]
    )
    expanded = expand_coupling_imports(f, load_ref=_load_ref)
    assert len(expanded) == 4
    assert (expanded[2].from_var, expanded[2].to_var) == (
        "RothermelFireSpread.sigma",
        "FuelModelLookup.sigma",
    )


# ---------------------------------------------------------------------------
# The §4.2 occurrence surface (operator_compose + event)
# ---------------------------------------------------------------------------


def test_rewrite_surface_operator_compose():
    edge = {
        "type": "operator_compose",
        "systems": ["A", "B"],
        "translate": {"A.u": "B.v", "A.w": {"var": "B.z", "factor": 2}},
    }
    bind = {"A": "Adv", "B": "React"}
    _rewrite_entry_in_place(
        edge, lambda r: _rewrite_scoped_ref(r, bind), lambda r: _rewrite_scoped_ref(r, bind)
    )
    assert edge["systems"] == ["Adv", "React"]
    assert edge["translate"] == {"Adv.u": "React.v", "Adv.w": {"var": "React.z", "factor": 2}}


def test_rewrite_surface_event_full():
    """The whole §4.2 event surface, in its esm 1.0.0 shape.

    An event affects UNKNOWNS only: the ``discrete_parameters`` list and the
    ``functional_affect`` block are gone, and a parameter that changes during a
    run declares its own ``update`` instead. So ``affects`` / ``affect_neg`` /
    ``conditions`` / ``trigger`` are the entire rewrite surface.
    """
    edge = {
        "type": "event",
        "conditions": [{"op": ">", "args": ["Sensor.temp", 500]}],
        "affects": [{"lhs": "Fire.burned", "rhs": {"op": "+", "args": ["Fire.burned", 1]}}],
        "affect_neg": [{"lhs": "Fire.burned", "rhs": "Sensor.temp"}],
        "trigger": {"type": "condition", "expression": {"op": "<", "args": ["Sensor.temp", "t"]}},
    }
    bind = {"Sensor": "TempProbe", "Fire": "Burn"}

    def rw(r):
        return _rewrite_scoped_ref(r, bind)

    _rewrite_entry_in_place(edge, rw, rw)
    assert edge["conditions"][0]["args"][0] == "TempProbe.temp"
    assert edge["affects"][0]["lhs"] == "Burn.burned"
    assert edge["affects"][0]["rhs"]["args"][0] == "Burn.burned"
    assert edge["affect_neg"][0]["lhs"] == "Burn.burned"
    assert edge["affect_neg"][0]["rhs"] == "TempProbe.temp"
    # bare "t" (no dot) is not a role and is left untouched
    assert edge["trigger"]["expression"]["args"] == ["TempProbe.temp", "t"]
    # The retired keys are not re-introduced by the rewrite.
    assert "functional_affect" not in edge
    assert "discrete_parameters" not in edge


def test_rewrite_surface_apply_expression_template_binding_values():
    # apply_expression_template `bindings` VALUES are free-variable targets.
    edge = {
        "type": "variable_map",
        "from": "Fuel.sigma",
        "to": "Spread.sigma",
        "transform": {
            "op": "apply_operator",
            "name": "scale",
            "args": [],
            "bindings": {"x": "Fuel.sigma", "y": 3},
        },
    }
    bind = {"Fuel": "FML", "Spread": "RFS"}

    def rw(r):
        return _rewrite_scoped_ref(r, bind)

    _rewrite_entry_in_place(edge, rw, rw)
    assert edge["from"] == "FML.sigma"
    assert edge["to"] == "RFS.sigma"
    assert edge["transform"]["bindings"] == {"x": "FML.sigma", "y": 3}


# ---------------------------------------------------------------------------
# flatten equivalence (esm-spec §10.10.3)
# ---------------------------------------------------------------------------


def test_import_and_inline_flatten_identically():
    imported = flatten(
        _assembly(_import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"})),
        load_ref=_load_ref,
    )
    inline = flatten(
        _assembly(
            [
                {
                    "type": "variable_map",
                    "from": "FuelModelLookup.sigma",
                    "to": "RothermelFireSpread.sigma",
                    "transform": "param_to_var",
                },
                {
                    "type": "variable_map",
                    "from": "FuelModelLookup.w_0",
                    "to": "RothermelFireSpread.w0",
                    "transform": "param_to_var",
                },
            ]
        )
    )
    assert imported == inline


# ---------------------------------------------------------------------------
# Diagnostics (esm-spec §10.11)
# ---------------------------------------------------------------------------


def test_diag_role_unbound():
    assert (
        _err_code(
            lambda: expand_coupling_imports(
                _assembly(_import_entry({"Fuel": "FuelModelLookup"})), load_ref=_load_ref
            )
        )
        == "coupling_import_role_unbound"
    )


def test_diag_unknown_role():
    assert (
        _err_code(
            lambda: expand_coupling_imports(
                _assembly(
                    _import_entry(
                        {
                            "Fuel": "FuelModelLookup",
                            "Spread": "RothermelFireSpread",
                            "Ghost": "FuelModelLookup",
                        }
                    )
                ),
                load_ref=_load_ref,
            )
        )
        == "coupling_import_unknown_role"
    )


def test_diag_bind_not_a_component():
    assert (
        _err_code(
            lambda: expand_coupling_imports(
                _assembly(_import_entry({"Fuel": "FuelModelLookup", "Spread": "DoesNotExist"})),
                load_ref=_load_ref,
            )
        )
        == "coupling_import_bind_not_a_component"
    )


def test_diag_not_library():
    assert (
        _err_code(
            lambda: expand_coupling_imports(
                _assembly(
                    _import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"})
                ),
                load_ref=lambda r, b: {"esm": "1.0.0", "metadata": {"name": "x"}, "models": {}},
            )
        )
        == "coupling_import_not_library"
    )


def test_diag_illegal_payload_declares_models():
    assert (
        _err_code(
            lambda: expand_coupling_imports(
                _assembly(
                    _import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"})
                ),
                load_ref=lambda r, b: {**LIB, "models": {}},
            )
        )
        == "coupling_library_illegal_payload"
    )


def test_diag_role_unused():
    assert (
        _err_code(
            lambda: expand_coupling_imports(
                _assembly(
                    _import_entry(
                        {
                            "Fuel": "FuelModelLookup",
                            "Spread": "RothermelFireSpread",
                            "Extra": "FuelModelLookup",
                        }
                    )
                ),
                load_ref=lambda r, b: {
                    **LIB,
                    "coupling_roles": {**LIB["coupling_roles"], "Extra": {}},
                },
            )
        )
        == "coupling_role_unused"
    )


def test_diag_edge_unknown_role():
    assert (
        _err_code(
            lambda: expand_coupling_imports(
                _assembly(
                    _import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"})
                ),
                load_ref=lambda r, b: {
                    **LIB,
                    "coupling": [
                        {
                            "type": "variable_map",
                            "from": "Ghost.sigma",
                            "to": "Spread.sigma",
                            "transform": "param_to_var",
                        }
                    ],
                },
            )
        )
        == "coupling_edge_unknown_role"
    )


def test_diag_nested_import():
    assert (
        _err_code(
            lambda: expand_coupling_imports(
                _assembly(
                    _import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"})
                ),
                load_ref=lambda r, b: {
                    **LIB,
                    "coupling": LIB["coupling"]
                    + [{"type": "coupling_import", "ref": "other.esm", "bind": {}}],
                },
            )
        )
        == "coupling_library_nested_import"
    )


def test_diag_unresolved_missing_file():
    # The default disk loader reports a missing ref as coupling_import_unresolved.
    f = _assembly(
        _import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"}, ref="nope.esm")
    )
    assert (
        _err_code(lambda: expand_coupling_imports(f, base_path="/nonexistent-dir"))
        == "coupling_import_unresolved"
    )


def test_diag_unresolved_loader_raises():
    def boom(ref, base):
        raise RuntimeError("kaboom")

    f = _assembly(_import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"}))
    assert (
        _err_code(lambda: expand_coupling_imports(f, load_ref=boom)) == "coupling_import_unresolved"
    )


# ---------------------------------------------------------------------------
# Cross-mechanism gates (loaded from disk via load())
# ---------------------------------------------------------------------------


def _write(dir_, name, doc):
    path = os.path.join(dir_, name)
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(doc, fh)
    return path


# A parameter-only model passes structural validation (no state var needs an
# equation), so ref/import resolution — where the gates live — is reached.
def _param_model(**extra):
    return {"variables": {"x": {"type": "parameter", "default": 0}}, "equations": [], **extra}


def test_subsystem_ref_to_coupling_library_is_rejected(tmp_path):
    _write(str(tmp_path), "couplib.esm", LIB)
    assembly = {
        "esm": "1.0.0",
        "metadata": {"name": "a"},
        "models": {"M": _param_model(subsystems={"Sub": {"ref": "couplib.esm"}})},
    }
    path = _write(str(tmp_path), "assembly.esm", assembly)
    assert _err_code(lambda: load_path(path)) == "subsystem_ref_is_coupling_library"


def test_template_import_of_coupling_library_is_rejected(tmp_path):
    _write(str(tmp_path), "couplib.esm", LIB)
    # A component-level expression_template_imports edge is resolved at load; the
    # gate fires when its target turns out to be a coupling-library file.
    assembly = {
        "esm": "1.0.0",
        "metadata": {"name": "a"},
        "models": {"M": _param_model(expression_template_imports=[{"ref": "couplib.esm"}])},
    }
    path = _write(str(tmp_path), "assembly.esm", assembly)
    assert _err_code(lambda: load_path(path)) == "operator_import_is_coupling_library"


# ---------------------------------------------------------------------------
# ref resolution base (esm-spec §10.10 -> §4.7)
# ---------------------------------------------------------------------------

_CORPUS = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "tests", "coupling_libraries"
)

_CORPUS_CASES = json.loads((Path(_CORPUS) / "expected_errors.json").read_text())


def test_coupling_library_manifest_covers_the_directory():
    passed, failed = _CORPUS_CASES["pass"], _CORPUS_CASES["fail"]
    assert not (passed.keys() & failed.keys())
    assert {path.name for path in Path(_CORPUS).glob("*.esm")} == passed.keys() | failed.keys()


@pytest.mark.parametrize("name,case", _CORPUS_CASES["pass"].items(), ids=_CORPUS_CASES["pass"])
def test_coupling_library_manifest_pass(name, case):
    file = load_path(Path(_CORPUS) / name)
    driver = case["driver"]
    if driver == "load":
        return
    if driver == "validate":
        result = validate(file)
        assert result.is_valid, result.structural_errors
    elif driver == "flatten":
        flatten(file)
    elif driver == "expand":
        expand_coupling_imports(file)
    else:
        pytest.fail(f"unknown pass driver {driver}")


@pytest.mark.parametrize("name,case", _CORPUS_CASES["fail"].items(), ids=_CORPUS_CASES["fail"])
def test_coupling_library_manifest_fail(name, case):
    path = Path(_CORPUS) / name
    driver, code = case["driver"], case["code"]
    if driver == "validateSchema":
        result = validate_text(path.read_text())
        assert code in {e.code for e in result.schema_errors}
    elif driver in ("load", "resolveSubsystemRefs"):
        assert _err_code(lambda: load_path(path)) == code
    elif driver in ("flatten", "flatten+validate"):
        if case["site"] == "library":
            harness = json.loads((Path(_CORPUS) / "assembly_import.esm").read_text())
            harness["coupling"][0]["ref"] = "./" + name
            file = load_document(harness, base_path=_CORPUS)
        else:
            file = load_path(path)
        if endpoint := case.get("unresolved_endpoint"):
            with pytest.raises(VariableMapUnresolvedEndpointError, match=re.escape(endpoint)):
                flatten(file)
        else:
            assert _err_code(lambda: flatten(file)) == code
        if driver == "flatten+validate":
            errors = validate_text(path.read_text(), base_path=_CORPUS).structural_errors
            assert code in {e.code for e in errors}
    else:
        pytest.fail(f"unknown fail driver {driver}")


def test_relative_import_resolves_against_importing_document(monkeypatch, tmp_path):
    """A relative ``coupling_import`` ``ref`` names a file relative to the
    importing document (§4.7), so ``flatten`` with its default ``base_path``
    must find ``./rothermel_fuel.esm`` beside ``assembly_import.esm`` even from a
    working directory that holds no such file. Before the fix the import resolved
    against the working directory and raised ``coupling_import_unresolved``."""
    monkeypatch.chdir(tmp_path)
    assert not os.path.exists("rothermel_fuel.esm")
    imported = flatten(load_path(os.path.join(_CORPUS, "assembly_import.esm")))
    inline = flatten(load_path(os.path.join(_CORPUS, "assembly_inline.esm")))
    assert imported == inline


def test_bare_translate_endpoints_are_not_role_sites():
    """esm-spec §10.10.2 (formal question Q-147): only the top-level segment of
    a SCOPED translate key or value is a role site. A bare endpoint (``"O3"``)
    and the placeholder ``_var`` are neither checked against the roles nor
    substituted, so the import flattens like its hand-substituted form. The two
    differ only in ``metadata.coupling_rules``, which records each edge as
    written (bare in the library, scoped inline)."""
    imported = flatten(load_path(os.path.join(_CORPUS, "assembly_bare_translate.esm")))
    inline = flatten(load_path(os.path.join(_CORPUS, "assembly_bare_translate_inline.esm")))
    imported.metadata.coupling_rules = inline.metadata.coupling_rules = []
    assert imported == inline


def test_bare_translate_endpoint_is_not_a_role_use():
    """A bare translate endpoint that happens to spell a role name does not
    count as a use of that role, so the role is still reported unused."""
    lib = {
        "esm": "2.6.0",
        "metadata": {"name": "L"},
        "coupling_roles": {"Gas": {}, "Sink": {}, "O3": {}},
        "coupling": [
            {"type": "operator_compose", "systems": ["Gas", "Sink"], "translate": {"O3": "_var"}}
        ],
    }
    harness = json.loads((Path(_CORPUS) / "assembly_import.esm").read_text())
    harness["coupling"][0]["ref"] = "./lib.esm"
    file = load_document(harness, base_path=_CORPUS)
    assert (
        _err_code(lambda: flatten(file, load_ref=lambda ref, base: lib)) == "coupling_role_unused"
    )


def test_loaded_base_wins_and_ref_round_trips_verbatim():
    """The document's own base wins over an unrelated ``base_path``, and the
    authored ``ref`` round-trips verbatim (§10.10.3): the base is recorded beside
    the document, never written into the entry."""
    from earthsci_ast import to_json

    esm = load_path(os.path.join(_CORPUS, "assembly_import.esm"))
    flatten(esm, base_path=os.path.join("does", "not", "exist"))
    (imp,) = [c for c in esm.coupling if isinstance(c, CouplingImport)]
    assert imp.ref == "./rothermel_fuel.esm"
    assert '"./rothermel_fuel.esm"' in to_json(esm)
    assert "coupling_import_base" not in to_json(esm)


def test_in_memory_document_keeps_the_callers_base(monkeypatch, tmp_path):
    """A document with no location of its own — built in memory, or parsed from
    text with no base — leaves ``flatten``'s ``base_path`` in charge, and one
    given an explicit base anchors on it. All five bindings agree on this, so a
    caller's base is never silently replaced by the working directory."""
    text = open(os.path.join(_CORPUS, "assembly_import.esm")).read()
    doc = json.loads(text)
    monkeypatch.chdir(tmp_path)
    assert not os.path.exists("rothermel_fuel.esm")
    # No base of its own -> the caller's base_path resolves the import.
    assert flatten(load_string(text), base_path=_CORPUS) is not None
    assert flatten(load_document(doc), base_path=_CORPUS) is not None
    # An explicit base of its own -> it wins, with no base_path at all.
    assert flatten(load_string(text, base_path=_CORPUS)) is not None
    assert flatten(load_document(doc, base_path=_CORPUS)) is not None


def test_validate_reports_a_mis_bound_import_on_the_source_document():
    """A structurally complete ``bind`` that points a role at a component lacking
    a referenced variable is reported by ``validate`` on the SOURCE document, not
    only at flatten, and the finding is re-pointed at the import entry and names
    the import, role and component (esm-spec §10.10.3)."""
    from earthsci_ast import validate

    esm = load_path(os.path.join(_CORPUS, "import_misbind_downstream.esm"))
    result = validate(esm)
    attributed = [
        e
        for e in result.structural_errors
        if e.code == "unresolved_scoped_ref" and "coupling_import" in (e.details or {})
    ]
    assert attributed, f"no import-attributed finding in {result.structural_errors}"
    (found,) = attributed
    assert found.path == "/coupling/0"
    assert found.details["bound_component"] == "RothermelNoW0"
    assert found.details["role"] == "Spread"
    assert found.details["reference"].endswith(".w0")
    assert not result.is_valid

    # A document with no recorded base does no file I/O, so it reports nothing
    # about the import rather than resolving the ref against the working dir.
    text = open(os.path.join(_CORPUS, "import_misbind_downstream.esm")).read()
    no_base = validate(load_string(text))
    assert not [e for e in no_base.structural_errors if "coupling_import" in (e.details or {})]


def test_coupling_library_refs_resolve_against_roles_not_systems():
    """A coupling library's edges name ROLES, not systems.

    The library holds no models by definition (esm-spec §10.9), so resolving its
    refs against the symbol tables rejected every well-formed library — including
    EarthSciModels' own fastjx_superfast.esm and wildlandfire_behavior.esm. §10.9
    replaces that resolution with a check against `coupling_roles` at every
    §10.10.2 occurrence site, so an undeclared role is still rejected and
    `validate()` reports it as `coupling_edge_unknown_role`.
    """
    from earthsci_ast import validate

    lib = {
        "esm": "1.1.0",
        "metadata": {"name": "RoleScopedLib"},
        "coupling_roles": {
            "Source": {"description": "provides x"},
            "Sink": {"description": "consumes x"},
        },
        "coupling": [
            {
                "type": "variable_map",
                "from": "Source.x",
                "to": "Sink.x",
                "transform": "param_to_var",
            },
            {
                "type": "operator_compose",
                "systems": ["Source", "Sink"],
                "translate": {"Source.x": "Sink.x"},
                "require_match": False,
            },
        ],
    }
    # A well-formed library must load AND validate clean: the content-presence
    # check admits it on the same grounds as a template library.
    assert validate(load_string(json.dumps(lib))).structural_errors == []

    def _reject(mutate) -> str:
        bad = json.loads(json.dumps(lib))
        mutate(bad)
        try:
            load_string(json.dumps(bad))
        except Exception as exc:  # noqa: BLE001 - the binding's own error type
            return str(exc)
        raise AssertionError("a ref naming an undeclared role must be rejected")

    def _set_to(d):
        d["coupling"][0]["to"] = "Snik.x"

    message = _reject(_set_to)
    assert "coupling[0]" in message
    assert "'Snik'" in message

    # A site an endpoint-only check cannot see: `operator_compose.systems[]`.
    def _set_systems(d):
        d["coupling"][1]["systems"] = ["Ghost", "Sink"]

    message = _reject(_set_systems)
    assert "coupling[1]" in message
    assert "'Ghost'" in message


def test_root_library_refuses_unused_role():
    import pytest

    from earthsci_ast.structural_checks import StructuralValidationError

    with pytest.raises(StructuralValidationError) as error:
        load_path(os.path.join(_CORPUS, "lib_unused_role.esm"))
    assert [(r["code"], r["path"]) for r in error.value.records] == [
        ("coupling_role_unused", "/coupling_roles/Extra")
    ]


def test_root_library_refuses_component_payload():
    assert (
        _err_code(lambda: load_path(os.path.join(_CORPUS, "lib_declares_models.esm")))
        == "coupling_library_illegal_payload"
    )


def test_coupling_library_corpus_validates_standalone():
    """The shared corpus pins the standalone verdict, not just an in-memory doc.

    esm-spec §10.9 REPLACES §4.6 system resolution for a library validated on its
    own rather than dropping it, so `rothermel_fuel.esm` must be clean and
    `lib_unknown_role_edge.esm` must name its undeclared role.
    """
    from earthsci_ast import validate

    good = open(os.path.join(_CORPUS, "rothermel_fuel.esm")).read()
    assert validate(load_string(good)).structural_errors == []

    bad = open(os.path.join(_CORPUS, "lib_unknown_role_edge.esm")).read()
    try:
        load_string(bad)
    except Exception as exc:  # noqa: BLE001 - the binding's own error type
        assert "'Ghost'" in str(exc)
        assert "not a declared role" in str(exc)
    else:
        raise AssertionError("lib_unknown_role_edge.esm must be rejected standalone")


def test_validate_reports_dangling_imported_translate_at_the_import():
    esm = load_path(os.path.join(_CORPUS, "import_misbind_translate.esm"))
    result = validate(esm)
    (error,) = [
        e
        for e in result.structural_errors
        if e.code == "unresolved_scoped_ref" and (e.details or {}).get("location") == "translate"
    ]
    assert not result.is_valid
    assert error.path == "/coupling/0"
    assert error.details["reference"] == "Dep.ozone"
    assert error.details["role"] == "Sink"


def test_validate_sorts_only_the_roles_used_in_import_diagnostics(monkeypatch, tmp_path):
    from earthsci_ast import validation

    forcing_roles = ["Forcing3", "Forcing1", "Forcing2"]
    bind = {
        "Source": "Chem",
        "Sink": "Dep",
        "Alias": "Dep",
        **dict.fromkeys(forcing_roles, "Shared"),
    }
    library = {
        "esm": "2.6.0",
        "metadata": {"name": "Forcing"},
        "coupling_roles": {role: {} for role in bind},
        "coupling": [
            {
                "type": "operator_compose",
                "systems": ["Source", "Sink"],
                "translate": {"Source.O3": "Sink.ozone", "Source.NO2": "Sink.no2"},
            },
            *[{"type": "operator_compose", "systems": [role, "Alias"]} for role in forcing_roles],
        ],
    }
    _write(tmp_path, "forcing.esm", library)
    assembly = json.loads((Path(_CORPUS) / "import_misbind_translate.esm").read_text())
    assembly["models"]["Shared"] = _param_model()
    assembly["coupling"][0].update(ref="./forcing.esm", bind=bind)
    esm = load_document(assembly, base_path=str(tmp_path))

    sorted_groups = []

    def record_sort(values):
        values = list(values)
        # Validation also sorts declaration names. Track only sorts of import roles.
        if any(value in bind for value in values):
            sorted_groups.append(set(values))
        return sorted(values)

    monkeypatch.setattr(validation, "sorted", record_sort, raising=False)
    findings = [e for e in validate(esm).structural_errors if (e.details or {}).get("role")]
    assert [(e.details["reference"], e.details["role"]) for e in findings] == [
        ("Dep.ozone", "Alias, Sink"),
        ("Dep.no2", "Alias, Sink"),
    ]
    assert sorted_groups == [{"Alias", "Sink"}]


def test_missing_translate_endpoints_deduplicate_without_pairwise_comparisons():
    from earthsci_ast.flatten import unresolved_translate_endpoints

    comparisons = 0

    class Endpoint(str):
        __hash__ = str.__hash__

        def __eq__(self, other):
            nonlocal comparisons
            comparisons += 1
            return super().__eq__(other)

    missing = [Endpoint(f"B.cell{i}") for i in range(128)]
    values = [*missing, Endpoint("B.cell0")]
    translate = {f"cell{i}": endpoint for i, endpoint in enumerate(values)}
    declared = {f"A.{cell}" for cell in translate}

    assert unresolved_translate_endpoints(["A", "B"], translate, declared) == missing
    assert comparisons <= 2 * len(values)


def test_imported_transforms_share_shape_lookup():
    from unittest.mock import patch

    from earthsci_ast import coupling_imports

    f = _assembly(_import_entry({"Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread"}))
    edges = [{**e, "transform": {"op": "+", "args": [e["from"]]}} for e in LIB["coupling"]]
    with patch.object(
        coupling_imports, "_declared_shapes", wraps=coupling_imports._declared_shapes
    ) as lookup:
        expanded = expand_coupling_imports(f, load_ref=lambda *_: {**LIB, "coupling": edges})
    assert len(expanded) == 2
    lookup.assert_called_once_with(f)
