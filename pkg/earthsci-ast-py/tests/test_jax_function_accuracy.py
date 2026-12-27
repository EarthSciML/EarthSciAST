"""How far the elementary functions of a compiled JAX program may be from the
true values, on a fixed sample. A JAX release that is less accurate fails here.

A bound counts units in the last place of the result, in binary64 or in binary32,
where the arguments and the result are finite, normal numbers. It has a margin of
about a factor of two over the largest error found by a much denser search on a
CPU.
"""

from __future__ import annotations

import numpy as np
import pytest

from earthsci_ast.array_program.result_types import FLOAT_FUNCTIONS
from jax_emit_helpers import run

mpmath = pytest.importorskip("mpmath")
pytestmark = pytest.mark.usefixtures("jax")

#: Functions not named here have the bound of ``_USUAL``.
_USUAL = 4
_BOUNDS = {
    "float64": {"sqrt": 0.5, "atan": 8, "acosh": 8, "tanh": 16, "erfc": 16, "power": 10},
    "float32": {"sqrt": 0.5, "atan": 8, "acosh": 8, "tanh": 16, "erfc": 16, "erf": 16},
}
_KINDS = sorted(_BOUNDS)

_RNG = np.random.default_rng(41)
_COUNT = 150


def _between(low: float, high: float) -> np.ndarray:
    return _RNG.uniform(low, high, _COUNT)


def _magnitudes(low: float, high: float) -> np.ndarray:
    """Positive numbers of every size between two."""
    return np.exp(_RNG.uniform(np.log(low), np.log(high), _COUNT))


def _signed(low: float, high: float) -> np.ndarray:
    return _magnitudes(low, high) * _RNG.choice([-1.0, 1.0], _COUNT)


def _near(*points: float) -> np.ndarray:
    return np.concatenate([p + _signed(1e-15, 1e-1) for p in points])


_SMALL = _signed(1e-300, 1.0)
_POSITIVE = np.concatenate([_magnitudes(1e-307, 1e308), _near(1.0), 10.0 ** np.arange(-300, 301)])
_ANGLES = np.concatenate(
    [
        _between(-7.0, 7.0),
        _SMALL,
        # Near zeros and poles, up to very large angles.
        np.pi / 2 * _RNG.integers(-(10**6), 10**6, _COUNT) + _signed(1e-17, 1e-1),
        _signed(1e5, 1e300),
    ]
)
_UNIT = np.concatenate([_between(-1.0, 1.0), _SMALL, 1.0 - _magnitudes(1e-15, 0.1)])
_GROWING = np.concatenate([_between(-1.0, 1.0), _SMALL, _between(-708.0, 709.0)])
_ANY = np.concatenate([_between(-3.0, 3.0), _SMALL, _signed(1.0, 1e300)])
_GAMMA = np.concatenate(
    [_magnitudes(1e-300, 1.0), _between(0.0, 171.0), _near(1.0, 2.0, -1.0, -7.0), _between(-20, 0)]
)

#: Arguments of each function. The last ones, by themselves, are where a dense
#: search found the largest errors.
_ARGUMENTS = {
    "exp": np.append(_GROWING, [0.35188793976992194]),
    "log": np.append(_POSITIVE, [1.4248026916811178]),
    "log10": np.append(_POSITIVE, [0.7558991008493494, 0.34754501949734146]),
    "sqrt": _POSITIVE,
    "sin": _ANGLES,
    "cos": _ANGLES,
    "tan": _ANGLES,
    "asin": np.append(_UNIT, [3.752393810223868e-06]),
    "acos": np.append(_UNIT, [0.9989358462048844]),
    "atan": np.append(_ANY, [1.0243958391792614]),
    "sinh": np.append(_GROWING, [0.7548129347074709]),
    "cosh": np.append(_GROWING, [1.0488215957853306]),
    "tanh": np.append(np.concatenate([_ANY, _between(5.0, 20.0)]), [15.868021129396398]),
    "asinh": np.append(_ANY, [0.3617393715534212]),
    "acosh": np.append(1.0 + _magnitudes(1e-15, 1e300), [1.0000304990826725]),
    "atanh": np.append(_UNIT, [0.4598063153563923]),
    "gamma": _GAMMA,
    # The zeros at 1 and 2, and the first two of the negative ones.
    "loggamma": np.concatenate(
        [_GAMMA, _magnitudes(1.0, 1e300), _near(-2.4570247382208006, -2.7476826467274126)]
    ),
    "erf": np.append(np.concatenate([_between(-6.0, 6.0), _SMALL]), [0.05372344496674519]),
    "erfc": np.append(
        np.concatenate([_between(-6.0, 26.0), _between(0.0, 1.5), _SMALL]),
        [0.010827103143192997, 0.484786140299994],
    ),
}


#: More arguments for binary32: where its range is narrower, and where a search
#: over one in 61 of its numbers found the largest errors.
_NARROW_ARGUMENTS = {
    "exp": np.append(_between(-87.0, 88.0), [5.200738906860352]),
    "log": np.array([1.5795611143112183]),
    "log10": np.array([0.32104426622390747]),
    "tan": np.array([105086156800.0]),
    "asin": np.array([-0.5223111510276794]),
    "acos": np.array([0.4994352459907532]),
    "atan": np.array([-1.2152749300003052]),
    "sinh": np.append(_between(-88.0, 88.0), [1.0402941703796387]),
    "cosh": np.append(_between(-88.0, 88.0), [-1.0437557697296143]),
    "tanh": np.array([-5.898044109344482, 3.7370216846466064]),
    "asinh": np.array([-0.517962634563446]),
    "acosh": np.append(1.0 + _magnitudes(1e-6, 10.0), [1.0070549249649048]),
    "atanh": np.array([0.4181896150112152]),
    "gamma": np.append(_between(0.0, 35.0), [-7.495593070983887]),
    "erf": np.array([3.7683775424957275, -3.706757068634033]),
    "erfc": np.array([0.02572595700621605, 0.021597979590296745]),
}


def _in(kind: str, sample: np.ndarray) -> np.ndarray:
    """``sample`` as numbers of ``kind``. One outside the range of binary32 is
    replaced by a root of it, which keeps every size in the sample."""
    if kind == "float64":
        return sample
    size = np.abs(sample)
    outside = (size > 1e38) | ((size < 1.2e-38) & (size > 0))
    return np.where(outside, np.sign(sample) * size ** (1 / 8.2), sample).astype(kind)


def _log_abs_gamma(x):
    if x > 1000:  # where gamma itself takes too long
        return mpmath.loggamma(x)
    return mpmath.log(abs(mpmath.gamma(x)))


def _reference(op: str):
    names = {"loggamma": _log_abs_gamma, "power": mpmath.power}
    return names.get(op) or getattr(mpmath, op)


def _largest_error(op: str, *arguments: np.ndarray) -> tuple[float, tuple[float, ...]]:
    """In units in the last place, and where. The arguments are all of one type."""
    kind = arguments[0].dtype.type
    tiny = float(np.finfo(kind).tiny)
    inputs = len(arguments)
    build = (lambda b, x: b.unary(op, x)) if inputs == 1 else (lambda b, x, y: b.binary(op, x, y))
    found = run(build, *arguments)
    function, worst = _reference(op), (0.0, ())
    with mpmath.workprec(250):
        for at, value in zip(zip(*(a.tolist() for a in arguments)), found.tolist()):
            true = function(*map(mpmath.mpf, at))
            with np.errstate(over="ignore", under="ignore"):
                rounded = kind(float(true))
            if min(map(abs, at)) < tiny or not tiny <= abs(rounded) < np.inf:
                continue
            assert np.isfinite(value), f"{op}{at} is {rounded} and not {value}"
            error = float(abs(value - true) / mpmath.mpf(float(np.spacing(abs(rounded)))))
            worst = max(worst, (error, at))
    return worst


def test_every_function_has_a_sample() -> None:
    assert _ARGUMENTS.keys() == FLOAT_FUNCTIONS - {"floor", "ceil"}


@pytest.mark.parametrize("kind", _KINDS)
@pytest.mark.parametrize("op", sorted(_ARGUMENTS))
def test_a_function_of_one_number(op: str, kind: str) -> None:
    sample = _in(kind, _ARGUMENTS[op])
    if kind == "float32" and op in _NARROW_ARGUMENTS:
        sample = np.concatenate([sample, _NARROW_ARGUMENTS[op].astype(kind)])
    if "gamma" in op:  # which has a pole at zero and at each negative integer
        sample = sample[(sample > 0) | (sample != np.floor(sample))]
    error, at = _largest_error(op, sample)
    assert error <= _BOUNDS[kind].get(op, _USUAL), f"at {at}"


@pytest.mark.parametrize("kind", _KINDS)
@pytest.mark.parametrize("op", ["power", "atan2"])
def test_a_function_of_two_numbers(op: str, kind: str) -> None:
    if op == "atan2":
        samples = [
            (_signed(1e-3, 1e3), _signed(1e-3, 1e3)),
            (_signed(1e-300, 1e300), _ANY[:_COUNT]),
        ]
    else:
        samples = [
            (_magnitudes(1e-3, 1e3), _between(-8.0, 8.0)),
            (_magnitudes(1e-300, 1e300), _between(-1.0, 1.0)),
            (1.0 + _signed(1e-10, 1e-1), _signed(1.0, 1e6)),
        ]
    for sample in samples:
        error, at = _largest_error(op, *(_in(kind, values) for values in sample))
        assert error <= _BOUNDS[kind].get(op, _USUAL), f"at {at}"


@pytest.mark.parametrize(("kind", "count"), [("float64", 23), ("float32", 11)])
def test_log10_of_a_power_of_ten_is_a_whole_number(kind: str, count: int) -> None:
    """These powers of ten are held exactly, and ``floor`` of the logarithm counts
    digits, so the results are compared exactly."""
    powers = np.array([float(10**k) for k in range(count)], kind)
    found = run(lambda b, x: b.unary("log10", x), powers)
    assert found.dtype == kind
    assert found.tolist() == list(range(count))
