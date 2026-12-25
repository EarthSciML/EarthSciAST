"""esm-spec §4.7 "Working precision crosses a mount" (CONFORMANCE_SPEC
§5.18.2b): a mounted document's ``domain.element_type`` does not merge, so the
mount edge writes it onto the variables of the component it splices in whenever
it differs from the mounting document's effective precision.

The fixtures are shared with the other four bindings
(``tests/conformance/mount_element_type/``). This binding asserts the loader
contract (``loads``, ``load_errors``), and under ``compiler="jax"`` what the
documents evaluate to (``values``, ``build_errors``).
"""

from __future__ import annotations

import json

import numpy as np
import pytest
from conftest import CONFORMANCE_DIR

from earthsci_ast import esm_problem, precision_source, solve
from earthsci_ast.parse import load_path, load_string
from earthsci_ast.precision import PrecisionError
from earthsci_ast.serialize import to_json

FIXTURES = CONFORMANCE_DIR / "mount_element_type"
EXPECTED = json.loads((FIXTURES / "expected.json").read_text())


def _carried(doc: dict) -> dict:
    """Every variable (subsystems as ``Model.Sub.var``) -> its emitted
    ``element_type``, or ``None``."""
    out: dict = {}

    def walk(prefix: str, system: dict) -> None:
        for name, decl in (system.get("variables") or {}).items():
            out[f"{prefix}.{name}"] = decl.get("element_type")
        for key, sub in (system.get("subsystems") or {}).items():
            walk(f"{prefix}.{key}", sub)

    for name, model in (doc.get("models") or {}).items():
        walk(name, model)
    return out


def _emitted(esm_file) -> dict:
    return json.loads(to_json(esm_file))


@pytest.mark.parametrize("fixture", sorted(EXPECTED["loads"]))
def test_a_mount_writes_exactly_the_leafs_differing_precision(fixture):
    want = EXPECTED["loads"][fixture]
    doc = _emitted(load_path(str(FIXTURES / fixture)))
    assert (doc.get("domain") or {}).get("element_type") == want["domain_element_type"]
    assert _carried(doc) == want["element_types"]


@pytest.mark.parametrize("fixture", sorted(EXPECTED["loads"]))
def test_the_written_fields_round_trip(fixture):
    once = _emitted(load_path(str(FIXTURES / fixture)))
    twice = _emitted(load_string(json.dumps(once)))
    assert _carried(twice) == _carried(once)


def _expected_load_error(want: dict, binding: str):
    """The code ``binding`` must refuse a fixture with, or ``None`` when it must
    only refuse (``load_errors`` maps a fixture to ``{code: [bindings]}``)."""
    return next((code for code, bindings in want.items() if binding in bindings), None)


@pytest.mark.parametrize("fixture", sorted(EXPECTED["load_errors"]))
def test_a_reaction_system_cannot_carry_a_mounted_precision(fixture):
    code = _expected_load_error(EXPECTED["load_errors"][fixture], "python")
    with pytest.raises(Exception) as info:
        load_path(str(FIXTURES / fixture))
    if code is not None:
        assert getattr(info.value, "code", None) == code, info.value


@pytest.mark.parametrize("fixture", sorted(EXPECTED["precision_sources"]))
def test_precision_sources_match_the_version_gate(fixture):
    """``precision_sources``: the accessor (esm-spec §11.3.3) on the loaded
    document and on its emit-then-reload; ``""`` is the document default."""
    file = load_path(str(FIXTURES / fixture))
    for doc in (file, load_string(to_json(file))):
        for key, want in EXPECTED["precision_sources"][fixture].items():
            if key:
                model, var = key.split(".", 1)
                got = precision_source(doc, doc.models[model].variables[var])
            else:
                got = precision_source(doc)
            assert got == want, (fixture, key)


@pytest.mark.parametrize("fixture", sorted(EXPECTED["load_error_contains"]))
def test_an_uncarried_refusal_names_the_fix(fixture):
    with pytest.raises(Exception) as info:
        load_path(str(FIXTURES / fixture))
    message = str(info.value)
    for want in EXPECTED["load_error_contains"][fixture]:
        assert want in message, message
    assert "evaluates in unspecified" not in message


def _problem(fixture: str, compiler: str = "jax"):
    return esm_problem(str(FIXTURES / fixture), (0.0, 1.0), compiler=compiler)


@pytest.mark.parametrize("fixture", sorted(EXPECTED["values"]))
def test_a_mounted_component_is_evaluated_in_its_precision(jax, fixture):
    """Compared exactly: each value is one correctly rounded operation after
    another, and a tolerance would not see the difference between the precisions."""
    assert "python" in EXPECTED["evaluated_by"]
    solution = solve(_problem(fixture))
    found = {name: np.ravel(solution[name])[-1] for name in EXPECTED["values"][fixture]}
    assert found == EXPECTED["values"][fixture]


@pytest.mark.parametrize("fixture", sorted(EXPECTED["build_errors"]))
def test_a_mount_that_mixes_precisions_is_refused(jax, fixture):
    with pytest.raises(PrecisionError) as error:
        _problem(fixture)
    assert error.value.code == EXPECTED["build_errors"][fixture]


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_compilers_without_binary32_refuse_a_mounted_component(compiler):
    with pytest.raises(PrecisionError) as error:
        _problem("toplevel.esm", compiler)
    assert error.value.code == "float32_unsupported"
