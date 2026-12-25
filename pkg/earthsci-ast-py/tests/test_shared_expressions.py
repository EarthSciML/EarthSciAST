"""Equal expressions as one object, and what that saves in lowering."""

from __future__ import annotations

import pytest
from array_program_helpers import ALGEBRAIC, assert_agrees_with_native, document, index, op, problem

from earthsci_ast.array_program.expressions import LOWERERS
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.index_ranges import expand_range, index_values
from earthsci_ast.shared_expressions import SharedExpressions


def _sum(*args: object) -> ExprNode:
    return ExprNode("+", list(args))


def test_equal_expressions_become_one_object() -> None:
    shared = SharedExpressions()
    twice = _sum(_sum("x", 1), _sum("x", 1))
    found = shared.of(twice)
    assert found.args[0] is found.args[1]
    assert shared.of(_sum("x", 1)) is found.args[0]
    assert found == twice
    # A name or a number stands for itself.
    assert shared.of("x") == "x"


@pytest.mark.parametrize(
    ("one", "other"),
    [
        (_sum("x", 1), _sum("x", 1.0)),
        (_sum("x", 1), _sum("x", True)),
        (_sum("x", 0.0), _sum("x", -0.0)),
        (_sum("x", "y"), _sum("y", "x")),
        (_sum("x"), ExprNode("-", ["x"])),
        (
            ExprNode("faq", [], ranges={"i": [1, 2]}, expr="i", output_idx=["i"]),
            ExprNode("faq", [], ranges={"i": [1, 3]}, expr="i", output_idx=["i"]),
        ),
    ],
    ids=["float", "bool", "zero_sign", "order", "operator", "range"],
)
def test_expressions_that_differ_stay_apart(one: ExprNode, other: ExprNode) -> None:
    shared = SharedExpressions()
    assert shared.of(one) is not shared.of(other)


def _doubled(depth: int) -> dict:
    """A rule in which each level writes the one below it out twice."""
    e: object = index("u", "i")
    for level in range(depth):
        e = op("+", op("*", e, 0.25), op("*", e, 0.5 + level))
    return document(rhs=op("faq", output_idx=["i"], ranges={"i": {"from": "x"}}, expr=e))


def test_lowering_work_follows_the_distinct_expressions(jax, monkeypatch) -> None:
    calls = []
    for name in ("+", "*"):
        lowerer = LOWERERS[name]

        def counted(*args, _lowerer=lowerer):
            calls.append(1)
            return _lowerer(*args)

        monkeypatch.setitem(LOWERERS, name, counted)
    counts = []
    for depth in (5, 6, 7):
        calls.clear()
        problem(_doubled(depth))
        counts.append(len(calls))
    assert counts[0] > 0
    # Each level adds the same few operators, though it doubles what is written.
    assert counts[2] - counts[1] == counts[1] - counts[0]


def test_a_repeated_expression_has_its_value(jax) -> None:
    doubled = _doubled(4)["models"]["M"]["equations"][0]["rhs"]
    given = document({"y": doubled}, shapes={"y": ["x"]})
    assert_agrees_with_native(given, ["y"], ALGEBRAIC)


@pytest.mark.parametrize("spec", [[1, 4], [3, 1], [1, 3, 9], [1, 3, 8], [5, -2, 0], [2, -1, 3]])
def test_index_values_are_inclusive(spec: list[int]) -> None:
    start, step, stop = spec if len(spec) == 3 else (spec[0], 1, spec[1])
    wanted, value = [], start
    while (value <= stop) if step > 0 else (value >= stop):
        wanted.append(value)
        value += step
    assert expand_range(spec) == wanted
    assert len(index_values(spec)) == len(wanted)
