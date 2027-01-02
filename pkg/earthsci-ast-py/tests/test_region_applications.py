"""A ``makearray`` region value is an array expression of its own: it takes each
array-valued region whole (esm-spec §4.3.2).

An operator applied to an array inside one is elementwise over its arguments'
index sets (§9.6.11), and named operands align there by index-set name (§4.3.4).
The expected numbers are the same model with every cell written out.
"""

from __future__ import annotations

import json

import numpy as np
import pytest

from earthsci_ast.elementwise_lift import ElementwiseLiftError, lift_elementwise_applications
from earthsci_ast.flatten import flatten
from earthsci_ast.parse import load_string
from earthsci_ast.problem import SimulationError, _rhs_of, esm_problem

P = np.array([0.9, 1.2, 1.7])
U = np.array([0.3, 0.5, 0.7])
R = np.array([0.7, 1.4, 2.3])
W = np.array([[0.1, 0.2, 0.25], [0.3, 0.4, 0.45], [0.5, 0.6, 0.65]])


def _op(op, *args, **fields):
    return {"op": op, "args": list(args), **fields}


def _app(name, **bindings):
    return _op("apply_operator", name=name, bindings=bindings)


def _faq(expr, *outputs, **ranges):
    return _op(
        "faq",
        output_idx=list(outputs),
        ranges={k: v if isinstance(v, list) else {"from": v} for k, v in ranges.items()},
        expr=expr,
    )


def _regions(*pairs):
    return _op("makearray", regions=[r for r, _ in pairs], values=[v for _, v in pairs])


def _wsum(c):
    return _app("wsum", tab="p", c=c)


X = [[1, 3]]
XY = [[1, 3], [1, 3]]
OPERATORS = {
    # reads `c` inside its own sum, `tab` whole
    "wsum": {"params": ["tab", "c"], "body": _faq(_op("*", _op("index", "tab", "i"), "c"), i="x")},
    # reads `f` both ways
    "ratio": {
        "params": ["f"],
        "body": _op("/", "f", _op("+", 1, _faq(_op("index", "f", "i"), i="x"))),
    },
    "twice": {"params": ["f"], "body": _op("*", 2, "f")},
    "framed": {"params": ["inner"], "body": _regions((X, 0.0), ([[2, 3]], "inner"))},
}


def _document(shape, equations, size_y=3):
    def parameter(value, *axes):
        return {"type": "parameter", "shape": list(axes), "default": value.tolist()}

    return {
        "esm": "2.4.0",
        "metadata": {"name": "region_applications"},
        "index_sets": {
            "x": {"kind": "interval", "size": 3},
            "y": {"kind": "interval", "size": size_y},
        },
        "models": {
            "M": {
                "operators": OPERATORS,
                "variables": {
                    "p": parameter(P, "x"),
                    "u": parameter(U, "x"),
                    "r": parameter(R[:size_y], "y"),
                    "w": parameter(W[:, :size_y], "x", "y"),
                    "z": {"type": "unknown", "shape": shape, "default": 0.0},
                },
                "equations": equations,
            }
        },
    }


def _tendency(rhs, shape, compiler, size_y=3):
    lhs = _op("D", "z", wrt="t")
    document = _document(shape, [{"lhs": lhs, "rhs": rhs}], size_y)
    rhs_fn, y0, _ = _rhs_of(esm_problem(document, (0.0, 1.0), compiler=compiler))
    return np.asarray(rhs_fn(0.0, np.asarray(y0, dtype=float)), dtype=float)


def _start(rhs, shape, compiler):
    document = _document(
        shape, [{"lhs": _op("ic", "z"), "rhs": rhs}, {"lhs": _op("D", "z", wrt="t"), "rhs": 0.0}]
    )
    return np.asarray(_rhs_of(esm_problem(document, (0.0, 1.0), compiler=compiler))[1], dtype=float)


S = P.sum()
ROW = np.zeros((3, 3))
ROW[1] = R * S
CASES = {
    "whole_array": (_regions((X, _wsum("u"))), ["x"], U * S),
    "per_cell": (
        _regions(([[1, 2]], _wsum(_op("index", "u", 2))), ([[3, 3]], _wsum(_op("index", "u", 3)))),
        ["x"],
        np.array([U[1], U[1], U[2]]) * S,
    ),
    "array_and_cell_regions": (
        _regions((X, _wsum("u")), ([[2, 2]], 9.0)),
        ["x"],
        np.array([U[0] * S, 9.0, U[2] * S]),
    ),
    "argument_read_both_ways": (_regions((X, _app("ratio", f="u"))), ["x"], U / (1 + U.sum())),
    "in_arithmetic": (
        _op("+", "p", _regions((X, _op("+", "u", _wsum("u"))))),
        ["x"],
        P + U + U * S,
    ),
    "computed_argument": (_regions((X, _wsum(_op("*", 2, "u")))), ["x"], 2 * U * S),
    "two_index_sets": (_regions((XY, _wsum("w"))), ["x", "y"], W * S),
    "arguments_over_different_sets": (
        _regions((XY, _wsum(_op("*", "w", "p")))),
        ["x", "y"],
        W * P[:, None] * S,
    ),
    "row": (_regions((XY, 0.0), ([[2, 2], [1, 3]], _wsum("r"))), ["x", "y"], ROW),
    "named_operands_without_an_application": (
        _regions((XY, _op("*", "w", "p"))),
        ["x", "y"],
        W * P[:, None],
    ),
    "named_operands_under_index": (
        _faq(_op("index", _op("*", "w", "p"), "i", "j"), "i", "j", i="x", j="y"),
        ["x", "y"],
        W * P[:, None],
    ),
}


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
@pytest.mark.parametrize("at", ["tendency", "initial"])
@pytest.mark.parametrize("case", CASES)
def test_a_region_value_is_the_array_it_denotes(case, at, compiler):
    rhs, shape, expected = CASES[case]
    got = (_tendency if at == "tendency" else _start)(rhs, shape, compiler)
    np.testing.assert_allclose(got, expected.ravel(), rtol=1e-13)


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
def test_index_sets_of_different_sizes(compiler):
    """Equal sizes hide a transposition as a wrong number; unequal ones do not."""
    rhs = _regions(([[1, 3], [1, 2]], _wsum(_op("*", "w", "p"))))
    got = _tendency(rhs, ["x", "y"], compiler, size_y=2)
    np.testing.assert_allclose(got, (W[:, :2] * P[:, None] * S).ravel(), rtol=1e-13)


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
def test_a_parameter_that_is_a_region_value_is_taken_whole(compiler):
    """A definition may take the array for a region as an argument, as a stencil's
    frame takes its interior. The ``makearray`` reads it whole, so it may be over
    inline intervals, like any region value."""
    interior = _faq(_op("index", "u", "k"), "k", k=[2, 3])
    got = _tendency(_app("framed", inner=interior), ["x"], compiler)
    np.testing.assert_allclose(got, [0.0, U[1], U[2]], rtol=0)


def test_an_anonymous_argument_read_as_a_value_is_refused():
    """§9.6.11: "An anonymous array ... has no index sets, so nothing says which
    element each cell reads"; a region value is no exception."""
    argument = _faq(_op("index", "u", "k"), "k", k=[1, 3])
    document = _document(
        ["x"],
        [{"lhs": _op("D", "z", wrt="t"), "rhs": _regions((X, _app("twice", f=argument)))}],
    )
    with pytest.raises(ElementwiseLiftError, match="array_shape_mismatch"):
        esm_problem(document, (0.0, 1.0), compiler="interpreter")


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
@pytest.mark.parametrize("value", ["plain", "region"])
def test_an_initialization_equation_is_refused_not_summed(value, compiler):
    """The lift does not reach the initialization system (§11.4.3); the array left
    in the sum's body gave every cell one total under ``native``."""
    rhs = _wsum(_op("ic", "v"))
    document = _document(
        ["x"],
        [
            {"lhs": _op("D", "z", wrt="t"), "rhs": 0.0},
            {"lhs": _op("D", "v", wrt="t"), "rhs": 0.0},
            {"lhs": _op("ic", "v"), "rhs": "u"},
        ],
    )
    model = document["models"]["M"]
    model["variables"]["v"] = {"type": "unknown", "shape": ["x"]}
    model["initialization_equations"] = [
        {"lhs": _op("ic", "z"), "rhs": rhs if value == "plain" else _regions((X, rhs))}
    ]
    with pytest.raises(SimulationError, match="faq_bare_array_operand"):
        esm_problem(document, (0.0, 1.0), compiler=compiler)


def test_flattening_does_not_write_the_region_lift():
    """The flattened system is compared across bindings; the array a region value
    denotes is worked out at build, and only the value that needs it changes."""
    rhs = _regions((X, _wsum("u")), ([[2, 2]], 1.0))
    document = _document(["x"], [{"lhs": _op("D", "z", wrt="t"), "rhs": rhs}])
    flat = flatten(load_string(json.dumps(document)))
    written, number = flat.equations[0].rhs.values
    assert (written.op, written.output_idx, number) == ("faq", [], 1.0)
    lifted, number = lift_elementwise_applications(flat).equations[0].rhs.values
    assert [lifted.ranges[s] for s in lifted.output_idx] == [{"from": "x"}]
    assert number == 1.0


def test_stripped_algebraic_start_lifts_region_application():
    from earthsci_ast import stripped

    doc = _document(
        ["x"],
        [
            {"lhs": _op("ic", "z"), "rhs": _regions((X, _wsum("u")))},
            {"lhs": _op("*", 2, "z"), "rhs": "p"},
            {"lhs": _op("D", "v", wrt="t"), "rhs": 0.0},
        ],
    )
    doc["models"]["M"]["variables"]["v"] = {"type": "unknown", "default": 1.0}
    prob = esm_problem(doc, (0.0, 1.0), strip=["algebraic"])
    np.testing.assert_allclose(stripped(prob).z0, P.sum() * U)
