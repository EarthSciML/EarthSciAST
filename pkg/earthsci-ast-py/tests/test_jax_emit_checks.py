"""The checks of a program: what a compiled one records of the first that fails,
and the error it becomes."""

from __future__ import annotations

import numpy as np
import pytest

from earthsci_ast.array_program import Builder, ProgramError
from earthsci_ast.array_program.nodes import (
    Affine,
    AxisPosition,
    Fold,
    Gather,
    IntegerValue,
    OutsideRange,
    PositionValue,
    Reshape,
    RoundSubscript,
    Select,
    Sweep,
    ValueType,
    WriteBlock,
)
from earthsci_ast.array_program.targets import LaneTarget
from jax_emit_helpers import arguments, program_of

pytestmark = pytest.mark.usefixtures("jax")

OUT_OF_BOUNDS = "E_TREEWALK_CONSTARRAY_OOB"
UNAVAILABLE = "E_TREEWALK_RECUR_UNAVAILABLE"


def _checked_read(
    builder: Builder, x: int, at: int, guard: int | None = None, name: str = "x"
) -> int:
    """``x`` at the one-based run-time subscripts ``at``, with a check that shows
    the subscript."""
    shape, extent = builder.shape_of(at), builder.shape_of(x)[0]
    position = Affine.of(0, [(IntegerValue(builder.add(RoundSubscript(at))), 1)])
    tripped = builder.add(OutsideRange((position,), (extent,), shape))
    if guard is not None:
        tripped = builder.binary("and", tripped, guard)
    shown = builder.add(PositionValue(Affine(1, position.terms), shape))
    builder.check(
        OUT_OF_BOUNDS, "rule r", tripped, [shown], f"'{name}' index {{0}} not in 1..{extent}"
    )
    return builder.add(Gather(x, (position,), ("error",), shape))


def _run(build, *arrays, target=None):
    """The compiled program's values, its record, and the error it stands for."""
    import jax

    from earthsci_ast.jax_compiler.emit import emit
    from earthsci_ast.jax_compiler.faults import first_fault

    options = {} if target is None else {"target": target}
    program = program_of(build, *arrays, **options)
    lanes = () if target is None else (np.zeros((1, target.capacity), np.int32),)
    output = jax.jit(emit(program))(*arguments(*arrays), *lanes)
    return output.value, output.checks, first_fault(program, output.checks)


X = np.array([10.0, 20.0, 30.0])


def test_checks_that_hold_report_nothing() -> None:
    at = np.array([[1.0, 3.0], [2.0, 2.0]])
    value, record, error = _run(_checked_read, X, at)
    np.testing.assert_array_equal(value["o0"], X[at.astype(int) - 1])
    assert (record.index, record.element, error) == (-1, 0, None)
    assert [field.dtype for field in record] == [np.int32, np.int64, np.int64]


def test_a_failed_check_names_the_first_element_and_its_subscripts() -> None:
    at = np.array([[1.0, 3.0], [7.0, -4.0]])
    value, record, error = _run(_checked_read, X, at)
    np.testing.assert_array_equal(value["o0"], [[10.0, 30.0], [np.nan, np.nan]])
    assert (record.index, record.element) == (0, 2)
    np.testing.assert_array_equal(record.details, [7, 0, 0, 0])
    assert error.code == OUT_OF_BOUNDS
    assert str(error) == f"{OUT_OF_BOUNDS}: 'x' index 7 not in 1..3 in rule r"


def test_a_nan_subscript_fails_as_position_0() -> None:
    _, _, error = _run(_checked_read, X, np.array([2.0, np.nan]))
    assert "index 0 not in 1..3" in str(error)


def test_a_check_of_one_number_and_of_no_elements() -> None:
    _, record, error = _run(_checked_read, X, np.float64(9.0))
    assert (record.index, record.element) == (0, 0)
    assert "index 9 " in str(error)
    assert _run(_checked_read, X, np.zeros((0, 2)))[2] is None


def test_a_read_in_an_arm_not_taken_does_not_fail() -> None:
    # `ifelse(taken, x[at], -1)`
    def build(builder: Builder, x: int, at: int, taken: int) -> int:
        read = _checked_read(builder, x, at, guard=taken)
        return builder.add(Select(taken, read, builder.constant(-1.0)))

    at = np.array([1.0, 5.0, 3.0])
    value, _, error = _run(build, X, at, np.array([True, False, True]))
    np.testing.assert_array_equal(value["o0"], [10.0, -1.0, 30.0])
    assert error is None
    assert "index 5 " in str(_run(build, X, at, np.array([True, True, True]))[2])


def test_a_filtered_out_term_does_not_fail() -> None:
    def build(builder: Builder, x: int, at: int, kept: int) -> int:
        read = _checked_read(builder, x, at, guard=kept)
        zero = builder.constant(0.0)
        return builder.add(Fold("add", builder.add(Select(kept, read, zero)), zero))

    at = np.array([1.0, 5.0, 3.0])
    value, _, error = _run(build, X, at, np.array([True, False, True]))
    assert (value["o0"], error) == (40.0, None)
    value, _, error = _run(build, X, at, np.array([False, True, True]))
    assert np.isnan(value["o0"]) and "index 5 " in str(error)


def test_the_first_of_several_failed_checks_is_reported() -> None:
    def build(builder: Builder, x: int, one: int, two: int) -> tuple[int, ...]:
        return (
            _checked_read(builder, x, one, name="first"),
            _checked_read(builder, x, two, name="second"),
        )

    good, bad = np.array([1.0, 2.0]), np.array([1.0, 8.0])
    assert "'first' index 8 " in str(_run(build, X, bad, bad)[2])
    _, record, error = _run(build, X, good, bad)
    assert (record.index, record.element) == (1, 1)
    assert "'second' index 8 " in str(error)


def test_records_combine_to_the_earlier_fault() -> None:
    import jax.numpy as jnp

    from earthsci_ast.jax_compiler.faults import FaultRecord, combine_faults, no_fault

    def record(index: int) -> FaultRecord:
        return FaultRecord(jnp.int32(index), jnp.int64(index * 10), jnp.full(4, index, jnp.int64))

    for first, second, expected in (
        (record(2), record(1), record(2)),
        (no_fault(), record(1), record(1)),
        (record(2), no_fault(), record(2)),
        (no_fault(), no_fault(), no_fault()),
    ):
        found = combine_faults(first, second)
        for a, b in zip(found, expected):
            np.testing.assert_array_equal(a, b, strict=True)

    lanes = FaultRecord(
        jnp.array([2, -1], jnp.int32), jnp.array([20, 0]), jnp.array([[2] * 4, [0] * 4])
    )
    other = FaultRecord(jnp.array([1, 1], jnp.int32), jnp.array([10, 10]), jnp.ones((2, 4), int))
    found = combine_faults(lanes, other)
    np.testing.assert_array_equal(found.index, [2, 1])
    np.testing.assert_array_equal(found.element, [20, 10])
    np.testing.assert_array_equal(found.details, [[2] * 4, [1] * 4])


# --------------------------------------------------------------------------- #
# Lanes
# --------------------------------------------------------------------------- #

LANES = LaneTarget(("x",), 3)


def test_each_lane_has_its_own_record() -> None:
    def build(builder: Builder, x: int, one: int, two: int) -> tuple[int, ...]:
        return _checked_read(builder, x, one), _checked_read(builder, x, two, name="y")

    one = np.array([[1.0, 2.0], [3.0, 6.0], [1.0, 1.0]])
    two = np.array([1.0, 9.0, 8.0])
    _, record, error = _run(build, X, one, two, target=LANES)
    np.testing.assert_array_equal(record.index, [-1, 0, 1])
    np.testing.assert_array_equal(record.element, [0, 1, 0])
    np.testing.assert_array_equal(record.details[:, 0], [0, 6, 8])
    assert str(error).endswith("'x' index 6 not in 1..3 in rule r (lane 1)")


def test_lanes_without_a_fault_and_checks_all_lanes_share() -> None:
    _, record, error = _run(_checked_read, X, np.ones(3), target=LANES)
    assert record.details.shape == (3, 4)
    np.testing.assert_array_equal(record.index, [-1, -1, -1])
    assert error is None
    _, record, _ = _run(_checked_read, X, np.float64(4.0), target=LANES)
    np.testing.assert_array_equal(record.index, [0, 0, 0])
    np.testing.assert_array_equal(record.details[:, 0], [4, 4, 4])


def test_a_check_without_a_lane_axis_is_an_internal_error() -> None:
    with pytest.raises(ProgramError, match="no lane axis"):
        program_of(_checked_read, X, np.ones(2), target=LANES)


def test_a_check_can_show_only_so_many_integers() -> None:
    def shows(count: int, element_type: str):
        def build(builder: Builder, x: int) -> int:
            shown = builder.constant(1, element_type)
            builder.check("E", "r", builder.compare("less", x, x), [shown] * count, "")
            return x

        return build

    with pytest.raises(ProgramError, match="too many"):
        program_of(shows(5, "int64"), 1.0)
    with pytest.raises(ProgramError, match="not an int64"):
        program_of(shows(1, "float64"), 1.0)


# --------------------------------------------------------------------------- #
# Checks of loop bodies
# --------------------------------------------------------------------------- #


def _recurrence(builder: Builder, x: int, lag: int, first: int) -> int:
    """``y[k, m] = x[k] if k < first[m] else 2 * y[k - lag[m], m]`` over three
    columns. The loop carries the array, whether a read has failed, and the
    subscripts of the first that did."""
    count, columns = builder.shape_of(x)[0], builder.shape_of(lag)[0]
    row, integer, flag = (columns,), ValueType((), "int64"), ValueType((), "bool")
    grid = ValueType((count, columns))
    with builder.subblock([integer, grid, flag, integer, integer]) as body:
        counter, held, failed, failed_row, failed_column = body.own
        k = IntegerValue(counter)
        column = Affine.of(0, [(AxisPosition(0), 1)])
        source = Affine.of(0, [(k, 1), (IntegerValue(lag), -1)])
        zero = Affine(0)

        here = body.convert(body.add(PositionValue(Affine.of(0, [(k, 1)]), row)), "float64")
        is_base = body.compare("less", here, first)
        read = body.add(Gather(held, (source, column), ("error", "inside"), row))
        base = body.add(Gather(x, (Affine.of(0, [(k, 1)]),), ("inside",), ()))
        value = body.add(Select(is_base, base, body.binary("multiply", body.constant(2.0), read)))
        written = body.add(
            WriteBlock(held, body.add(Reshape(value, (1, columns))), (Affine.of(0, [(k, 1)]), zero))
        )

        # A cell is published when its row is above this one.
        lagging = body.add(PositionValue(source, row))
        unpublished = body.binary(
            "or",
            body.add(OutsideRange((source,), (count,), row)),
            body.compare("greater_equal", lagging, counter),
        )
        tripped = body.binary("and", unpublished, body.unary("not", is_base))
        # The first failing column is the least position that fails.
        beyond = body.constant(columns, "int64")
        place = body.add(Select(tripped, body.add(PositionValue(column, row)), beyond))
        at = body.add(Fold("minimum", place, beyond))
        clamped = Affine.of(0, [(IntegerValue(at), 1)])
        shown = body.add(Gather(lagging, (clamped,), ("clamp",), ()))
        block = body.close(
            [
                written,
                body.binary(
                    "or", failed, body.add(Fold("or", tripped, body.constant(False, "bool")))
                ),
                body.add(Select(failed, failed_row, shown)),
                body.add(Select(failed, failed_column, at)),
            ]
        )
    zero_int = builder.constant(0, "int64")
    initial = (
        builder.constant(np.zeros((count, columns))),
        builder.constant(False, "bool"),
        zero_int,
        zero_int,
    )
    result, failed, row_at, column_at = (
        builder.add(Sweep(count, initial, block, r)) for r in range(4)
    )
    shown = [
        builder.add(PositionValue(Affine.of(1, [(IntegerValue(v), 1)]), ()))
        for v in (row_at, column_at)
    ]
    builder.check(UNAVAILABLE, "observed y", failed, shown, "y[{0},{1}] is not available")
    return result


def test_a_check_in_a_loop_reports_the_first_failing_pass() -> None:
    x = np.arange(1.0, 7.0)

    def loop(lag, first):
        y = np.zeros((6, 3))
        for k in range(6):
            for m in range(3):
                y[k, m] = x[k] if k < first[m] else 2 * y[k - lag[m], m]
        return y

    lag, first = np.array([1, 2, 3]), np.array([1.0, 2.0, 3.0])
    value, _, error = _run(_recurrence, x, lag, first)
    np.testing.assert_array_equal(value["o0"], loop(lag, first))
    assert error is None

    # The second column first reads row -1 (row 0 for its author) at row 1; the
    # third fails too, but in a later pass.
    _, record, error = _run(_recurrence, x, lag, np.array([1.0, 1.0, 2.0]))
    assert record.index == 0
    assert error.code == UNAVAILABLE
    assert "y[0,2] is not available" in str(error)

    # A cell may not read itself.
    _, _, error = _run(_recurrence, x, np.array([1, 2, 0]), first)
    assert "y[4,3] is not available" in str(error)
