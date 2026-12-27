"""``index(e, s…)`` where ``e`` reads a loop symbol, under every compiler.

A whole-box tier holds a loop symbol, and any number computed from one, as an
array over the box. Such a number has no axes, and an array that combines one is
a different array at each cell, so neither may be read by position (esm-spec
§4.3.1, §4.3.3). The interpreter evaluates one cell at a time and is the oracle.
"""

from __future__ import annotations

import itertools
import json
from pathlib import Path

import pytest

from earthsci_ast import esm_problem, load_path, load_string
from earthsci_ast.cli.compiled_rhs_adapter import evaluate_rhs

pytest.importorskip("scipy")

STENCIL = (
    Path(__file__).resolve().parents[3]
    / "tests/conformance/range_restricted_rhs/fixtures/stencil_1d_centered.esm"
)


def _op(op, *args, **fields):
    return {"op": op, "args": list(args), **fields}


def _index(*args):
    return _op("index", *args)


def _over(symbol, expr):
    return _op("faq", output_idx=[symbol], ranges={symbol: {"from": "lev"}}, expr=expr)


def _document(rhs):
    state = {"type": "unknown", "shape": ["lev"]}
    parameter = {"type": "parameter", "shape": ["lev"]}
    return {
        "esm": "2.4.0",
        "metadata": {"name": "index_of_cell_value", "authors": ["test"]},
        "index_sets": {"lev": {"kind": "interval", "size": 3}},
        "models": {
            "M": {
                "variables": {
                    "x": {**parameter, "default": [1.5, 2.5, 3.5]},
                    "nb": {**parameter, "default": [2.0, 3.0, 1.0]},
                    "u": {**state, "default": 2.0},
                    "y": {**state, "default": 0.0},
                },
                "equations": [
                    {"lhs": _op("D", "u", wrt="t"), "rhs": 0.0},
                    {
                        "lhs": _op("ic", "u"),
                        "rhs": _over("k", _op("+", 3.0, _op("*", "k", "k"))),
                    },
                    {"lhs": _op("D", "y", wrt="t"), "rhs": _over("i", rhs)},
                ],
            }
        },
    }


def _loaded(rhs):
    return load_string(json.dumps(_document(rhs)))


def _outcome(rhs, compiler):
    """The derivative of ``y``, or the message of the refusal."""
    try:
        problem = esm_problem(_loaded(rhs), (0.0, 1.0), compiler=compiler)
        du = evaluate_rhs(_loaded(rhs), dict(problem.u0), compiler=compiler)
    except Exception as error:  # noqa: BLE001 - the refusal is what is compared
        return str(error)
    return [du[f"M.y[{i}]"] for i in (1, 2, 3)]


ARRAYS = {
    "parameter": _over("k", _index("x", "k")),
    "state": _over("k", _index("u", "k")),
    "bare": "x",
}
NUMBERS = {"symbol": "i", "parameter": _index("x", "i"), "state": _index("u", "i")}
SUBSCRIPTS = {
    "own": "i",
    "neighbour": _index("nb", "i"),
    "fixed": 2,
    "reversed": _op("-", 4, "i"),
    "above": _op("+", "i", 1),
    "below": _op("-", "i", 1),
    "halfway": _op("+", "i", 0.5),
}


def _combinations(a, n):
    yield "product", _op("*", a, n)
    yield "reversed", _op("-", n, a)
    yield "nested", _op("+", _op("exp", _op("-", n)), _op("*", a, _op("+", n, 1)))
    yield "branch", _op("ifelse", _op(">", "i", 1), _op("*", a, n), a)
    yield "within", _over("k", _op("*", _index(a, "k"), n))


ARRAY_CASES = {
    f"{a}-{n}-{name}": base
    for (a, array), (n, number) in itertools.product(ARRAYS.items(), NUMBERS.items())
    for name, base in _combinations(array, number)
}
_SCALED = _op("*", ARRAYS["parameter"], "i")
ARRAY_CASES |= {
    "vector-transpose": _op("transpose", _SCALED),
    "concat": _op("concat", _SCALED, _op("+", ARRAYS["state"], "i"), axis=0),
    "reshape": _op("transpose", _op("reshape", _SCALED, shape=[1, 3])),
    "reshape-row": _op("reshape", _op("concat", _SCALED, ARRAYS["state"], axis=0), shape=[2, 3]),
    "makearray": _op(
        "makearray", regions=[[[1, 2]], [[2, 3]]], values=["i", _op("*", 10.0, _index("x", "i"))]
    ),
}
NUMBER_CASES = {
    **NUMBERS,
    "sum": _op("+", "i", _index("x", "i")),
    "branch": _op("ifelse", _op(">", "i", 1), "i", 0.0),
    "gathered": _index("x", _index("nb", "i")),
    "reduction": _op(
        "faq",
        output_idx=[],
        ranges={"j": {"from": "lev"}},
        expr=_op("*", "i", _index("x", "j")),
    ),
}


@pytest.mark.parametrize("case", ARRAY_CASES)
def test_every_compiler_reads_the_reading_cells_own_array(case):
    for name, subscript in SUBSCRIPTS.items():
        subscripts = {"reshape": [subscript, 1], "reshape-row": [2, subscript]}
        rhs = _index(ARRAY_CASES[case], *subscripts.get(case, [subscript]))
        expected = _outcome(rhs, "interpreter")
        assert isinstance(expected, list), expected
        assert _outcome(rhs, "native") == expected, name


@pytest.mark.parametrize("compiler", ["interpreter", "native", "jax"])
@pytest.mark.parametrize("base", NUMBER_CASES.values(), ids=NUMBER_CASES)
def test_a_number_has_no_axes_to_subscript(base, compiler, request):
    if compiler == "jax":
        request.getfixturevalue("jax")
    for name in ("own", "neighbour", "fixed"):
        outcome = _outcome(_index(base, SUBSCRIPTS[name]), compiler)
        assert isinstance(outcome, str), (name, outcome)
        if compiler != "jax":
            assert "E_TREEWALK_INDEX_ON_SCALAR" in outcome


@pytest.mark.parametrize("compiler", ["interpreter", "native", "jax"])
def test_the_written_values(compiler, request):
    if compiler == "jax":
        request.getfixturevalue("jax")
    base = ARRAY_CASES["parameter-symbol-product"]
    assert _outcome(_index(base, _index("nb", "i")), compiler) == [2.5, 7.0, 4.5]
    assert _outcome(_index(base, 2), compiler) == [2.5, 5.0, 7.5]
    assert _outcome(_index(base, _op("+", "i", 1)), compiler) == [2.5, 7.0, 0.0]


def test_a_state_read_outside_its_extent_inside_a_cell_value_is_zero():
    """The stencil's first region reads ``u[0]`` at cell 1 (CONFORMANCE_SPEC §5.5.5);
    its last cell is the one-sided difference of the second region."""
    path = str(STENCIL)
    kappa = json.loads(STENCIL.read_text())["models"]["Stencil1D"]["variables"]["kappa"]["default"]
    u = {f"Stencil1D.u[{i}]": float(i) for i in range(1, 13)}
    du = evaluate_rhs(load_path(path), u, compiler="native")
    assert [du[name] for name in u] == pytest.approx([0.0] * 11 + [-kappa], abs=1e-14)


def test_captured_map_above_box_cap():
    import numpy as np

    from earthsci_ast.numpy_interpreter import EvalContext, eval_expr

    n = 2049
    inner = _over("k", _op("*", _index("x", "k"), "i"))
    rhs = _index(_op("+", inner, "i"), _index("nb", "i"))
    expr = _loaded(rhs).models["M"].equations[-1].rhs.expr
    cells = np.arange(1, n + 1, dtype=float)
    ctx = EvalContext(
        {},
        {},
        {},
        {},
        np.empty(0),
        0.0,
        locals={"i": cells},
        derived_rings={"x": cells, "nb": cells[::-1]},
        index_sets={"lev": {"kind": "interval", "size": n}},
    )
    np.testing.assert_array_equal(eval_expr(expr, ctx), (cells[::-1] + 1) * cells)


def test_cached_read_checks_each_faq_once_without_expanding(monkeypatch):
    import numpy as np

    from earthsci_ast import numpy_interpreter as interpreter

    rhs = _index(_op("*", ARRAYS["parameter"], "i"), "i")
    expr = _loaded(rhs).models["M"].equations[-1].rhs.expr
    cells = np.arange(1, 4, dtype=float)
    ctx = interpreter.EvalContext(
        {},
        {},
        {},
        {},
        np.empty(0),
        0.0,
        locals={"i": cells},
        derived_rings={"x": cells},
        index_sets={"lev": {"kind": "interval", "size": 3}},
    )
    interpreter.eval_expr(expr, ctx)
    read = expr._cell_read
    assert len(read.faqs) == 1
    monkeypatch.setattr(interpreter, "_expand_range", lambda spec: pytest.fail("expanded range"))
    assert read.holds(ctx)
    ctx.index_sets["lev"]["size"] = 4
    assert not read.holds(ctx)
