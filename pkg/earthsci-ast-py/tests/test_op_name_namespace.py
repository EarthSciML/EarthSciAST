"""esm-spec §4.1: op names and variable names are distinct namespaces. A bare
string is always a variable reference, so a variable may be called `gamma` or
`erf` beside calls of the `gamma` / `erf` ops, and it is declared, resolved
and dependency-tracked like any other name.
"""

from __future__ import annotations

import math
from pathlib import Path

import numpy as np
import pytest
import sympy as sp

from earthsci_ast import esm_problem, load_path, solve, validate_path
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.expression import to_sympy
from earthsci_ast.sympy_bridge import _LAMBDIFY_MODULES, _lambdify

TESTS = Path(__file__).resolve().parents[3] / "tests"


def test_op_named_variable_fixture_is_valid() -> None:
    result = validate_path(TESTS / "valid" / "op_named_variable.esm")
    assert result.is_valid, result.structural_errors


def test_undeclared_op_named_variable_is_undefined() -> None:
    result = validate_path(TESTS / "invalid" / "undefined_variable_named_like_op.esm")
    assert not result.is_valid
    errors = [(e.code, e.path, e.details.get("variable")) for e in result.structural_errors]
    assert ("undefined_variable", "/models/TestModel/equations/0/rhs", "gamma") in errors


def test_op_named_observeds_are_in_the_dependency_graph() -> None:
    result = validate_path(TESTS / "invalid" / "observed_cycle_op_named_variable.esm")
    assert not result.is_valid
    cycles = [e for e in result.structural_errors if e.code == "observed_cycle"]
    assert [e.path for e in cycles] == ["/models/M"]
    assert "gamma" in cycles[0].message and "erf" in cycles[0].message


@pytest.mark.parametrize("compiler", ["sympy", "interpreter"])
def test_op_named_variable_fixture_simulates(compiler: str) -> None:
    """dc/dt = -y*c with y = gamma * Γ(x) * erf and erf = erf(x): the
    parameter `gamma` multiplies the op `gamma`, and the observed `erf` holds
    the op `erf`."""
    prob = esm_problem(
        load_path(TESTS / "valid" / "op_named_variable.esm"), (0.0, 1.0), compiler=compiler
    )
    sol = solve(prob, reltol=1e-10, abstol=1e-12)
    rate = 0.5 * math.gamma(2.5) * math.erf(2.5)
    assert sol.get("M.erf")[-1] == pytest.approx(math.erf(2.5), rel=1e-12)
    assert sol.get("M.y")[-1] == pytest.approx(rate, rel=1e-12)
    assert sol.get("M.c")[-1] == pytest.approx(math.exp(-rate), rel=1e-8)


def test_lambdify_does_not_call_a_variable_named_like_a_function() -> None:
    """lambdify binds every symbol's name in the generated module, over the
    module functions; a parameter `gamma` beside `gamma(x)` (or `exp` beside
    `exp(x)`) must not shadow the function."""
    x, g, e = sp.symbols("x gamma exp")
    expr = to_sympy(
        ExprNode(op="*", args=["gamma", ExprNode(op="gamma", args=["x"])]), {"x": x, "gamma": g}
    )
    f = _lambdify([g, x], expr, _LAMBDIFY_MODULES)
    assert f(0.5, 5.0) == pytest.approx(12.0, rel=1e-15)
    np.testing.assert_allclose(
        f(np.array([0.5, 1.0]), np.array([5.0, 0.5])), [12.0, math.sqrt(math.pi)], rtol=1e-15
    )
    h = _lambdify([e, x], e * sp.exp(x), _LAMBDIFY_MODULES, cse=True)
    assert h(2.0, 1.0) == pytest.approx(2.0 * math.e, rel=1e-15)


@pytest.mark.parametrize("surface", ["markdown", "typst"])
def test_document_math_keeps_the_variable_and_the_call_apart(surface: str) -> None:
    from earthsci_ast import parse_math, print_math

    expr = {
        "op": "*",
        "args": ["gamma", {"op": "gamma", "args": ["x"]}, "erf", {"op": "erf", "args": ["x"]}],
    }
    names = ["gamma", "x", "erf"]
    assert parse_math(print_math(expr, names, surface), names, surface) == expr
