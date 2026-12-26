"""Observeds that read themselves at earlier positions, as ordered loops."""

from __future__ import annotations


import numpy as np
import pytest
from array_program_fixtures import (
    assert_fixture_agrees,
    build_of,
    const,
    document,
    faq,
    fixture_path,
    fixtures_of,
    observed,
)
from array_program_helpers import assert_field, index, op

from earthsci_ast import load_path
from earthsci_ast.array_program.nodes import Sweep
from earthsci_ast.sympy_bridge import SimulationError
from earthsci_ast.simulation_array import evaluate_rhs

UNAVAILABLE = "E_TREEWALK_RECUR_UNAVAILABLE"
RECURRENCES = fixtures_of("recurrence")
COMPILED = fixtures_of("compiled_rhs")
FIRST = op("<=", "k", 1)


def _previous(name: str = "s", lag: object = 1) -> dict:
    return index(name, op("-", "k", lag))


def _swept(body: object, size: int = 6, **variables: object) -> dict:
    definitions = {name: rhs for name, rhs in variables.items()}
    return document(
        {"z": size},
        {"s": ["z"], **{name: ["z"] for name in definitions}},
        {**definitions, "s": faq(body, "k", {"k": {"from": "z"}})},
    )


# --------------------------------------------------------------------------- #
# Conformance fixtures
# --------------------------------------------------------------------------- #


# Their tolerance is zero, which holds for a compiler that never merges a product
# and a sum into one rounding. This one is held to the algebraic class.
@pytest.mark.parametrize(
    "fixture_id", [name for name, f in RECURRENCES.items() if "expected_fault" not in f]
)
def test_recurrence_fixtures_agree_with_the_interpreter(jax, fixture_id: str) -> None:
    assert_fixture_agrees(fixture_path("recurrence", RECURRENCES[fixture_id]), 1e-13)


@pytest.mark.parametrize(
    "fixture_id", [name for name, f in RECURRENCES.items() if "expected_fault" in f]
)
def test_recurrence_fixtures_that_fault(jax, fixture_id: str) -> None:
    fixture = RECURRENCES[fixture_id]
    with pytest.raises(SimulationError, match=r"at cell \[0\] is not available") as caught:
        assert_fixture_agrees(fixture_path("recurrence", fixture), 0.0)
    assert caught.value.code == fixture["expected_fault"]["code"]


@pytest.mark.parametrize("fixture_id", ["recurrence_ladder_rhs", "recurrence_thomas_rhs"])
def test_recurrences_of_the_state_agree_with_native(jax, fixture_id: str) -> None:
    fixture = COMPILED[fixture_id]
    loaded = load_path(fixture_path("compiled_rhs", fixture))
    for probe in fixture["rhs_probes"]:
        found, expected = (
            evaluate_rhs(loaded, probe["state"], probe["t"], compiler=compiler)
            for compiler in ("jax", "native")
        )
        assert found.keys() == expected.keys()
        assert_field(list(found.values()), list(expected.values()), 1e-13)


# --------------------------------------------------------------------------- #
# Shapes of recurrence
# --------------------------------------------------------------------------- #


def test_cells_are_folded_in_order(jax) -> None:
    # 0.1 is inexact, so the sum in any other order has other bits.
    found = observed(_swept(op("ifelse", FIRST, 1e16, op("+", _previous(), 0.1 * 15))), "s")
    expected = [1e16]
    while len(expected) < 6:
        expected.append(expected[-1] + 1.5)
    np.testing.assert_array_equal(found, expected)


def test_a_cell_may_fold_a_window_of_earlier_cells(jax) -> None:
    window = faq(index("s", op("-", "k", "j")), "", {"j": [1, 3]}, filter=op("<", "j", "k"))
    found = observed(_swept(op("ifelse", FIRST, 1.0, window)), "s")
    np.testing.assert_array_equal(found, [1.0, 1.0, 2.0, 4.0, 7.0, 13.0])


def test_independent_axes_are_computed_together(jax) -> None:
    growth = np.array([1.0, 2.0, 3.0])
    step = op("*", index("c", "i"), index("s", "i", op("-", "k", 1)))
    source = document(
        {"x": 3, "z": 5},
        {"c": ["x"], "s": ["x", "z"]},
        {
            "c": const(growth),
            "s": faq(
                op("ifelse", FIRST, "u", step), "i k", {"i": {"from": "x"}, "k": {"from": "z"}}
            ),
        },
    )
    np.testing.assert_array_equal(observed(source, "s"), 2.0 * growth[:, None] ** np.arange(5))


def test_a_lag_may_be_read_from_data(jax) -> None:
    # The cells a filter picks are known, but which one depends on the pass.
    picked = faq(
        op("*", 2.0, index("s", op("-", "k", "j"))),
        "",
        {"j": [1, 5]},
        filter=op("==", "j", index("lag", "k")),
    )
    source = _swept(op("ifelse", FIRST, 1.0, picked), lag=const([1.0, 1.0, 2.0, 1.0, 3.0, 5.0]))
    np.testing.assert_array_equal(observed(source, "s"), [1.0, 2.0, 2.0, 4.0, 4.0, 2.0])


def test_a_lag_may_change_during_a_run(jax) -> None:
    # The state is 2, so each cell reads the one two before it.
    body = op("ifelse", op("<=", "k", 2), "k", op("+", 1.0, _previous(lag="u")))
    np.testing.assert_array_equal(observed(_swept(body), "s"), [1.0, 2.0, 2.0, 3.0, 3.0, 4.0])


def test_the_program_does_not_grow_with_the_loop(jax) -> None:
    def program(size: int):
        body = op("ifelse", FIRST, "u", op("+", _previous(), "u"))
        source = _swept(body, size)
        source["models"]["M"]["equations"][0]["rhs"] = index("s", size)
        return build_of(source).program

    small, large = program(5), program(500)
    assert len(small.body.nodes) == len(large.body.nodes)
    (short,) = {n.body for n in small.body.nodes if isinstance(n, Sweep)}
    (long,) = {n.body for n in large.body.nodes if isinstance(n, Sweep)}
    assert len(short.nodes) == len(long.nodes)


# --------------------------------------------------------------------------- #
# Cells that have no value yet
# --------------------------------------------------------------------------- #


def _rhs_reading(source: dict, cell: object) -> dict:
    source["models"]["M"]["equations"][0]["rhs"] = cell
    return source


def test_a_fault_names_the_variable_and_the_cell(jax) -> None:
    source = document(
        {"x": 2, "z": 4},
        {"s": ["x", "z"]},
        {
            "s": faq(
                op(
                    "ifelse",
                    op("or", op("<=", "k", 2), op("==", "i", 1)),
                    "k",
                    index("s", "i", op("-", "k", "u")),
                ),
                "i k",
                {"i": {"from": "x"}, "k": {"from": "z"}},
            )
        },
    )
    build = build_of(_rhs_reading(source, index("s", 2, 4)))
    np.testing.assert_array_equal(build.rhs_function(0.0, np.array([2.0])), [2.0])
    # Without a lag, the third pass is the first to read the cell it computes.
    with pytest.raises(SimulationError, match=r"'M\.s' at cell \[2,3\] is not available") as caught:
        build.rhs_function(0.0, np.array([0.0]))
    assert caught.value.code == UNAVAILABLE


def test_the_first_fault_of_the_loop_is_reported(jax) -> None:
    body = op("ifelse", FIRST, "u", _previous(lag="u"))
    build = build_of(_rhs_reading(_swept(body), index("s", 1)))
    # The second pass reads cell -1, and the third cell 0.
    with pytest.raises(SimulationError, match=r"at cell \[-1\]"):
        build.rhs_function(0.0, np.array([3.0]))


def test_a_read_a_false_guard_covers_does_not_fault(jax) -> None:
    # The lag is out of reach at the first cell, whose guard is a run-time value.
    guard = op("<", "k", "u")
    build = build_of(_rhs_reading(_swept(op("ifelse", guard, 1.0, _previous())), index("s", 6)))
    np.testing.assert_array_equal(build.rhs_function(0.0, np.array([2.0])), [1.0])
    with pytest.raises(SimulationError, match=r"at cell \[0\]"):
        build.rhs_function(0.0, np.array([1.0]))
