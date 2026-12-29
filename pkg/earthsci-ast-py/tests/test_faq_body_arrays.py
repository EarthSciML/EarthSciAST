"""An array in the ``expr`` or ``filter`` of a ``faq`` (esm-spec §4.3.1): what the
rewrite in ``faq_body_arrays`` leaves alone, shares and places. Values and refusals
under every compiler are in the ``array_expression_forms`` and ``build_refusals``
conformance tiers."""

from __future__ import annotations

from dataclasses import replace

import numpy as np
import pytest

from earthsci_ast.errors import SimulationError
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.faq_body_arrays import read_body_arrays
from earthsci_ast.flatten import flatten
from earthsci_ast.numpy_interpreter import EvalContext, eval_expr
from earthsci_ast.parse import load_document

LEV = {"from": "lev"}


def _op(op, *args):
    return ExprNode(op=op, args=list(args))


def _faq(output, ranges, expr, **fields):
    return ExprNode(op="faq", args=[], output_idx=output, ranges=ranges, expr=expr, **fields)


@pytest.fixture(scope="module")
def flat():
    shaped = {"units": "1", "shape": ["lev"]}
    doc = {
        "esm": "2.4.0",
        "metadata": {"name": "Arrays"},
        "index_sets": {"lev": {"kind": "interval", "size": 3}},
        "models": {
            "M": {
                "variables": {
                    "x": {"type": "parameter", "default": 1.0, **shaped},
                    "y": {"type": "unknown", **shaped},
                },
                "equations": [
                    {
                        "lhs": "y",
                        "rhs": {
                            "op": "faq",
                            "args": [],
                            "output_idx": ["i"],
                            "ranges": {"i": LEV},
                            "expr": {"op": "index", "args": ["x", "i"]},
                        },
                    }
                ],
            }
        },
    }
    return flatten(load_document(doc))


def _read(flat, rhs):
    return read_body_arrays(replace(flat, equations=[replace(flat.equations[0], rhs=rhs)]))


def _twice(symbol):
    return _faq([symbol], {symbol: LEV}, _op("*", 2.0, _op("index", "M.x", symbol)))


def test_a_system_without_such_arrays_is_returned_as_it_is(flat):
    assert read_body_arrays(flat) is flat


def test_the_array_is_read_at_the_output_index_once(flat):
    array = _twice("k")
    cell = _faq(["i"], {"i": LEV, "j": LEV}, _op("*", array, array))
    left, right = _read(flat, cell).equations[0].rhs.expr.args
    assert left is right
    assert (left.op, left.args) == ("index", [array, "i"])


@pytest.mark.parametrize(
    ("bounds", "position"),
    [
        ([1, 3], "i"),
        ([0, 2], _op("+", "i", 1)),
        ([2, 4], _op("+", _op("-", "i", 2), 1)),
        ([5, -2, 1], _op("+", _op("/", _op("-", "i", 5), -2), 1)),
    ],
)
def test_an_array_without_index_sets_is_read_at_the_position_of_the_cell(flat, bounds, position):
    literal = ExprNode(op="const", args=[], value=[1.0, 2.0, 3.0])
    cell = _faq(["i"], {"i": bounds}, _op("+", literal, "i"))
    assert _read(flat, cell).equations[0].rhs.expr.args[0].args == [literal, position]


@pytest.mark.parametrize(
    ("rhs", "code"),
    [
        (_faq([], {"j": LEV}, _twice("k")), "faq_array_body"),
        (_faq([], {"j": LEV}, 1.0, filter=_op(">", _twice("k"), 1.0)), "faq_array_body"),
        (_faq(["i", "j"], {"i": LEV, "j": LEV}, _twice("k")), "array_shape_mismatch"),
    ],
)
def test_an_array_without_an_element_is_refused(flat, rhs, code):
    with pytest.raises(SimulationError, match=code):
        _read(flat, rhs)


def test_concat_of_computed_arrays_is_read_at_the_cell(flat):
    array = _op("concat", _op("+", "M.x", 1), _op("*", "M.x", 2))
    cell = _faq(["i"], {"i": [1, 6]}, array)
    rhs = _read(flat, cell).equations[0].rhs
    ctx = EvalContext(
        state_layout={},
        state_shapes={},
        param_values={},
        input_arrays={"M.x": np.array([2.0, 3.0, 4.0])},
        observed_values={},
        y=np.array([]),
        t=0.0,
        index_sets={},
    )
    np.testing.assert_array_equal(eval_expr(rhs, ctx), [3, 4, 5, 4, 6, 8])
