"""The SymPy reading of `loggamma` (ln|Γ(x)|, esm-spec §4.2) and of the
derivatives of `gamma` / `loggamma`.

SymPy's own `loggamma` is the principal branch of the complex log-gamma, which
is not the op on the negative non-integers; the bridge reads the op as an
opaque ln|Γ| whose derivative is ψ(x) = polygamma(0, x). The evaluable core
has no digamma op, so converting such a derivative back to ESM is refused.
"""

from __future__ import annotations

import math

import pytest
import sympy as sp

from earthsci_ast import special_functions
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.expression import UnsupportedConstructError, from_sympy, to_sympy
from earthsci_ast.sympy_bridge import _LAMBDIFY_MODULES, _lambdify

X = sp.Symbol("x")


def _sym(op: str) -> sp.Expr:
    return to_sympy(ExprNode(op=op, args=["x"]), {"x": X})


def test_loggamma_is_log_abs_gamma_on_negative_non_integers() -> None:
    expr = _sym("loggamma")
    value = expr.subs(X, sp.Rational(-1, 2)).evalf()
    assert value.is_real
    assert float(value) == pytest.approx(math.lgamma(-0.5), rel=1e-15)
    assert float(expr.subs(X, -0.5)) == pytest.approx(1.2655121234846454, rel=1e-15)
    f = _lambdify([X], expr, _LAMBDIFY_MODULES)
    assert f(-0.5) == pytest.approx(1.2655121234846454, rel=1e-15)
    assert f(200.0) == pytest.approx(857.9336698258575, rel=1e-15)


def test_loggamma_round_trips_through_sympy() -> None:
    back = from_sympy(_sym("loggamma"))
    assert isinstance(back, ExprNode)
    assert back.op == "loggamma" and back.args == ["x"]


def test_derivatives_are_digamma_and_evaluate() -> None:
    d_loggamma = sp.diff(_sym("loggamma"), X)
    d_gamma = sp.diff(_sym("gamma"), X)
    assert d_loggamma == sp.polygamma(0, X)
    f = _lambdify([X], d_loggamma, _LAMBDIFY_MODULES)
    g = _lambdify([X], d_gamma, _LAMBDIFY_MODULES)
    euler_gamma = 0.5772156649015329
    assert f(1.0) == pytest.approx(-euler_gamma, rel=1e-14)  # ψ(1) = −γ
    assert g(1.0) == pytest.approx(-euler_gamma, rel=1e-14)  # Γ(1)ψ(1)
    assert f(-0.5) == pytest.approx(0.03648997397857652, rel=1e-13)


def test_digamma_without_scipy_is_refused_clearly(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(special_functions, "_scipy_special", lambda: None)
    f = _lambdify([X], sp.diff(_sym("loggamma"), X), _LAMBDIFY_MODULES)
    with pytest.raises(ImportError, match="polygamma.*scipy"):
        f(1.0)


@pytest.mark.parametrize("op", ["gamma", "loggamma"])
def test_from_sympy_refuses_polygamma(op: str) -> None:
    with pytest.raises(UnsupportedConstructError, match="polygamma"):
        from_sympy(sp.diff(_sym(op), X))
