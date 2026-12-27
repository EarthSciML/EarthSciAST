"""Every kind of array program node, emitted with JAX, against plain NumPy loops
written from what the node is stated to compute."""

from __future__ import annotations

import itertools

import numpy as np
import pytest

from earthsci_ast.array_program import Builder
from earthsci_ast.array_program.nodes import (
    Affine,
    Assemble,
    AxisPosition,
    Broadcast,
    Call,
    Concatenate,
    Convert,
    ForcingSlot,
    Gather,
    InputSignature,
    IntegerValue,
    Output,
    OutsideRange,
    ParameterSlot,
    PositionValue,
    ProgramError,
    ReadForcing,
    ReadLaneCoordinate,
    ReadOrigin,
    ReadParameter,
    ReadState,
    ReadStepSize,
    ReadTime,
    Reshape,
    RoundSubscript,
    Select,
    StateBlock,
    Transpose,
    ValueType,
    WriteBlock,
)
from earthsci_ast.array_program.result_types import BINARY_OPS, COMPARE_OPS, UNARY_OPS
from earthsci_ast.array_program.targets import LaneTarget, TileAxis, TileTarget, WholeDomain
from jax_emit_helpers import ALGEBRAIC, emitted_size, run, run_all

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


# --------------------------------------------------------------------------- #
# Inputs
# --------------------------------------------------------------------------- #


def _compile(builder: Builder, inputs: InputSignature, kind: str, values, target=WholeDomain()):
    import jax

    from earthsci_ast.jax_compiler.emit import emit

    outputs = [
        Output(kind, name, value, tuple((0, n) for n in builder.shape_of(value)))
        for name, value in values.items()
    ]
    return jax.jit(emit(builder.finish(target, inputs, outputs)))


def test_every_input_of_a_kernel() -> None:
    builder = Builder()
    inputs = InputSignature(
        state=(StateBlock("s", (2, 3), 1, (3, 1)),),
        unknowns=(StateBlock("n", (2,), 0, (1,)),),
        parameters=(ParameterSlot("a", None), ParameterSlot("b", None)),
        forcing=(ForcingSlot("F", "field", (2, 2)),),
        step_size=True,
    )
    values = {
        "state": builder.add(ReadState("u", "s"), ValueType((2, 3))),
        "unknown": builder.add(ReadState("z", "n"), ValueType((2,))),
        "parameter": builder.add(ReadParameter(1)),
        "forcing": builder.add(ReadForcing(0), ValueType((2, 2))),
        "time": builder.add(ReadTime(), ValueType(())),
        "step": builder.add(ReadStepSize()),
        "constant": builder.constant(np.array([4.0, 5.0])),
    }
    kernel = _compile(builder, inputs, "kernel", values)
    u, z, p = np.arange(7.0), np.array([8.0, 9.0]), np.array([0.5, 0.25])
    found = kernel(u, z, p, 3.0, 0.1, (np.arange(4.0),)).value
    expected = {
        "state": u[1:].reshape(2, 3),
        "unknown": z,
        "parameter": 0.25,
        "forcing": np.arange(4.0).reshape((2, 2), order="F"),
        "time": 3.0,
        "step": 0.1,
        "constant": [4, 5],
    }
    # One vector, in the order of the outputs, each column-major.
    packed = [np.asarray(value, dtype=float).ravel(order="F") for value in expected.values()]
    np.testing.assert_array_equal(found, np.concatenate(packed))


def test_the_read_only_state_of_a_derivative() -> None:
    builder = Builder()
    inputs = InputSignature(
        state=(StateBlock("x", (2,), 0, (1,)),), aux=(StateBlock("y", (2,), 1, (1,)),)
    )
    value = builder.add(ReadState("aux", "y"), ValueType((2,)))
    derivative = _compile(builder, inputs, "derivative", {"x": value})
    found = derivative(np.zeros(2), np.array([1.0, 2.0, 3.0]), np.zeros(0), 0.0, ()).value
    np.testing.assert_array_equal(found, [2.0, 3.0])


def test_where_a_tile_and_where_lanes_are() -> None:
    nothing = np.zeros(0)
    builder = Builder()
    tile = _compile(
        builder,
        InputSignature(origin=True),
        "observed",
        {"o": builder.add(ReadOrigin(1))},
        TileTarget((TileAxis("x", (1, 2), (1, 2)), TileAxis("y", (4, 5), (4, 5)))),
    )
    assert tile(nothing, nothing, 0.0, (), np.array([0, 3])).value["o"] == 3

    builder = Builder()
    lanes = _compile(
        builder,
        InputSignature(cells=True, time_per_lane=True),
        "observed",
        {
            "o": builder.add(ReadLaneCoordinate(1), ValueType((3,), "int64")),
            "t": builder.add(ReadTime(), ValueType((3,))),
        },
        LaneTarget(("x", "y"), 3, "per_lane"),
    )
    # Cells count from one, positions in a program from zero.
    cells = np.array([[1, 2, 3], [8, 9, 10]], np.int32)
    found = lanes(nothing, nothing, np.array([0.1, 0.2, 0.3]), (), cells).value
    np.testing.assert_array_equal(found["o"], np.array([7, 8, 9]), strict=True)
    np.testing.assert_array_equal(found["t"], [0.1, 0.2, 0.3])


# --------------------------------------------------------------------------- #
# Elementwise nodes
# --------------------------------------------------------------------------- #

SPECIAL = np.array([0.0, -0.0, 1.0, -1.0, 2.5, -2.5, np.inf, -np.inf, np.nan])
FIRST, SECOND = (a.ravel() for a in np.meshgrid(SPECIAL, SPECIAL))


def _same(found: np.ndarray, expected: np.ndarray) -> None:
    """Equal bits, any NaN standing for any other."""
    np.testing.assert_array_equal(found, expected, strict=True)
    number = ~np.isnan(expected)
    np.testing.assert_array_equal(np.signbit(found[number]), np.signbit(expected[number]))


def _sign(x: float) -> float:
    return x if x == 0 or np.isnan(x) else np.copysign(1.0, x)


EXACT_UNARY = {
    "negate": lambda x: -x,
    "abs": abs,
    "sign": _sign,
    "sqrt": lambda x: np.nan if x < 0 else np.sqrt(x),
    "floor": np.floor,
    "ceil": np.ceil,
}


@pytest.mark.parametrize("dtype", ["float64", "float32"])
@pytest.mark.parametrize("op", sorted(EXACT_UNARY))
def test_exactly_rounded_functions(op: str, dtype: str) -> None:
    x = SPECIAL.astype(dtype)
    expected = np.array([EXACT_UNARY[op](v) for v in x], dtype)
    _same(run(lambda b, v: b.unary(op, v), x), expected)


@pytest.mark.parametrize("op", sorted(UNARY_OPS - EXACT_UNARY.keys() - {"not"}))
def test_functions_at_special_values(op: str) -> None:
    from scipy import special

    names = {"asin": "arcsin", "acos": "arccos", "atan": "arctan"}
    names |= {"asinh": "arcsinh", "acosh": "arccosh", "atanh": "arctanh"}
    reference = {"gamma": special.gamma, "loggamma": special.gammaln}
    reference |= {"erf": special.erf, "erfc": special.erfc}
    function = reference.get(op) or getattr(np, names.get(op, op))
    # The value of ``loggamma`` at minus infinity is not specified.
    x = SPECIAL[~np.isneginf(SPECIAL)] if op == "loggamma" else SPECIAL
    with np.errstate(all="ignore"):
        expected = function(x)
    found = run(lambda b, v: b.unary(op, v), x)
    # A function is involved, so a finite value has the transcendental tolerance.
    np.testing.assert_allclose(found, expected, rtol=1e-12, atol=0.0)
    single = run(lambda b, v: b.unary(op, v), x.astype("float32"))
    assert single.dtype == np.float32
    np.testing.assert_allclose(single, expected.astype("float32"), rtol=1e-5, atol=0.0)


def _extreme(choose):
    def of(x: float, y: float) -> float:
        return np.nan if np.isnan(x) or np.isnan(y) else choose(x, y)

    return of


def _divide(x: float, y: float) -> float:
    with np.errstate(all="ignore"):
        return np.divide(x, y)


EXACT_BINARY = {
    "add": lambda x, y: x + y,
    "subtract": lambda x, y: x - y,
    "multiply": lambda x, y: x * y,
    "divide": _divide,
}


@pytest.mark.parametrize("dtype", ["float64", "float32"])
@pytest.mark.parametrize("op", sorted(EXACT_BINARY))
def test_one_arithmetic_operation_is_exactly_rounded(op: str, dtype: str) -> None:
    x = np.concatenate([FIRST, RNG.normal(size=50)]).astype(dtype)
    y = np.concatenate([SECOND, RNG.normal(size=50)]).astype(dtype)
    with np.errstate(all="ignore"):
        expected = np.array([EXACT_BINARY[op](a, b) for a, b in zip(x, y)], dtype)
    _same(run(lambda b, v, w: b.binary(op, v, w), x, y), expected)


@pytest.mark.parametrize("op", ["minimum", "maximum"])
def test_extremes_propagate_nan(op: str) -> None:
    choose = _extreme(min if op == "minimum" else max)
    expected = np.array([choose(a, b) for a, b in zip(FIRST, SECOND)])
    # The sign of a zero chosen from two zeros is not specified.
    np.testing.assert_array_equal(run(lambda b, v, w: b.binary(op, v, w), FIRST, SECOND), expected)


def test_atan2_and_power_at_special_values() -> None:
    found = run(lambda b, v, w: b.binary("atan2", v, w), FIRST, SECOND)
    np.testing.assert_allclose(found, np.arctan2(FIRST, SECOND), rtol=1e-15, atol=0.0)
    found = run(lambda b, v, w: b.binary("power", v, w), FIRST, SECOND)
    with np.errstate(all="ignore"):
        expected = np.power(FIRST, SECOND)
    np.testing.assert_allclose(found, expected, rtol=1e-14, atol=0.0)


@pytest.mark.parametrize("exponent", [2.0, 3.0, -1.0, -2.0, 0.5, 0.0, 1.7])
def test_a_power_with_a_literal_exponent(exponent: float) -> None:
    x = np.concatenate([SPECIAL, np.exp(RNG.uniform(-9, 9, 40))])
    if exponent == 0.5:
        x = x[~np.isneginf(x)]  # a square root may stand for the power there
    with np.errstate(all="ignore"):
        expected = np.power(x, exponent)
    found = run(lambda b, v: b.binary("power", v, b.constant(exponent)), x)
    # The language allows a power ten units in the last place.
    np.testing.assert_allclose(found, expected, rtol=3e-15, atol=0.0)


def test_logic() -> None:
    x, y = np.array([False, False, True, True]), np.array([False, True, False, True])
    np.testing.assert_array_equal(run(lambda b, v, w: b.binary("and", v, w), x, y), x & y)
    np.testing.assert_array_equal(run(lambda b, v, w: b.binary("or", v, w), x, y), x | y)
    np.testing.assert_array_equal(run(lambda b, v: b.unary("not", v), x), ~x)


def test_integer_arithmetic_is_exact() -> None:
    big = 2**62 + 1  # no float64 holds this

    def build(builder: Builder, x: int) -> tuple[int, ...]:
        large = builder.constant(big, "int64")
        return builder.binary("subtract", large, x, "int64")

    assert run(build, np.int64(3)) == big - 3


COMPARISONS = {
    "less": lambda x, y: x < y,
    "less_equal": lambda x, y: x <= y,
    "greater": lambda x, y: x > y,
    "greater_equal": lambda x, y: x >= y,
    "equal": lambda x, y: x == y,
    "not_equal": lambda x, y: x != y,
}


@pytest.mark.parametrize("op", sorted(COMPARISONS))
def test_comparisons(op: str) -> None:
    expected = np.array([COMPARISONS[op](a, b) for a, b in zip(FIRST, SECOND)])
    found = run(lambda b, v, w: b.compare(op, v, w), FIRST, SECOND)
    np.testing.assert_array_equal(found, expected, strict=True)


def test_the_tables_of_operations_are_complete() -> None:
    from earthsci_ast.jax_compiler import emit

    assert set(emit._UNARY) == UNARY_OPS
    assert set(emit._BINARY) | {"divide"} == BINARY_OPS
    assert set(emit._COMPARE) == COMPARE_OPS == COMPARISONS.keys()


def test_a_selection_takes_each_element_from_one_arm() -> None:
    condition = np.array([[True, False], [False, True]])
    x, y = np.array([[1.0, np.nan], [np.inf, -0.0]]), np.array([[np.nan, 2.0], [3.0, np.nan]])
    found = run(lambda b, c, v, w: b.add(Select(c, v, w)), condition, x, y)
    _same(found, np.array([[1.0, 2.0], [3.0, -0.0]]))
    # Any operand may be one number for all elements.
    scalar = run(lambda b, c, v, w: b.add(Select(c, v, w)), np.True_, x, np.float64(0.0))
    np.testing.assert_array_equal(scalar, x)
    mixed = run(lambda b, c, v, w: b.add(Select(c, v, w)), condition, np.int64(1), np.int64(2))
    np.testing.assert_array_equal(mixed, [[1, 2], [2, 1]], strict=True)


def test_conversions() -> None:
    def to(element_type: str, x: np.ndarray) -> np.ndarray:
        return run(lambda b, v: b.add(Convert(v, element_type)), x)

    np.testing.assert_array_equal(to("bool", SPECIAL), SPECIAL != 0, strict=True)
    np.testing.assert_array_equal(to("float64", np.array([True, False])), [1.0, 0.0], strict=True)
    # Halfway between two binary32 numbers, to the even one.
    x = np.array([1 + 2.0**-24, 1 + 3 * 2.0**-24, 0.1, 1e300, np.nan])
    with np.errstate(over="ignore"):
        np.testing.assert_array_equal(to("float32", x), x.astype("float32"), strict=True)
    np.testing.assert_array_equal(to("float64", np.array([3, -4])), [3.0, -4.0], strict=True)


# --------------------------------------------------------------------------- #
# Shape nodes. Copies are compared exactly.
# --------------------------------------------------------------------------- #


def test_changes_of_shape() -> None:
    x = RNG.normal(size=(2, 1, 3))

    def build(builder: Builder, v: int) -> tuple[int, ...]:
        return builder.add(Broadcast(v, (2, 4, 5, 3), (0, 1, 3)))

    expected = np.zeros((2, 4, 5, 3))
    for i, j, k, m in np.ndindex(*expected.shape):
        expected[i, j, k, m] = x[i, 0, m]
    np.testing.assert_array_equal(run(build, x), expected)

    reshaped = run(lambda b, v: b.add(Reshape(v, (3, 2))), x)
    np.testing.assert_array_equal(reshaped, x.ravel().reshape(3, 2))
    turned = run(lambda b, v: b.add(Transpose(v, (2, 0, 1))), x)
    for i, j, k in np.ndindex(*x.shape):
        assert turned[k, i, j] == x[i, j, k]
    joined = run(lambda b, v, w: b.add(Concatenate((v, w, v), 1)), x, x[:, :0])
    np.testing.assert_array_equal(joined, np.concatenate([x, x], axis=1))


def test_changes_of_an_empty_or_rank_0_shape() -> None:
    assert run(lambda b, v: b.add(Reshape(v, ())), np.array([[2.0]])) == 2.0
    assert run(lambda b, v: b.add(Transpose(v, ())), np.float64(2.0)) == 2.0
    assert run(lambda b, v: b.add(Reshape(v, (3, 0))), np.zeros((0, 5))).shape == (3, 0)
    assert run(lambda b, v: b.add(Broadcast(v, (0, 2), ())), np.float64(1.0)).shape == (0, 2)


@pytest.mark.parametrize(
    "boxes",
    [
        pytest.param([], id="nothing"),
        pytest.param([((0, 4), (0, 3))], id="all"),
        pytest.param([((0, 1), (0, 3)), ((1, 4), (0, 3))], id="end to end"),
        pytest.param([((0, 4), (0, 2)), ((0, 4), (2, 2)), ((0, 4), (2, 3))], id="one is empty"),
        pytest.param([((1, 4), (0, 3)), ((0, 1), (0, 3))], id="out of order"),
        pytest.param([((0, 2), (0, 3)), ((2, 4), (0, 2))], id="a gap"),
        pytest.param([((0, 3), (0, 2)), ((1, 4), (1, 3)), ((2, 3), (1, 2))], id="overlapping"),
    ],
)
def test_pieces_are_written_in_order_over_zeros(boxes: list) -> None:
    pieces = [RNG.normal(size=[stop - start for start, stop in box]) for box in boxes]
    if boxes:
        pieces[-1] = np.float64(9.0)  # one number fills its box

    def build(builder: Builder, *values: int) -> int:
        return builder.add(Assemble((4, 3), tuple(zip(boxes, values))))

    expected = np.zeros((4, 3))
    for box, piece in zip(boxes, pieces):
        expected[tuple(slice(*side) for side in box)] = piece
    np.testing.assert_array_equal(run(build, *pieces), expected, strict=True)


def test_pieces_of_other_types_and_shapes() -> None:
    def build(shape: tuple[int, ...], box: tuple):
        return lambda b, v: b.add(Assemble(shape, ((box, v),)))

    np.testing.assert_array_equal(
        run(build((3,), ((1, 3),)), np.array([True, True])), [False, True, True], strict=True
    )
    assert run(build((), ()), np.float64(3.0)) == 3.0
    assert run(build((0,), ((0, 0),)), np.zeros(0, "int64")).dtype == np.int64


# --------------------------------------------------------------------------- #
# Calls
# --------------------------------------------------------------------------- #


def _function(builder: Builder, slots: int = 0) -> int:
    """Adds ``(x, y) -> (x * y + p, x - y)`` to a program's functions."""
    vector = ValueType((3,))
    with builder.subblock([vector, vector]) as body:
        x, y = body.own
        product = body.binary("multiply", x, y)
        if slots:
            shift = body.broadcast(body.add(ReadParameter(0)), (3,))
            product = body.binary("add", product, shift)
        builder._tables.functions.append(body.close([product, body.binary("subtract", x, y)]))
    return len(builder._tables.functions) - 1


def test_a_call_gives_the_results_of_its_function() -> None:
    x, y = RNG.normal(size=3), RNG.normal(size=3)

    def build(builder: Builder, v: int, w: int) -> tuple[int, ...]:
        function = _function(builder)
        first = [builder.add(Call(function, (v, w), k)) for k in (0, 1)]
        return (*first, builder.add(Call(function, (first[0], w), 1)))

    found = run_all(build, x, y).value
    np.testing.assert_allclose(found["o0"], x * y, rtol=ALGEBRAIC)
    np.testing.assert_allclose(found["o1"], x - y, rtol=ALGEBRAIC)
    np.testing.assert_allclose(found["o2"], x * y - y, rtol=ALGEBRAIC, atol=ALGEBRAIC)


def test_a_function_may_read_the_programs_inputs() -> None:
    builder = Builder()
    v = builder.constant(np.array([1.0, 2.0, 3.0]))
    call = builder.add(Call(_function(builder, slots=1), (v, v), 0))
    slots = InputSignature(parameters=(ParameterSlot("a", None),))
    observed = _compile(builder, slots, "observed", {"o": call})
    found = observed(np.zeros(0), np.array([10.0]), 0.0, ()).value["o"]
    np.testing.assert_array_equal(found, [11.0, 14.0, 19.0])


def test_all_calls_of_a_function_share_its_code() -> None:
    def build(calls: int):
        def with_calls(builder: Builder, v: int, w: int) -> int:
            function = _function(builder)
            for _ in range(calls):
                v = builder.add(Call(function, (v, w), 0))
            return v

        return with_calls

    x = np.ones(3)
    sizes = [emitted_size(build(calls), x, x)[0] for calls in (1, 2, 3)]
    # One line per further call.
    assert sizes[1] - sizes[0] == sizes[2] - sizes[1] == 1
