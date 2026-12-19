"""esm-spec §4.2 `sign`: -1 below zero, +1 above, a zero returns itself and NaN
stays NaN, on a scalar and elementwise on an array."""

from __future__ import annotations

import math

import numpy as np

from earthsci_ast.esm_types import ExprNode
from earthsci_ast.numpy_interpreter import _SCALAR_FUNCS
from earthsci_ast.numpy_interpreter import evaluate as numpy_evaluate


def _sign(x: float) -> float:
    return float(numpy_evaluate(ExprNode(op="sign", args=[x]), {}))


def test_sign_keeps_a_zero_and_propagates_nan():
    assert math.copysign(1.0, _sign(-0.0)) == -1.0 and _sign(-0.0) == 0.0
    assert math.copysign(1.0, _sign(0.0)) == 1.0 and _sign(0.0) == 0.0
    assert math.isnan(_sign(math.nan))
    assert _sign(-2.5) == -1.0
    assert _sign(math.inf) == 1.0


def test_sign_elementwise_keeps_zero_signs():
    out = _SCALAR_FUNCS["sign"](np.array([-0.0, 0.0, np.nan, -3.0, 7.0]))
    assert list(np.signbit(out[:2])) == [True, False]
    assert np.isnan(out[2])
    assert list(out[3:]) == [-1.0, 1.0]
