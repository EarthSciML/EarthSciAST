"""Folds, running folds, scatters and ordered loops, emitted with JAX, against
Python left folds."""

from __future__ import annotations

import operator

import numpy as np
import pytest

from earthsci_ast.array_program import Builder
from earthsci_ast.array_program.nodes import (
    Affine,
    Fold,
    Gather,
    IntegerValue,
    Reshape,
    Scan,
    ScatterFold,
    Sweep,
    ValueType,
    WriteBlock,
)
from jax_emit_helpers import ALGEBRAIC, REDUCTION, emitted_size, emitted_text, run, run_all

pytestmark = pytest.mark.usefixtures("jax")

RNG = np.random.default_rng(23)

FOLDS = ("sequential", "tree", "device")
#: The operations on floats, each with the seed the language gives it.
FLOAT_OPS = {
    "add": (operator.add, 0.0),
    "multiply": (operator.mul, 1.0),
    "minimum": (np.minimum, np.inf),
    "maximum": (np.maximum, -np.inf),
}
BOOL_OPS = {"or": (operator.or_, False), "and": (operator.and_, True)}
#: Around the count at which a sequential fold turns from terms into a loop.
COUNTS = (0, 1, 2, 3, 15, 16, 17, 100)


def _left_fold(op, x: np.ndarray, seed) -> np.ndarray:
    total = np.broadcast_to(seed, x.shape[1:]).copy()
    for term in x:
        total = op(total, term)
    return np.asarray(total, x.dtype)


def _fold(op: str):
    return lambda b, x, seed: b.add(Fold(op, x, seed))


# --------------------------------------------------------------------------- #
# Folds
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize("fold", FOLDS)
@pytest.mark.parametrize("op", FLOAT_OPS)
def test_a_fold_of_floats(op: str, fold: str) -> None:
    function, seed = FLOAT_OPS[op]
    # The same operations in the same order, or any order of positive terms.
    rtol = ALGEBRAIC if fold == "sequential" else REDUCTION
    for count in COUNTS:
        for rest in ((), (3,), (2, 0)):
            x = RNG.uniform(0.5, 1.5, (count, *rest))
            found = run(_fold(op), x, np.float64(seed), fold=fold)
            np.testing.assert_allclose(found, _left_fold(function, x, seed), rtol=rtol, strict=True)


@pytest.mark.parametrize("fold", FOLDS)
def test_a_seed_is_an_operand(fold: str) -> None:
    seed = np.array([5.0, -7.0])
    for op, (function, _) in FLOAT_OPS.items():
        for count in COUNTS:
            x = RNG.uniform(0.5, 1.5, (count, 2))
            found = run(_fold(op), x, seed, fold=fold)
            np.testing.assert_allclose(found, _left_fold(function, x, seed), rtol=REDUCTION)


@pytest.mark.parametrize("fold", FOLDS)
def test_a_fold_of_integers_or_truth_values_is_exact(fold: str) -> None:
    for count in COUNTS:
        numbers = RNG.integers(-3, 4, (count, 2))
        for op, seed in (("add", 2), ("multiply", 1), ("minimum", 1), ("maximum", -9)):
            expected = _left_fold(FLOAT_OPS[op][0], numbers, seed)
            found = run(_fold(op), numbers, np.int64(seed), fold=fold)
            np.testing.assert_array_equal(found, expected, strict=True)
        truths = RNG.random((count, 5)) < 0.1
        for op, (function, seed) in BOOL_OPS.items():
            for values in (truths, ~truths):
                found = run(_fold(op), values, np.bool_(seed), fold=fold)
                np.testing.assert_array_equal(
                    found, _left_fold(function, values, seed), strict=True
                )


@pytest.mark.parametrize("dtype", ["float64", "float32"])
@pytest.mark.parametrize("fold", FOLDS)
@pytest.mark.parametrize("op", FLOAT_OPS)
def test_one_nan_term_makes_a_fold_nan(op: str, fold: str, dtype: str) -> None:
    for count in (1, 2, 9, 40):
        # One column for each position of the NaN, and one without any.
        x = RNG.uniform(0.5, 1.5, (count, count + 1)).astype(dtype)
        x[np.arange(count), np.arange(count)] = np.nan
        found = run(_fold(op), x, np.array(FLOAT_OPS[op][1], dtype), fold=fold)
        assert found.dtype == dtype
        np.testing.assert_array_equal(np.isnan(found), [True] * count + [False])
        assert np.isnan(run(_fold(op), x[:, 0], np.array(FLOAT_OPS[op][1], dtype), fold=fold))


@pytest.mark.parametrize("count", [4, 40])
def test_the_sequential_fold_is_the_left_fold(count: int) -> None:
    # Each group of four adds up to zero from the left: the first one is lost in
    # the large number. Other orders may keep it.
    x = np.tile([1.0, 1e17, -1e17, 0.0], count // 4)
    expected = _left_fold(operator.add, x, 0.0)
    assert expected == 0.0
    assert run(_fold("add"), x, np.float64(0.0)) == expected
    assert run(_fold("add"), x, np.float64(0.0), fold="tree") != expected


@pytest.mark.parametrize("fold", FOLDS)
def test_the_size_of_a_fold_is_bounded(fold: str) -> None:
    def size(count: int) -> tuple[int, int]:
        return emitted_size(_fold("add"), np.zeros((count, 2)), np.float64(0.0), fold=fold)

    if fold == "tree":  # one step more for each doubling
        assert size(4096)[0] - size(2048)[0] == size(2048)[0] - size(1024)[0] < 10
    else:
        assert size(1000) == size(100_000)


# --------------------------------------------------------------------------- #
# Running folds
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize("reverse", [False, True])
@pytest.mark.parametrize("inclusive", [False, True])
def test_a_running_fold(inclusive: bool, reverse: bool) -> None:
    for op, (function, seed) in (FLOAT_OPS | BOOL_OPS).items():
        for count in (0, 1, 2, 30):
            x = RNG.uniform(0.5, 1.5, (count, 3))
            if op in BOOL_OPS:
                x = x < 0.6
            expected, total = np.zeros_like(x), np.full(3, seed)
            for k in reversed(range(count)) if reverse else range(count):
                if not inclusive:
                    expected[k] = total
                total = function(total, x[k])
                if inclusive:
                    expected[k] = total
            found = run(
                lambda b, v, s: b.add(Scan(op, v, s, inclusive, reverse)), x, np.asarray(seed)
            )
            np.testing.assert_allclose(found, expected, rtol=ALGEBRAIC, strict=True)


def test_a_running_fold_of_numbers_from_a_seed_per_column() -> None:
    x, seed = np.arange(6).reshape(3, 2), np.array([10, 20])
    found = run(lambda b, v, s: b.add(Scan("add", v, s, True, False)), x, seed)
    np.testing.assert_array_equal(found, seed + np.cumsum(x, axis=0), strict=True)


# --------------------------------------------------------------------------- #
# Scatters
# --------------------------------------------------------------------------- #


def _scatter(op: str, size: int):
    return lambda b, at, x, ok, seed: b.add(ScatterFold(op, size, at, x, ok, seed))


@pytest.mark.parametrize("fold", FOLDS)
@pytest.mark.parametrize("op", [*FLOAT_OPS, *BOOL_OPS])
def test_a_scatter_folds_admitted_updates_into_their_positions(op: str, fold: str) -> None:
    function, seed = (FLOAT_OPS | BOOL_OPS)[op]
    for count, rest in ((0, (2,)), (1, ()), (50, ()), (50, (2,))):
        x = RNG.uniform(0.5, 1.5, (count, *rest))
        if op in BOOL_OPS:
            x = x < 1.0
        # Some positions lie outside the result, and those updates are dropped.
        at, admitted = RNG.integers(-2, 9, count), RNG.random(count) < 0.7
        expected = np.full((7, *rest), seed)
        for k in range(count):
            if admitted[k] and 0 <= at[k] < 7:
                expected[at[k]] = function(expected[at[k]], x[k])
        found = run(_scatter(op, 7), at, x, admitted, np.asarray(seed), fold=fold)
        rtol = REDUCTION if fold == "device" else ALGEBRAIC
        np.testing.assert_allclose(found, expected, rtol=rtol, strict=True)


def test_a_sequential_scatter_keeps_the_order_and_ignores_what_is_not_admitted() -> None:
    x = np.array([1.0, np.nan, 1e17, -1e17, 1.0])
    at, admitted = np.zeros(5, np.int64), np.array([True, False, True, True, True])
    assert run(_scatter("add", 1), at, x, admitted, np.float64(0.0)) == [1.0]
    found = run(_scatter("maximum", 1), at, x, admitted, np.float64(-np.inf))
    np.testing.assert_array_equal(found, [1e17])


def test_a_scatter_into_nothing() -> None:
    found = run(
        _scatter("add", 0), np.zeros(2, np.int64), np.ones(2), np.ones(2, bool), np.float64(0.0)
    )
    assert found.shape == (0,)


# --------------------------------------------------------------------------- #
# Ordered loops
# --------------------------------------------------------------------------- #


def _running_product(builder: Builder, x: int, start: int, cells: int, count: int) -> tuple:
    """``cells[k] = cells[k - 1] * x[k] + start`` by one loop, which carries the
    last value and the array. Returns the results of the loop."""
    n = builder.shape_of(cells)[0]
    counter, number, array = ValueType((), "int64"), ValueType(()), ValueType((n,))
    with builder.subblock([counter, number, array]) as body:
        k, last, held = body.own
        at = Affine.of(0, [(IntegerValue(k), 1)])
        term = body.add(Gather(x, (at,), ("inside",), ()))
        value = body.binary("add", body.binary("multiply", last, term), start)
        written = body.add(WriteBlock(held, body.add(Reshape(value, (1,))), (at,)))
        block = body.close([value, written])
    return tuple(builder.add(Sweep(count, (start, cells), block, r)) for r in (0, 1))


@pytest.mark.parametrize("count", [0, 1, 6])
def test_an_ordered_loop(count: int) -> None:
    x = RNG.uniform(0.5, 1.5, 6)
    found = run_all(
        lambda b, v, s, c: _running_product(b, v, s, c, count), x, np.float64(0.25), np.zeros(6)
    ).value
    last, cells = 0.25, np.zeros(6)
    for k in range(count):
        cells[k] = last = last * x[k] + 0.25
    np.testing.assert_allclose(found["o0"], last, rtol=ALGEBRAIC)
    np.testing.assert_allclose(found["o1"], cells, rtol=ALGEBRAIC)


def test_two_results_of_one_loop_are_one_loop() -> None:
    text = emitted_text(
        lambda b, x, s, c: _running_product(b, x, s, c, 6), np.zeros(6), np.float64(0), np.zeros(6)
    )
    assert text.count("stablehlo.while") == 1


def test_a_loop_in_a_loop() -> None:
    # The inner loop counts to 3 on top of what the outer one carries, and reads
    # a value from outside both.
    def build(builder: Builder, start: int, step: int) -> int:
        counter, number = ValueType((), "int64"), ValueType(())
        with builder.subblock([counter, number]) as outer:
            with outer.subblock([counter, number]) as inner:
                block = inner.close([inner.binary("add", inner.own[1], step)])
            total = outer.add(Sweep(3, (outer.own[1],), block, 0))
            i = outer.convert(outer.own[0], "float64")
            nest = outer.close([outer.binary("multiply", total, i)])
        return builder.add(Sweep(3, (start,), nest, 0))

    total = 1.0
    for i in range(3):
        total = (total + 3 * 0.5) * i
    np.testing.assert_allclose(run(build, np.float64(1.0), np.float64(0.5)), total, rtol=ALGEBRAIC)
