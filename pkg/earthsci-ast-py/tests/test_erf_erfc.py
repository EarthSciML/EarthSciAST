"""esm-spec §4.2: the `erf` (error function) and `erfc` (complementary error
function) elementary functions, as evaluated by the binding's standard library
(`math.erf`/`math.erfc` on scalars; on arrays `scipy.special` when scipy is
installed, else the same `math` functions elementwise).

The reference values are arithmetic: erf(0.5) = 0.5204998778130465…,
erf(2) = 0.9953222650189527…, and erfc(10) = 2.0884875837625446…e−45 are
pinned here and in the shared conformance fixture
`conformance/scalar_operator_semantics/fixtures/erf_erfc.esm`. Unlike `gamma`
there is no binding-defined behavior at x ≤ 0: both functions are defined for
every real argument, and erf(−x) = −erf(x), erfc(−x) = 2 − erfc(x).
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
ERF_VALUES = {
    0.5: 0.5204998778130465,
    1.0: 0.8427007929497148,
    2.0: 0.9953222650189527,
    0.001: 0.0011283787909692363,
    -0.5: -0.5204998778130465,
}
ERFC_VALUES = {
    0.5: 0.4795001221869535,
    1.0: 0.15729920705028516,
    10.0: 2.0884875837625446e-45,
    -1.0: 1.8427007929497148,
}


def _eval(op: str, x: float) -> float:
    # `evaluate` is the public entry point; it wraps eval_expr with an
    # empty-state EvalContext, and a bare float arg is a literal.
    return float(numpy_evaluate(ExprNode(op=op, args=[x]), {}))


@pytest.mark.parametrize("x,want", ERF_VALUES.items())
def test_erf_values(x: float, want: float) -> None:
    assert _eval("erf", x) == pytest.approx(want, rel=1e-15)


@pytest.mark.parametrize("x,want", ERFC_VALUES.items())
def test_erfc_values(x: float, want: float) -> None:
    assert _eval("erfc", x) == pytest.approx(want, rel=1e-15)


def test_erf_is_math_erf_on_scalars() -> None:
    for x in (0.001, 0.5, 1.0, 2.0, -0.5, -2.3, 10.0):
        assert _eval("erf", x) == math.erf(x)
        assert _eval("erfc", x) == math.erfc(x)


def test_complement_identity() -> None:
    """erf(x) + erfc(x) = 1 in exact arithmetic; the two readings agree to the
    last ulp where both are finite."""
    for x in (0.001, 0.5, 1.0, 2.0, -0.5):
        assert _eval("erf", x) + _eval("erfc", x) == pytest.approx(1.0, rel=1e-15), x


def test_symmetry() -> None:
    """erf is odd and erfc is its even complement: erf(−x) = −erf(x),
    erfc(−x) = 2 − erfc(x)."""
    for x in (0.5, 1.0, 2.0, 10.0):
        assert _eval("erf", -x) == pytest.approx(-_eval("erf", x), rel=1e-15), x
        assert _eval("erfc", -x) == pytest.approx(2.0 - _eval("erfc", x), rel=1e-15), x


def test_tail_via_erfc_does_not_round_to_one() -> None:
    """erfc is the numerically safe spelling of the tail: 1 − erfc(10) is
    exactly 1.0 in doubles, while erfc(10) itself is a representable 2.09e−45.
    A binding that computed the tail as 1 − erf would silently lose it."""
    assert _eval("erfc", 10.0) == pytest.approx(2.0884875837625446e-45, rel=1e-12)
    assert 1.0 - _eval("erfc", 10.0) == 1.0  # the identity is exact in doubles


def test_limits() -> None:
    """erf → ±1 and erfc → 0 as |x| → ∞; both are defined for every real
    argument, including negative ones (unlike gamma, no poles)."""
    assert _eval("erf", 27.0) == 1.0
    assert _eval("erf", -27.0) == -1.0
    assert 0.0 < _eval("erfc", 27.0) < 1e-317  # the subnormal tail survives
    assert _eval("erfc", 30.0) == 0.0
    assert _eval("erf", 0.0) == 0.0
    assert _eval("erfc", 0.0) == 1.0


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


def test_erf_handles_arrays() -> None:
    ctx = _array_ctx(xs=np.array([0.5, 2.0]), lg=np.array([10.0, 0.5]))
    out = eval_expr(ExprNode(op="erf", args=["xs"]), ctx)
    assert isinstance(out, np.ndarray)
    np.testing.assert_allclose(out, [0.5204998778130465, 0.9953222650189527], rtol=1e-15)
    ec = eval_expr(ExprNode(op="erfc", args=["lg"]), ctx)
    np.testing.assert_allclose(ec, [2.0884875837625446e-45, 0.4795001221869535], rtol=1e-15)


def test_arrays_without_scipy(monkeypatch: pytest.MonkeyPatch) -> None:
    """scipy is optional: without it an array goes through `math.erf` /
    `math.erfc` elementwise, with the same values."""
    from earthsci_ast import special_functions

    monkeypatch.setattr(special_functions, "_scipy_special", lambda: None)
    ctx = _array_ctx(xs=np.array([0.5, 2.0, -1.0]))
    np.testing.assert_array_equal(
        eval_expr(ExprNode(op="erf", args=["xs"]), ctx), [math.erf(v) for v in (0.5, 2.0, -1.0)]
    )
    np.testing.assert_array_equal(
        eval_expr(ExprNode(op="erfc", args=["xs"]), ctx),
        [math.erfc(v) for v in (0.5, 2.0, -1.0)],
    )


def test_dimensioned_argument_is_an_error() -> None:
    """esm-spec §4.8.3: `erf`/`erfc` are strict transcendentals — a dimensioned
    argument is a provable mismatch."""
    validator = UnitValidator()
    validator.known_units = {"x": parse_unit("m")}
    for op in ("erf", "erfc"):
        with pytest.raises(DimensionalMismatchError) as excinfo:
            validator._type(ExprNode(op=op, args=["x"]))
        assert "dimensionless" in str(excinfo.value), op
    # A pure number stays accepted.
    validator.known_units = {"x": parse_unit("1")}
    for op in ("erf", "erfc"):
        assert validator._type(ExprNode(op=op, args=["x"])) is not None
