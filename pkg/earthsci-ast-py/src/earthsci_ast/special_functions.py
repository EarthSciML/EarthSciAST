"""The special functions of the evaluable core (esm-spec §4.2): `gamma`,
`loggamma` (ln|Γ(x)|), `erf` and `erfc`, plus the digamma / polygamma
functions SymPy produces when it differentiates `gamma` or `loggamma`.

A scalar operand goes to the standard library (`math.gamma`, `math.lgamma`,
`math.erf`, `math.erfc`). numpy carries none of these, so an array operand
goes to `scipy.special` when scipy is installed and otherwise to the same
`math` functions applied element by element, at the same accuracy. scipy is an
optional dependency (the `simulate` extra), imported on first use.

`math.gamma` and `math.lgamma` raise at a pole or on overflow where scipy
returns a non-finite number; the scalar wrappers return what scipy returns
there, so a scalar and an array operand agree.

digamma and polygamma have no standard-library counterpart and need scipy.
"""

from __future__ import annotations

import functools
import math
from typing import Any, Callable

import numpy as np


@functools.cache
def _scipy_special() -> Any:
    """`scipy.special`, or None when scipy is not installed."""
    try:
        from scipy import special  # noqa: PLC0415 - optional dependency, lazy
    except ImportError:
        return None
    return special


def _gamma_sign(x: float) -> float:
    """The sign of Γ(x) for a finite x that is not a pole."""
    if x > 0:
        return 1.0
    return -1.0 if math.floor(-x) % 2 == 0 else 1.0


def _scalar_gamma(x: float) -> float:
    x = float(x)
    try:
        return math.gamma(x)
    except OverflowError:
        return math.copysign(math.inf, _gamma_sign(x))
    except ValueError:
        # A pole: ±0 gives ±inf, a negative integer (or -inf) NaN, as scipy.
        return math.copysign(math.inf, x) if x == 0 else math.nan


def _scalar_loggamma(x: float) -> float:
    x = float(x)
    try:
        return math.lgamma(x)
    except (OverflowError, ValueError):
        # Overflow or a pole: ln|Γ| is +inf at both, as scipy's gammaln.
        return math.inf


def _elementwise(scalar: Callable[[float], float], scipy_name: str) -> Callable:
    def call(x: Any) -> Any:
        if np.ndim(x) == 0:
            return scalar(x)
        special = _scipy_special()
        if special is not None:
            return getattr(special, scipy_name)(x)
        # The libm call behind an overflow raises the floating-point overflow
        # flag that numpy would report; the result (inf) is the intended one.
        with np.errstate(over="ignore", invalid="ignore"):
            return np.vectorize(scalar, otypes=[float])(x)

    call.__name__ = scipy_name
    return call


gamma = _elementwise(_scalar_gamma, "gamma")
loggamma = _elementwise(_scalar_loggamma, "gammaln")
erf = _elementwise(math.erf, "erf")
erfc = _elementwise(math.erfc, "erfc")


def _require_scipy(what: str) -> Any:
    special = _scipy_special()
    if special is None:
        raise ImportError(
            f"{what} (the derivative of `gamma` / `loggamma`) has no standard-library "
            "implementation and needs scipy; install earthsci-ast[simulate]"
        )
    return special


def digamma(x: Any) -> Any:
    """ψ(x), the derivative of ln|Γ(x)|."""
    return _require_scipy("digamma").digamma(x)


def polygamma(n: Any, x: Any) -> Any:
    """ψ⁽ⁿ⁾(x); `polygamma(0, x)` is digamma."""
    return _require_scipy("polygamma").polygamma(n, x)
