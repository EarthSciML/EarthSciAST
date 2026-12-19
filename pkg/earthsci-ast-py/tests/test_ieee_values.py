"""esm-spec §4.2: a pole, an overflow or an operand outside a function's domain
evaluates to the IEEE 754 / C99 Annex F value, never an exception."""

from __future__ import annotations

import math

import numpy as np
import pytest

from earthsci_ast.esm_types import ExprNode
from earthsci_ast.numpy_interpreter import _apply_pow, _require_real
from earthsci_ast.numpy_interpreter import evaluate as numpy_evaluate

INF, NAN = math.inf, math.nan

CASES = [
    ("/", (1.0, 0.0), INF),
    ("/", (-1.0, 0.0), -INF),
    ("/", (0.0, 0.0), NAN),
    ("log", (0.0,), -INF),
    ("log", (-1.0,), NAN),
    ("log10", (-1.0,), NAN),
    ("sqrt", (-1.0,), NAN),
    ("exp", (1000.0,), INF),
    ("sin", (INF,), NAN),
    ("tan", (-INF,), NAN),
    ("^", (0.0, -1.0), INF),
    ("^", (-0.0, -1.0), -INF),
    ("^", (-0.0, -2.0), INF),
    ("^", (10.0, 400.0), INF),
    ("^", (-1.0, 0.5), NAN),
    ("^", (-8.0, 1.0 / 3.0), NAN),
    ("^", (-1.0, INF), 1.0),
    ("^", (1.0, NAN), 1.0),
    ("^", (NAN, 0.0), 1.0),
    ("^", (-INF, 0.5), INF),
]


def _same(got: float, want: float) -> bool:
    if math.isnan(want):
        return math.isnan(got)
    return got == want and math.copysign(1.0, got) == math.copysign(1.0, want)


@pytest.mark.parametrize(("op", "args", "want"), CASES)
def test_scalar_ieee_values(op, args, want):
    with np.errstate(all="ignore"):
        got = float(numpy_evaluate(ExprNode(op=op, args=list(args)), {}))
    assert _same(got, want), (op, args, got)


@pytest.mark.parametrize(("op", "args", "want"), [c for c in CASES if c[0] == "^"])
def test_array_power_matches_scalar(op, args, want):
    with np.errstate(all="ignore"):
        got = _apply_pow(np.array([args[0]]), args[1])
    assert _same(float(got[0]), want), (args, got)



def test_complex_results_at_real_cast():
    values = np.array([2 + 0j, 3 + 1j])
    np.testing.assert_array_equal(_require_real(values, "aggregate body"), [2.0, np.nan])
