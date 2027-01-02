"""Maps, reductions and running folds of the array program."""

from __future__ import annotations

import numpy as np
import pytest
from array_program_helpers import (
    REDUCTION,
    assert_agrees_with_native,
    assert_field,
    document,
    faq,
    index,
    observed,
    op,
    problem,
    state,
)

from earthsci_ast.array_program.nodes import Fold, Scan
from earthsci_ast.structural_checks import StructuralValidationError

pytestmark = pytest.mark.usefixtures("jax")

X = {"i": "x"}
XY = {"i": "x", "j": "y"}
XX = {"i": "x", "j": "x"}


def u(subscript: object) -> dict:
    return index("u", subscript)


W_TIMES_U = op("*", index("w", "i", "j"), u("i"))

CASES = {
    "sum": ([], faq(u("i"), [], X)),
    "sum over two": ([], faq(W_TIMES_U, [], XY)),
    "matrix times vector": (["y"], faq(W_TIMES_U, ["j"], XY)),
    "greatest of a row": (["x"], faq(W_TIMES_U, ["i"], XY, semiring="max_product")),
    "least of a row": (["x"], faq(W_TIMES_U, ["i"], XY, semiring="min_sum")),
    "three symbols": (
        ["x"],
        faq(op("*", index("w", "i", "j"), u("q")), ["i"], {**XY, "q": "x"}),
    ),
    "nested": (
        [],
        faq(faq(W_TIMES_U, [], {"j": "y"}, semiring="max_product"), [], X),
    ),
    "stepped": ([], faq(op("*", "i", u("i")), [], {"i": [1, 2, 4]})),
    "stepped output": (["y"], faq(op("*", "i", u("i")), ["i"], {"i": [2, 1, 4]})),
    "descending output": (["x"], faq(op("*", "i", u("i")), ["i"], {"i": [4, -1, 1]})),
    "filter on values": (["x"], faq(u("j"), ["i"], XX, filter=op("<", u("j"), u("i")))),
    "filtered map": (["x"], faq(u("i"), ["i"], X, filter=op(">", u("i"), 1.0))),
    "prefix of a body with the output": (
        ["x"],
        faq(op("*", u("j"), u("i")), ["i"], XX, filter=op("<=", "j", "i")),
    ),
}


@pytest.mark.parametrize("case", CASES)
def test_reductions_agree_with_native(case: str) -> None:
    # Folds of at most 48 terms.
    shape, body = CASES[case]
    assert_agrees_with_native(document({"o": body}, shapes={"o": shape}), ["o"], REDUCTION)


def _nodes(body: dict, kind: type) -> int:
    program = problem(document(rhs=body)).build.program
    return sum(isinstance(node, kind) for node in program.body.nodes)


RUNNING = {
    "up to and with the cell": op("<=", "j", "i"),
    "before the cell": op("<", "j", "i"),
    "from the cell": op(">=", "j", "i"),
    "after the cell": op("<", "i", "j"),
}


@pytest.mark.parametrize("semiring", ["sum_product", "max_product"])
@pytest.mark.parametrize("window", RUNNING)
def test_a_running_fold_is_one_scan(window: str, semiring: str) -> None:
    # Folds of at most four terms.
    body = faq(u("j"), ["i"], XX, filter=RUNNING[window], semiring=semiring)
    assert _nodes(body, Scan) == 1
    assert _nodes(body, Fold) == 0
    matrix = faq(
        op("*", index("w", "q", "j"), u("q")),
        ["j", "i"],
        {"i": "x", "j": "y", "q": "x"},
        filter={
            **RUNNING[window],
            "args": ["q" if a == "j" else a for a in RUNNING[window]["args"]],
        },
        semiring=semiring,
    )
    given = document({"o": body, "m": matrix}, shapes={"o": ["x"], "m": ["y", "x"]})
    assert_agrees_with_native(given, ["o", "m"], REDUCTION)


def test_a_sum_is_folded_in_order_from_zero() -> None:
    """``1e16 + 1 - 1e16 + 1`` is 1 from left to right, 2 exactly and 0 from right
    to left, so the order shows in the result whatever the tolerance."""
    given = document({"up": faq(u("i"), [], X), "down": faq(u("i"), [], {"i": [4, -1, 1]})})
    y = state(given)
    y[:4] = [1e16, 1.0, -1e16, 1.0]
    for name in ("up", "down"):
        for compiler in ("jax", "native"):
            assert observed(problem(given, compiler), name, y) == 1.0


@pytest.mark.parametrize(
    ("semiring", "seed"),
    [("sum_product", 0.0), ("max_product", -np.inf), ("min_sum", np.inf), ("bool_and_or", 0.0)],
)
def test_a_reduction_without_terms_is_its_seed(semiring: str, seed: float) -> None:
    given = document(
        {
            "filtered": faq(u("i"), [], X, semiring=semiring, filter=op(">", u("i"), 100.0)),
            "empty": faq(u("i"), [], {"i": [3, 2]}, semiring=semiring),
        }
    )
    built, y = problem(given), state(given)
    assert observed(built, "filtered", y) == seed
    assert observed(built, "empty", y) == seed


def test_an_empty_output_axis_gives_an_empty_array() -> None:
    given = document(
        {"o": faq(op("*", index("w", 1, "j"), "e"), ["e"], {"e": "none", "j": "y"})},
        shapes={"o": ["none"]},
        sets={"none": {"kind": "interval", "size": 0}},
    )
    assert observed(problem(given), "o", state(given)).shape == (0,)


def _ragged_document(rows: list[int]) -> dict:
    """Rows of the cells of ``x``, with the members listed in ``members``."""
    width = max(rows)
    members = [[(c + k) % 4 + 1 if k < n else 0 for k in range(width)] for c, n in enumerate(rows)]
    term = u(index("members", "c", "k"))
    of_row = {"from": "edges", "of": ["c"]}
    return document(
        {
            "by_row": op(
                "faq", output_idx=["c"], ranges={"c": {"from": "x"}, "k": of_row}, expr=term
            ),
            "total": op("faq", output_idx=[], ranges={"c": {"from": "x"}, "k": of_row}, expr=term),
        },
        shapes={"by_row": ["x"]},
        sets={
            "width": {"kind": "interval", "size": width},
            "edges": {
                "kind": "ragged",
                "of": ["x"],
                "offsets": "lengths",
                "values": "members",
            },
        },
        arrays={"lengths": (rows, ["x"]), "members": (members, ["x", "width"])},
    )


def test_a_ragged_range_stops_at_the_length_of_its_row() -> None:
    # Sums of at most eight terms.
    rows = [3, 0, 1, 2]
    given = _ragged_document(rows)
    built, y = problem(given), state(given)
    expected = [sum(y[(c + k) % 4] for k in range(n)) for c, n in enumerate(rows)]
    assert_field(observed(built, "by_row", y), expected, REDUCTION)
    assert_field(observed(built, "total", y), sum(expected), REDUCTION)
    assert_agrees_with_native(given, ["by_row", "total"], REDUCTION)


def test_an_output_axis_needs_a_range() -> None:
    with pytest.raises(StructuralValidationError) as error:
        problem(document(rhs=faq(u("j"), ["i", "q"], XX)))
    assert any(
        code == "output_index_without_range" and "'q'" in message
        for code, message in error.value.findings
    )
