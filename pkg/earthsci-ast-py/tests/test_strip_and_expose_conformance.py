"""Strip and expose (issue #543, CONFORMANCE_SPEC §5.57), driven by the shared
manifest at ``tests/conformance/strip_and_expose/``.

Python implements ``strip`` and ``stripped`` under every compiler that takes
``strip``, and ``compile_kernels`` under ``jax``. Under ``native`` it refuses
``compile_kernels`` with ``compiler_unavailable`` (API_SPEC §5.8).
"""

from __future__ import annotations

import json

import numpy as np
import pytest
from conftest import CONFORMANCE_DIR

import earthsci_ast as esa
from earthsci_ast import compile_kernels, is_stripped, stripped
from earthsci_ast.compiler import CompilerUnavailableError
from earthsci_ast.problem import EnsembleProblem, esm_problem, init, remake, solve
from earthsci_ast.strip import StrippedProblemNotSolvableError, canonical_json_value

CATEGORY_DIR = CONFORMANCE_DIR / "strip_and_expose"
MANIFEST = json.loads((CATEGORY_DIR / "manifest.json").read_text())


def _path(rel: str) -> str:
    return str(CATEGORY_DIR / rel)


@pytest.fixture(params=["native", "jax"])
def compiler(request):
    if request.param == "jax":
        request.getfixturevalue("jax")
    return request.param


@pytest.mark.parametrize("case", MANIFEST["per_class"], ids=lambda c: c["id"])
def test_per_class_strip(case, compiler):
    if case["builds_with"] is not None:
        esm_problem(_path(case["path"]), (0.0, 1.0), strip=case["builds_with"], compiler=compiler)
    for classes in case["refuses_with"]:
        with pytest.raises(Exception) as info:
            esm_problem(_path(case["path"]), (0.0, 1.0), strip=classes, compiler=compiler)
        code = case.get("refusal_code")
        if code is not None:
            assert code in str(info.value) or getattr(info.value, "code", None) == code, (
                f"{case['id']} with {classes}: {info.value}"
            )


@pytest.mark.parametrize("case", MANIFEST["stripped_goldens"], ids=lambda c: c["id"])
def test_stripped_object_matches_the_golden(case, compiler):
    prob = esm_problem(
        _path(case["path"]),
        tuple(case.get("tspan", (0.0, 1.0))),
        p=case.get("p") or None,
        strip=case["strip"],
        compiler=compiler,
    )
    want = (CATEGORY_DIR / case["golden"]).read_text()
    assert stripped(prob).canonical_json() == want


@pytest.mark.parametrize("case", MANIFEST["not_solvable"], ids=lambda c: c["id"])
def test_a_stripped_problem_is_not_solvable(case, compiler):
    prob = esm_problem(
        _path(case["path"]), tuple(case["tspan"]), strip=case["strip"], compiler=compiler
    )
    if case["expect"] == "solves":
        assert not is_stripped(prob)
        solve(prob)
        return
    assert is_stripped(prob)
    for call in (solve, init):
        with pytest.raises(StrippedProblemNotSolvableError) as info:
            call(prob)
        assert info.value.code == case["expect"]


def test_a_remade_stripped_problem_is_still_not_solvable():
    case = next(c for c in MANIFEST["not_solvable"] if c["id"] == "stripped_discrete_event")
    prob = esm_problem(_path(case["path"]), tuple(case["tspan"]), strip=case["strip"])
    remade = remake(prob, tspan=(0.0, 2.0))
    assert is_stripped(remade)
    assert stripped(remade).canonical_json() == stripped(prob).canonical_json()
    for call in (solve, init):
        with pytest.raises(StrippedProblemNotSolvableError):
            call(remade)
    ens = EnsembleProblem(prob, lambda p, i: remake(p, tspan=(0.0, 1.0 + i)))
    with pytest.raises(StrippedProblemNotSolvableError):
        solve(ens, trajectories=2)


def test_z_layout_follows_the_callers_metaparameters():
    prob = esm_problem(
        _path("fixtures/z0_warm_start.esm"),
        (0.5, 1.0),
        metaparameters={"NC": 4},
        strip=["algebraic"],
    )
    s = stripped(prob)
    assert s.z_layout["W.v"] == {"base": 2, "shape": [4]}
    assert s.z0 == [2.5] + [1.5] * 4


def test_compile_kernels_is_unavailable():
    case = MANIFEST["kernels"][0]
    prob = esm_problem(_path(case["path"]), (0.0, 1.0), strip=case["strip"])
    with pytest.raises(CompilerUnavailableError):
        compile_kernels(prob, case["specs"])


# --------------------------------------------------------------------------- #
# Kernels
# --------------------------------------------------------------------------- #

TOLERANCES = {
    name: (kind["rtol"], kind["atol"])
    for name, kind in MANIFEST["tolerance_classes"].items()
    if name != "note"
}


def _packed(blocks, values):
    """The vector that holds ``values``, by variable, which name every block."""
    assert set(values) == {block.name for block in blocks}
    return np.concatenate([np.zeros(0), *(np.ravel(values[block.name]) for block in blocks)])


def _assert_close(found, expected, tolerance_class="algebraic"):
    """Element by element, as the manifest has its tolerance."""
    rtol, atol = TOLERANCES[tolerance_class]
    want = np.ravel(expected).astype(float)
    assert found.shape == want.shape
    assert (np.abs(found - want) <= atol + rtol * np.abs(want)).all(), (found, want)


@pytest.mark.parametrize("case", MANIFEST["kernels"], ids=lambda c: c["id"])
def test_a_kernel_gives_the_analytic_values(jax, case):
    prob = esm_problem(_path(case["path"]), (0.0, 1.0), strip=case["strip"], compiler="jax")
    ks = compile_kernels(prob, case["specs"])
    assert list(ks) == [spec["name"] for spec in case["specs"]]
    layout = {b.name: {"base": b.offset + 1, "shape": list(b.shape)} for b in ks.z_layout}
    assert layout == case.get("z_layout", {})
    p, forcing = esa.parameter_vector(ks, {}), esa.default_forcing_set(ks)
    for probe in case["probes"]:
        kernel = ks[probe["kernel"]]
        u, z = _packed(ks.state_layout, probe["u"]), _packed(ks.z_layout, probe["z"])
        out = kernel(u, z, p, probe["t"], probe["dt"], forcing)
        blocks = esa.kernel_layout(kernel)
        assert out.size == sum(int(np.prod(block.shape)) for block in blocks)
        found = {
            block.label: out[block.offset : block.offset + int(np.prod(block.shape))]
            for block in blocks
        }
        for label, expected in probe["expected"].items():
            # `u` and `du` are the whole output.
            _assert_close(found.get(label, out), expected, case["tolerance_class"])


def _without_events(node):
    """The document without its events, at any depth."""
    if isinstance(node, list):
        return [_without_events(value) for value in node]
    if not isinstance(node, dict):
        return node
    kept = {
        key: _without_events(value)
        for key, value in node.items()
        if key not in ("continuous_events", "discrete_events")
    }
    if isinstance(kept.get("coupling"), list):
        kept["coupling"] = [entry for entry in kept["coupling"] if entry.get("type") != "event"]
    return kept


@pytest.mark.parametrize("case", MANIFEST["remaining_rhs"], ids=lambda c: c["id"])
def test_what_remains_is_the_document_without_its_events(jax, case):
    path = CATEGORY_DIR / case["path"]
    prob = esm_problem(str(path), (0.0, 1.0), strip=case["strip"], compiler="jax")
    control = esa.rhs_program(
        esm_problem(
            _without_events(json.loads(path.read_text())),
            (0.0, 1.0),
            compiler="jax",
            base_path=str(path.parent),
        )
    )
    ks = compile_kernels(prob, [{"name": "rhs"}])
    assert ks.state_layout == control.state_layout
    p, forcing = esa.parameter_vector(ks), esa.default_forcing_set(ks)
    nothing = np.zeros(0)
    for probe in case["probes"]:
        if probe["u"] is None:
            u = ks.rhs.from_problem_state(esa.initial_state(prob))
        else:
            u = _packed(ks.state_layout, probe["u"])
        t = probe["t"]
        expected = control(u, nothing, p, t, esa.default_forcing_set(control))
        _assert_close(ks["rhs"](u, nothing, p, t, 0.0, forcing), expected)
        _assert_close(ks.rhs(u, nothing, p, t, forcing), expected)


@pytest.mark.parametrize("case", MANIFEST["refusals"], ids=lambda c: c["id"])
def test_a_spec_that_does_not_resolve_is_refused(jax, case):
    prob = esm_problem(_path(case["path"]), (0.0, 1.0), strip=case["strip"], compiler="jax")
    with pytest.raises(esa.SimulationError) as info:
        compile_kernels(prob, case["specs"])
    assert info.value.code == case["expect_error"]["code"]
    for name in case["expect_error"]["mentions"]:
        assert name in str(info.value)


def test_canonical_numbers_are_julia_style():
    assert canonical_json_value([1.0e-9, 1.5e-5, 0.000123456, 999999.5, 1.0e6, 2.0, -0.25]) == (
        "[1.0e-9,1.5e-5,0.000123456,999999.5,1000000,2,-0.25]"
    )
    assert canonical_json_value(1.0000005e6) == "1.0000005e6"
    assert canonical_json_value({"b": 1, "a": None}) == '{"a":null,"b":1}'


def test_an_unknown_class_is_refused():
    case = MANIFEST["kernels"][0]
    with pytest.raises(ValueError):
        esm_problem(_path(case["path"]), (0.0, 1.0), strip=["wiener"])
