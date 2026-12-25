"""Build-time data of array programs: what is computed while a program is being
built, how often, and what happens when it fails."""

from __future__ import annotations

import numpy as np
import pytest
from array_program_fixtures import build_of, const, document, faq, observed
from array_program_helpers import index, op

from earthsci_ast.array_program import LoweringOptions, WholeDomain, lower_system
from earthsci_ast.array_program.constants import constant_variable, evaluate_constant, evaluate_rows
from earthsci_ast.array_program.expressions import Lowering
from earthsci_ast.array_program.nodes import Constant
from earthsci_ast.array_program.scope import Scope
from earthsci_ast.array_program.targets import plan_target
from earthsci_ast.compiler import CompilerRefusedRuleError
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.sympy_bridge import SimulationError

RANGE = {"i": {"from": "x"}}


def _chain() -> dict:
    """``c`` is data, ``d`` and ``e`` follow from it, ``f`` scales ``e`` by a
    parameter and ``g`` by the state."""
    return document(
        {"x": 4},
        {name: ["x"] for name in "cdefg"} | {"k": {"type": "parameter", "default": 3.0}},
        {
            "c": const([1.0, 2.0, 3.0, 4.0]),
            "d": faq(op("*", 2.0, index("c", "i")), "i", RANGE),
            "e": faq(op("+", index("d", "i"), index("d", op("-", 5, "i"))), "i", RANGE),
            "f": faq(op("*", "k", index("e", "i")), "i", RANGE),
            "g": faq(op("*", "u", index("e", "i")), "i", RANGE),
        },
    )


@pytest.fixture
def evaluator(jax):
    """The evaluator of the jax compiler, which notes each program it runs."""
    from earthsci_ast.jax_compiler.problem_build import evaluate_constants

    def run(program):
        run.programs.append(program)
        return evaluate_constants(program)

    run.programs = []
    return run


def _lowering(source: dict, evaluator) -> Lowering:
    prepared = build_of(source)._prepared
    return Lowering(prepared, plan_target(WholeDomain(), prepared), evaluator)


def test_observeds_no_run_can_change_are_computed_once_and_together(evaluator) -> None:
    prepared = build_of(_chain())._prepared
    options = LoweringOptions(derivatives=False, observeds=("M.d", "M.e", "M.f", "M.g"))
    program = lower_system(prepared, WholeDomain(), options, evaluator)
    assert len(evaluator.programs) == 1
    d, e, f, g = (program.body.nodes[output.value] for output in program.outputs)
    assert isinstance(d, Constant) and isinstance(e, Constant)
    # A parameter may change, so what it scales is not data of the program.
    assert not isinstance(f, Constant) and not isinstance(g, Constant)
    assert program.inputs.baked_parameters == ()


def test_values_agree_with_the_definitions(jax) -> None:
    np.testing.assert_array_equal(observed(_chain(), "e"), [10.0, 10.0, 10.0, 10.0])
    np.testing.assert_array_equal(observed(_chain(), "f"), [30.0, 30.0, 30.0, 30.0])
    np.testing.assert_array_equal(observed(_chain(), "g"), [20.0, 20.0, 20.0, 20.0])


def test_an_expression_is_computed_once(evaluator) -> None:
    lowering = _lowering(_chain(), evaluator)
    doubled = ExprNode(op="*", args=[2.0, "M.c"])
    for _ in range(2):
        np.testing.assert_array_equal(
            evaluate_constant(lowering, doubled, Scope()), [2.0, 4.0, 6.0, 8.0]
        )
    np.testing.assert_array_equal(constant_variable(lowering, "M.d"), [2.0, 4.0, 6.0, 8.0])
    constant_variable(lowering, "M.d")
    assert len(evaluator.programs) == 2


def test_rows_of_index_values_are_computed_together(evaluator) -> None:
    lowering = _lowering(_chain(), evaluator)
    rows = {"i": np.array([4, 1, 4])}
    read = ExprNode(op="index", args=["M.c", "i"])
    found = evaluate_rows(lowering, [read, "i"], rows, 3)
    np.testing.assert_array_equal(found, [[4.0, 1.0, 4.0], [4.0, 1.0, 4.0]])
    assert len(evaluator.programs) == 1


def test_a_parameter_a_value_depends_on_is_recorded(evaluator) -> None:
    lowering = _lowering(_chain(), evaluator)
    np.testing.assert_array_equal(constant_variable(lowering, "M.f"), [30.0] * 4)
    assert lowering.baked_parameters == {"M.k"}


@pytest.mark.parametrize(("name", "reads"), [("M.g", "the state 'M.u'"), ("t", "the time")])
def test_a_value_that_a_run_changes_is_refused(evaluator, name: str, reads: str) -> None:
    lowering = _lowering(_chain(), evaluator)
    with pytest.raises(CompilerRefusedRuleError, match=reads):
        constant_variable(lowering, name)


def _shifted_read(guard: object | None = None) -> dict:
    read = index("c", op("+", "i", 1))
    body = read if guard is None else op("ifelse", guard, read, 0.0)
    return document(
        {"x": 4},
        {"c": ["x"], "s": ["x"]},
        {
            "c": const([1.0, 2.0, 3.0, 4.0]),
            "s": faq(body, "i", RANGE),
        },
    )


def test_a_read_outside_data_fails_at_construction(jax) -> None:
    with pytest.raises(SimulationError, match="E_TREEWALK_CONSTARRAY_OOB.*index 5") as caught:
        build_of(_shifted_read())
    assert caught.value.code == "E_TREEWALK_CONSTARRAY_OOB"


def test_a_read_no_cell_takes_does_not_fail(jax) -> None:
    source = _shifted_read(op("<", "i", 4))
    np.testing.assert_array_equal(observed(source, "s"), [2.0, 3.0, 4.0, 0.0])
