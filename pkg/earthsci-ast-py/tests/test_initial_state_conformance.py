"""The state a Problem integrates from (API_SPEC §5.8, CONFORMANCE_SPEC §5.53).

``initial_state`` is an entry point of the ``jax`` compiler. The values are those
of the shared suite, at the suite's own tolerance: they are a few operations on
the numbers of the document.
"""

from __future__ import annotations

import json
from pathlib import Path

import numpy as np
import pytest

import earthsci_ast as esa

CONFORMANCE = Path(__file__).resolve().parents[3] / "tests" / "conformance"
MANIFEST = json.loads((CONFORMANCE / "initial_state" / "manifest.json").read_text())
CASES = [pytest.param(case, id=case["id"]) for case in MANIFEST["cases"]]


def _problem(case: dict, tspan=(0.0, 1.0), compiler: str = "jax"):
    return esa.esm_problem(
        str(CONFORMANCE / case["fixture"]),
        tspan,
        p=case.get("p") or {},
        u0=case.get("u0") or {},
        compiler=compiler,
    )


@pytest.mark.parametrize("case", CASES)
def test_state_is_that_of_the_manifest(jax, case):
    prob = _problem(case)
    names = prob.build.elem_names
    assert sorted(names) == sorted(case["expected"])
    np.testing.assert_allclose(
        esa.initial_state(prob),
        [case["expected"][name] for name in names],
        **MANIFEST["tolerances"],
    )


@pytest.mark.parametrize("case", CASES)
def test_state_is_where_a_run_starts(jax, case):
    pytest.importorskip("scipy")
    prob = _problem(case)
    start = esa.initial_state(prob)
    np.testing.assert_array_equal(start, esa.init(prob).u)
    # The caller may write into what it was given.
    held = start.copy()
    start[:] = np.nan
    np.testing.assert_array_equal(esa.initial_state(prob), held)


def test_state_goes_into_a_program(jax):
    prob = _problem(MANIFEST["cases"][0])
    program = esa.rhs_program(prob)
    u = program.from_problem_state(esa.initial_state(prob))
    assert u.shape == (program.n_states,)


# --------------------------------------------------------------------------- #
# What an initial condition may read
# --------------------------------------------------------------------------- #


def _document(variables: dict, equations: list, **rest) -> dict:
    model = {"variables": variables, "equations": equations}
    return {"esm": "2.0.0", "metadata": {"name": "Start"}, "models": {"M": model}, **rest}


def _grows(name: str) -> dict:
    return {"lhs": {"op": "D", "args": [name], "wrt": "t"}, "rhs": 1.0}


def _starts(name: str, value) -> dict:
    return {"lhs": {"op": "ic", "args": [name]}, "rhs": value}


def test_initial_condition_reads_parameters_and_data(jax):
    """``u`` starts at ``k`` times a field that the caller supplies."""
    over_x = {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}}}
    product = {"op": "*", "args": ["k", {"op": "index", "args": ["c", "i"]}]}
    derivative = {"op": "D", "args": [{"op": "index", "args": ["u", "i"]}], "wrt": "t"}
    document = _document(
        {
            "k": {"type": "parameter", "default": 2.0},
            "c": {"type": "parameter", "shape": ["x"], "default": 1.0},
            "u": {"type": "unknown", "shape": ["x"]},
        },
        [
            {"lhs": {**over_x, "expr": derivative}, "rhs": {**over_x, "expr": 1.0}},
            _starts("u", {**over_x, "expr": product}),
        ],
        index_sets={"x": {"kind": "interval", "size": 3}},
    )
    prob = esa.esm_problem(document, (0.0, 1.0), compiler="jax")
    np.testing.assert_array_equal(esa.initial_state(prob), [2.0, 2.0, 2.0])
    data = {"M.c": np.array([1.0, 5.0, 7.0])}
    prob = esa.esm_problem(document, (0.0, 1.0), p={"M.k": 3.0}, const_arrays=data, compiler="jax")
    np.testing.assert_array_equal(esa.initial_state(prob), [3.0, 15.0, 21.0])


def test_initial_condition_reads_where_another_state_starts(jax):
    twice = {"op": "*", "args": [2.0, {"op": "ic", "args": ["u"]}]}
    variables = {"u": {"type": "unknown", "default": 4.0}, "w": {"type": "unknown"}}
    document = _document(variables, [_grows("u"), _grows("w"), _starts("w", twice)])
    for given, expected in (({}, [4.0, 8.0]), ({"M.u": 1.5}, [1.5, 3.0])):
        prob = esa.esm_problem(document, (0.0, 1.0), u0=given, compiler="jax")
        found = dict(zip(prob.build.elem_names, esa.initial_state(prob)))
        assert [found["M.u"], found["M.w"]] == expected


# --------------------------------------------------------------------------- #
# Refusals
# --------------------------------------------------------------------------- #


def test_problem_without_a_state_has_no_initial_state(jax):
    variables = {"k": {"type": "parameter", "default": 3.0}, "y": {"type": "unknown"}}
    document = _document(variables, [{"lhs": "y", "rhs": {"op": "*", "args": [2, "k"]}}])
    prob = esa.esm_problem(document, (0.0, 1.0), compiler="jax")
    with pytest.raises(esa.SimulationError, match="no state"):
        esa.initial_state(prob)


def test_state_without_a_starting_value_is_refused(jax):
    document = _document({"u": {"type": "unknown"}}, [_grows("u")])
    with pytest.raises(esa.SimulationError, match="no starting value for .*'M.u'"):
        esa.esm_problem(document, (0.0, 1.0), compiler="jax")


def test_initial_condition_that_reads_a_state_is_refused(jax):
    variables = {"u": {"type": "unknown", "default": 4.0}, "w": {"type": "unknown"}}
    document = _document(variables, [_grows("u"), _grows("w"), _starts("w", "u")])
    with pytest.raises(esa.SimulationError) as info:
        esa.esm_problem(document, (0.0, 1.0), compiler="jax")
    assert info.value.code == "ic_reads_state"


def test_binary32_state_starts_from_its_rounded_value(jax):
    variables = {"u": {"type": "unknown", "default": 0.1, "element_type": "Float32"}}
    document = _document(variables, [_grows("u")])
    prob = esa.esm_problem(document, (0.0, 1.0), compiler="jax")
    # One rounding of a literal, so the value is exact.
    assert esa.initial_state(prob).tolist() == [float(np.float32(0.1))]


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_another_compiler_refuses_a_binary32_state(compiler):
    """These compute in binary64 only, so they have no rounded state to give."""
    variables = {"u": {"type": "unknown", "default": 1.0, "element_type": "Float32"}}
    with pytest.raises(esa.SimulationError) as info:
        esa.esm_problem(_document(variables, [_grows("u")]), (0.0, 1.0), compiler=compiler)
    assert info.value.code == "float32_unsupported"


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_another_compiler_does_not_have_the_entry_point(compiler):
    prob = _problem(MANIFEST["cases"][0], compiler=compiler)
    with pytest.raises(esa.CompilerUnavailableError, match="`initial_state`"):
        esa.initial_state(prob)
