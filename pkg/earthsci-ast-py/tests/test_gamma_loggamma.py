"""esm-spec §4.2: the `gamma` (Γ(x)) and `loggamma` (ln|Γ(x)|) elementary
functions, as evaluated by the binding's standard library (math on scalars;
on arrays scipy when it is installed, else math elementwise).

The reference values are arithmetic: Γ(0.5) = √π, Γ(5) = 24, Γ(10.3) and
loggamma(200) = ln(199!) are pinned here and in the shared conformance fixture
`conformance/scalar_operator_semantics/fixtures/gamma_loggamma.esm`. The
pole / negative-argument behavior at x ≤ 0 is binding-defined by the spec, so
those pins live HERE (per binding), not in the shared fixture.
"""

from __future__ import annotations

import math

import numpy as np
import pytest

from earthsci_ast.esm_types import ExprNode
from earthsci_ast.numpy_interpreter import EvalContext, eval_expr, evaluate as numpy_evaluate
from earthsci_ast.units import DimensionalMismatchError, UnitValidator, parse_unit

#: The values pinned by the shared conformance fixture, as the evaluator sees
#: them. The band is the fixture's algebraic class (rtol 1e-13), but the exact
#: doubles are asserted here so a regression in the scipy mapping is loud.
GAMMA_VALUES = {
    0.5: 1.7724538509055159,  # √π
    5.0: 24.0,
    0.001: 999.4237724845956,
    10.3: 716430.6890623764,
}
LOGGAMMA_VALUES = {
    0.5: 0.5723649429247001,
    1.0: 0.0,
    200.0: 857.9336698258575,  # ln(199!)
}


def _eval(op: str, x: float) -> float:
    # `evaluate` is the public entry point; it wraps eval_expr with an
    # empty-state EvalContext, and a bare float arg is a literal.
    return float(numpy_evaluate(ExprNode(op=op, args=[x]), {}))


@pytest.mark.parametrize("x,want", GAMMA_VALUES.items())
def test_gamma_values(x: float, want: float) -> None:
    assert _eval("gamma", x) == pytest.approx(want, rel=1e-15)


@pytest.mark.parametrize("x,want", LOGGAMMA_VALUES.items())
def test_loggamma_values(x: float, want: float) -> None:
    assert _eval("loggamma", x) == pytest.approx(want, rel=1e-15)


def test_gamma_matches_math_gamma_on_scalars() -> None:
    for x in (0.001, 0.5, 1.0, 2.0, 5.0, 10.3, -0.5, -2.3):
        assert _eval("gamma", x) == pytest.approx(math.gamma(x), rel=1e-15)
        assert _eval("loggamma", x) == pytest.approx(math.lgamma(x), rel=1e-15)


def test_gamma_ratio_via_loggamma() -> None:
    """Γ(x+a)/Γ(x) = exp(loggamma(x+a) − loggamma(x)), the MG2 spelling. The
    two readings agree to the last ulp where both are finite."""
    a = 2.5
    for x in (0.001, 0.1, 0.5, 1.0, 2.0, 5.0, 10.0):
        ratio = _eval("exp", _eval("loggamma", x + a) - _eval("loggamma", x))
        direct = _eval("gamma", x + a) / _eval("gamma", x)
        assert ratio == pytest.approx(direct, rel=1e-14), x


def _array_ctx(**values: np.ndarray) -> EvalContext:
    """A context with the given arrays bound as state, per the pattern in
    test_numpy_interpreter.py's ``_ctx``."""
    pieces: list[np.ndarray] = []
    offset = 0
    layout: dict[str, slice] = {}
    shapes: dict[str, tuple[int, ...]] = {}
    for name, arr in values.items():
        flat = np.asarray(arr, dtype=float).ravel()
        layout[name] = slice(offset, offset + flat.size)
        shapes[name] = tuple(np.asarray(arr).shape)
        pieces.append(flat)
        offset += flat.size
    return EvalContext(
        state_layout=layout,
        state_shapes=shapes,
        param_values={},
        observed_values={},
        y=np.concatenate(pieces),
        t=0.0,
    )


def test_gamma_handles_arrays() -> None:
    ctx = _array_ctx(xs=np.array([0.5, 5.0]), lg=np.array([200.0, 1.0]))
    out = eval_expr(ExprNode(op="gamma", args=["xs"]), ctx)
    assert isinstance(out, np.ndarray)
    np.testing.assert_allclose(out, [1.7724538509055159, 24.0], rtol=1e-15)
    lg = eval_expr(ExprNode(op="loggamma", args=["lg"]), ctx)
    np.testing.assert_allclose(lg, [857.9336698258575, 0.0], rtol=1e-15)


def test_poles_are_not_finite() -> None:
    """At a non-positive integer both functions have a pole; the spec leaves
    the exact result binding-defined, but it must not be a finite number."""
    for x in (0.0, -1.0, -2.0):
        assert math.isinf(_eval("gamma", x)) or math.isnan(_eval("gamma", x)), x
        assert math.isinf(_eval("loggamma", x)) or math.isnan(_eval("loggamma", x)), x


def test_scalar_and_array_agree_at_poles_and_overflow(monkeypatch: pytest.MonkeyPatch) -> None:
    """`math.gamma` / `math.lgamma` raise at a pole or on overflow; the scalar
    path returns what scipy's ufuncs return there instead, and an array
    without scipy (math elementwise) gives the same."""
    from earthsci_ast import special_functions

    xs = np.array([0.0, -0.0, -1.0, 200.0, -0.5, 0.5])
    want_gamma = [math.inf, -math.inf, math.nan, math.inf, -3.5449077018110318, math.sqrt(math.pi)]
    want_lg = [
        math.inf,
        math.inf,
        math.inf,
        857.9336698258575,
        1.2655121234846454,
        0.5723649429247001,
    ]
    scalar_gamma = [_eval("gamma", float(x)) for x in xs]
    scalar_lg = [_eval("loggamma", float(x)) for x in xs]
    np.testing.assert_allclose(scalar_gamma, want_gamma, rtol=1e-15)
    np.testing.assert_allclose(scalar_lg, want_lg, rtol=1e-15)
    ctx = _array_ctx(xs=xs)
    np.testing.assert_allclose(
        eval_expr(ExprNode(op="gamma", args=["xs"]), ctx), want_gamma, rtol=1e-15
    )
    monkeypatch.setattr(special_functions, "_scipy_special", lambda: None)
    np.testing.assert_allclose(
        eval_expr(ExprNode(op="gamma", args=["xs"]), ctx), want_gamma, rtol=1e-15
    )
    np.testing.assert_allclose(
        eval_expr(ExprNode(op="loggamma", args=["xs"]), ctx), want_lg, rtol=1e-15
    )


def test_negative_non_integer_arguments() -> None:
    """Γ is finite and sign-alternating on negative non-integers, and the
    binding's libraries evaluate it; loggamma drops the sign."""
    assert _eval("gamma", -0.5) == pytest.approx(-3.5449077018110318, rel=1e-15)
    assert _eval("loggamma", -0.5) == pytest.approx(1.2655121234846454, rel=1e-15)


def test_dimensioned_argument_is_an_error() -> None:
    """esm-spec §4.8.3: `gamma`/`loggamma` are strict transcendentals — a
    dimensioned argument is a provable mismatch."""
    validator = UnitValidator()
    validator.known_units = {"x": parse_unit("m")}
    for op in ("gamma", "loggamma"):
        with pytest.raises(DimensionalMismatchError) as excinfo:
            validator._type(ExprNode(op=op, args=["x"]))
        assert "dimensionless" in str(excinfo.value), op
    # A pure number stays accepted.
    validator.known_units = {"x": parse_unit("1")}
    for op in ("gamma", "loggamma"):
        assert validator._type(ExprNode(op=op, args=["x"])) is not None
