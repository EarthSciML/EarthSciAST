"""Every kind of array program node, emitted with JAX, against plain NumPy loops
written from what the node is stated to compute."""

from __future__ import annotations

import itertools

import numpy as np
import pytest

from earthsci_ast.array_program import Builder
from earthsci_ast.array_program.nodes import (
    Affine,
    AxisPosition,
    Gather,
    IntegerValue,
    OutsideRange,
    PositionValue,
    ProgramError,
    RoundSubscript,
    WriteBlock,
)
from jax_emit_helpers import emitted_size, run

pytestmark = pytest.mark.usefixtures("jax")

RNG = np.random.default_rng(11)


def _form(constant: int, *terms: tuple[int, int], values: tuple[tuple[int, int], ...] = ()):
    """``constant`` plus ``(axis, coefficient)`` and ``(value, coefficient)`` terms."""
    return Affine.of(
        constant,
        [(AxisPosition(axis), c) for axis, c in terms] + [(IntegerValue(v), c) for v, c in values],
    )


# --------------------------------------------------------------------------- #
# Gathers. Copies are compared exactly.
# --------------------------------------------------------------------------- #


def _loop_gather(x: np.ndarray, subscripts, outside, shape) -> np.ndarray:
    """A gather, one cell at a time. ``subscripts`` are functions of the cell."""
    result = np.zeros(shape, x.dtype)
    for cell in np.ndindex(*shape):
        position, value = [], None
        for subscript, rule, extent in zip(subscripts, outside, x.shape):
            at = int(subscript(cell))
            if not 0 <= at < extent:
                if rule in ("clamp", "periodic") and extent:
                    at = at % extent if rule == "periodic" else min(max(at, 0), extent - 1)
                elif rule == "ghost":
                    value = 0 if value is None else value
                else:
                    assert rule != "inside"
                    value = np.nan if x.dtype.kind == "f" else 0
            position.append(at)
        result[cell] = x[tuple(position)] if value is None else value
    return result


def _check_gather(x: np.ndarray, forms, functions, outside, shape, **values: np.ndarray) -> None:
    """``forms(ids)`` gives the subscripts from the ids of ``values``. The array
    and the values are arguments of the compiled program, not constants."""

    def build(builder: Builder, array: int, *ids: int) -> int:
        return builder.add(Gather(array, tuple(forms(*ids)), tuple(outside), shape))

    found = run(build, x, *values.values())
    np.testing.assert_array_equal(found, _loop_gather(x, functions, outside, shape), strict=True)


RULES = ("ghost", "clamp", "periodic", "error")


@pytest.mark.parametrize("rule", RULES)
@pytest.mark.parametrize("step", [1, -1, 2, -3])
@pytest.mark.parametrize("start", [-9, -2, 0, 3, 5, 12])
def test_a_line_through_an_axis(rule: str, step: int, start: int) -> None:
    x = RNG.normal(size=(5, 3))
    for count in (0, 1, 4, 9):
        _check_gather(
            x,
            lambda: [_form(start, (1, step)), _form(0, (0, 1))],
            [lambda c: start + step * c[1], lambda c: c[0]],
            (rule, "inside"),
            (3, count),
        )


@pytest.mark.parametrize("rule", RULES)
@pytest.mark.parametrize("offset", [-7, -1, 0, 2, 4, 30])
def test_a_line_from_a_run_time_position(rule: str, offset: int) -> None:
    x = RNG.normal(size=(5, 3))
    for count in (1, 4):
        _check_gather(
            x,
            lambda v: [_form(1, (0, 1), values=((v, 2),)), _form(2)],
            [lambda c: 1 + c[0] + 2 * offset, lambda c: 2],
            (rule, "inside"),
            (count,),
            offset=np.int64(offset),
        )
    _check_gather(
        x,
        lambda v: [_form(0, (0, 1)), _form(-1, values=((v, 1),))],
        [lambda c: c[0], lambda c: offset - 1],
        ("inside", rule),
        (5,),
        offset=np.int64(offset),
    )


def test_a_block_from_a_run_time_position_known_to_be_inside() -> None:
    x = RNG.normal(size=(6, 4))
    _check_gather(
        x,
        lambda v: [_form(0, (1, 1), values=((v, 1),)), _form(3, (0, -1))],
        [lambda c: 2 + c[1], lambda c: 3 - c[0]],
        ("inside", "inside"),
        (4, 3),
        offset=np.int64(2),
    )


@pytest.mark.parametrize("rules", list(itertools.product(RULES, repeat=2)))
def test_points_and_corners(rules: tuple[str, str]) -> None:
    x = RNG.normal(size=(4, 5))
    at = RNG.integers(-6, 9, (6, 7))
    # Outside both axes at once, a missing element is NaN if either says so.
    _check_gather(
        x,
        lambda: [_form(-1, (0, 1)), _form(-1, (1, 1))],
        [lambda c: c[0] - 1, lambda c: c[1] - 1],
        rules,
        (6, 7),
    )
    _check_gather(
        x,
        lambda v: [_form(-1, (0, 1), (1, 1)), _form(1, values=((v, 1),))],
        [lambda c: c[0] + c[1] - 1, lambda c: 1 + at[c]],
        rules,
        (6, 7),
        at=at,
    )


def test_two_subscripts_along_one_axis_read_a_diagonal() -> None:
    x = RNG.normal(size=(4, 4))
    _check_gather(
        x,
        lambda: [_form(0, (0, 1)), _form(1, (0, 1))],
        [lambda c: c[0], lambda c: c[0] + 1],
        ("inside", "ghost"),
        (4,),
    )


@pytest.mark.parametrize("rule", RULES)
def test_a_gather_from_an_axis_without_elements(rule: str) -> None:
    _check_gather(
        np.zeros((0, 2)),
        lambda: [_form(0, (0, 1)), _form(0)],
        [lambda c: c[0], lambda c: 0],
        (rule, "inside"),
        (3,),
    )
    _check_gather(
        np.zeros((0, 2)),
        lambda v: [_form(0, values=((v, 1),)), _form(0, (0, 1))],
        [lambda c: 0, lambda c: c[0]],
        (rule, "inside"),
        (2,),
        offset=np.int64(0),
    )
    _check_gather(
        np.zeros((0, 2)),
        lambda v: [_form(0, values=((v, 1),)), _form(0, (0, 1))],
        [lambda c: 0, lambda c: c[0]],
        (rule, "inside"),
        (2,),
        at=np.zeros(2, np.int64),
    )


def test_a_gather_that_does_not_vary_along_an_axis_repeats() -> None:
    x = RNG.normal(size=(4,))
    _check_gather(x, lambda: [_form(2)], [lambda c: 2], ("inside",), (3, 2))
    _check_gather(np.float64(2.5), lambda: [], [], (), (3,))
    _check_gather(np.float64(2.5), lambda: [], [], (), ())


@pytest.mark.parametrize("dtype", ["float32", "int64", "bool"])
@pytest.mark.parametrize("rule", RULES)
def test_a_gather_keeps_the_element_type(dtype: str, rule: str) -> None:
    x = np.array([1, 0, 3], dtype)
    _check_gather(x, lambda: [_form(-1, (0, 1))], [lambda c: c[0] - 1], (rule,), (5,))
    at = np.array([-4, 0, 2, 3])
    _check_gather(
        x, lambda v: [_form(0, values=((v, 1),))], [lambda c: at[c]], (rule,), (4,), at=at
    )


def test_a_wrong_claim_to_be_inside_is_an_internal_error() -> None:
    with pytest.raises(ProgramError, match="proved to be inside"):
        run(lambda b, x: b.add(Gather(x, (_form(1, (0, 1)),), ("inside",), (3,))), np.zeros(3))


def test_the_size_of_a_gather_does_not_follow_the_array() -> None:
    def size(rule: str, n: int) -> tuple[int, int]:
        at = np.zeros(n, np.int64)

        def build(builder: Builder, x: int, table: int) -> tuple[int, ...]:
            forms = (_form(-1, (0, 1)), _form(0, (0, 2)), _form(0, values=((table, 1),)))
            return tuple(builder.add(Gather(x, (f,), (rule,), (n,))) for f in forms)

        return emitted_size(build, np.zeros(n), at)

    for rule in RULES:
        assert size(rule, 10) == size(rule, 1000)


# --------------------------------------------------------------------------- #
# Positions
# --------------------------------------------------------------------------- #


def test_the_value_of_an_index_form() -> None:
    at = np.array([[4, -2, 7], [0, 1, 2]])

    def build(builder: Builder, scalar: int, table: int) -> int:
        form = _form(5, (0, -2), (1, 3), values=((scalar, 10), (table, 1)))
        return builder.add(PositionValue(form, (2, 3)))

    i, j = np.indices((2, 3))
    np.testing.assert_array_equal(
        run(build, np.int64(3), at), 5 - 2 * i + 3 * j + 30 + at, strict=True
    )
    for shape in ((), (0,), (3, 0)):
        found = run(lambda b: b.add(PositionValue(Affine(7), shape)))
        np.testing.assert_array_equal(found, np.full(shape, 7), strict=True)


def test_which_positions_are_outside() -> None:
    at = np.array([-1, 0, 2, 3])

    def build(builder: Builder, table: int) -> int:
        forms = (_form(0, (0, 1)), _form(0, values=((table, 1),)))
        return builder.add(OutsideRange(forms, (3, 3), (4,)))

    np.testing.assert_array_equal(run(build, at), [True, False, False, True], strict=True)
    inside = run(lambda b: b.add(OutsideRange((), (), (2,))))
    np.testing.assert_array_equal(inside, [False, False], strict=True)
    empty = run(lambda b: b.add(OutsideRange((_form(0, (0, 1)),), (0,), (2,))))
    np.testing.assert_array_equal(empty, [True, True], strict=True)


@pytest.mark.parametrize("dtype", ["float64", "float32"])
def test_a_run_time_subscript_rounds_half_away_from_zero(dtype: str) -> None:
    halves = [0.5, 1.5, 2.5, -0.5, -1.5, 2.4, 2.6, 1.0, -0.0, 0.0]
    x = np.array([*halves, np.nan, np.inf, -np.inf, 1e30, -1e30], dtype)
    limit = 2**31
    expected = [1, 2, 3, -1, -2, 2, 3, 1, 0, 0, 0, limit, -limit, limit, -limit]
    found = run(lambda b, v: b.add(RoundSubscript(v)), x)
    np.testing.assert_array_equal(found, np.array(expected) - 1, strict=True)


def test_the_largest_number_below_a_half_rounds_down() -> None:
    found = run(lambda b, v: b.add(RoundSubscript(v)), np.array([0.49999999999999994]))
    np.testing.assert_array_equal(found, [-1])


def test_a_block_is_written_at_a_run_time_position() -> None:
    x, value = RNG.normal(size=(4, 3)), RNG.normal(size=(1, 3))

    def build(builder: Builder, array: int, block: int, at: int) -> int:
        return builder.add(WriteBlock(array, block, (_form(3, values=((at, -1),)), _form(0))))

    expected = x.copy()
    expected[1:2] = value
    np.testing.assert_array_equal(run(build, x, value, np.int64(2)), expected)
    whole = run(lambda b, a, v: b.add(WriteBlock(a, v, ())), np.float64(1.0), np.float64(2.0))
    assert whole == 2.0
