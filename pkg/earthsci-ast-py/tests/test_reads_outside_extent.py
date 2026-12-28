"""Reads outside the extent of an array (esm-spec §4.3.3, CONFORMANCE_SPEC §5.5.5).

A state, a computed array and a field refreshed during the run read 0 there, and
a const array raises ``E_TREEWALK_CONSTARRAY_OOB``, under every compiler and on
every route by which an array is read.
"""

from __future__ import annotations

import datetime
import json
import math
from collections.abc import Callable
from typing import Any

import numpy as np
import pytest

import earthsci_ast
from earthsci_ast import SimulationError, esm_problem, load_string, solve
from earthsci_ast import numpy_interpreter as ni
from earthsci_ast.esm_types import ExprNode


@pytest.fixture(params=["interpreter", "native", "jax"])
def compiler(request: pytest.FixtureRequest) -> str:
    if request.param == "jax":
        request.getfixturevalue("jax")
    return request.param


#: What each array holds: ten times the subscript, or 10 i + j for two axes.
ROW = [10.0, 20.0, 30.0, 40.0]
GRID = [[10.0 * i + j for j in range(1, 5)] for i in range(1, 4)]


def _op(name: str, *args: Any, **fields: Any) -> dict:
    return {"op": name, "args": list(args), **fields}


def _index(base: Any, *subscripts: Any) -> dict:
    return _op("index", base, *subscripts)


def _over(ranges: dict[str, str], body: Any, *output: str, **fields: Any) -> dict:
    return _op(
        "faq",
        output_idx=list(output),
        ranges={s: {"from": axis} for s, axis in ranges.items()},
        expr=body,
        **fields,
    )


class Refreshed:
    """A field read again at half the run, with the same values."""

    time_origin = datetime.datetime(2020, 1, 1)

    def __init__(self, values: list) -> None:
        self.values = np.array(values)

    def sample(self, t: float) -> np.ndarray:
        return self.values

    def refresh_times(self) -> list[datetime.datetime]:
        return [self.time_origin + datetime.timedelta(seconds=0.5)]

    def refresh(self, when: datetime.datetime) -> np.ndarray:
        return self.values


def _document(reads: dict[str, tuple[Any, tuple[str, ...]]], extra: list | None = None) -> dict:
    """``D(name) = rhs`` for each of ``reads``, beside the arrays they read."""
    data = {"type": "parameter", "update": {"kind": "data", "source": "src"}}
    variables: dict[str, dict] = {
        "u": {"type": "unknown", "shape": ["x"], "default": ROW},
        "v": {"type": "unknown", "shape": ["y", "x"], "default": GRID},
        "f": json.loads(json.dumps({**data, "shape": ["x"]})),
        "g": json.loads(json.dumps({**data, "shape": ["y", "x"]})),
        "f_fixed": {"type": "parameter", "shape": ["x"], "default": ROW},
        "o": {"type": "unknown", "shape": ["x"]},
        "c": {"type": "unknown", "shape": ["x"]},
        "s": {"type": "unknown", "default": 0.5},
    }
    for name in ("f", "g"):
        variables[name]["update"]["from"] = {"file_variable": name}
    row = {"i": "x"}
    cell = _index("v", "j", "i")
    equations = [
        (_op("D", "u", wrt="t"), _over(row, _op("*", 0.0, _index("u", "i")), "i")),
        (_op("D", "v", wrt="t"), _over({"j": "y", "i": "x"}, _op("*", 0.0, cell), "j", "i")),
        (_op("D", "s", wrt="t"), 0.0),
        ("o", _over(row, _op("+", _index("u", "i"), 0.0), "i")),
        ("c", {"op": "const", "args": [], "value": ROW}),
        *(extra or []),
    ]
    for name, (rhs, axes) in reads.items():
        variables[name] = {"type": "unknown", "default": 0.0}
        if axes:
            variables[name]["shape"] = list(axes)
        equations.append((_op("D", name, wrt="t"), rhs))
    return {
        "esm": earthsci_ast.SCHEMA_VERSION,
        "metadata": {"name": "Reads"},
        "index_sets": {
            "x": {"kind": "interval", "size": 4},
            "y": {"kind": "interval", "size": 3},
        },
        "data_sources": {"src": {"kind": "static", "source": {"url_template": "unused.parquet"}}},
        "models": {
            "M": {
                "variables": variables,
                "equations": [{"lhs": lhs, "rhs": rhs} for lhs, rhs in equations],
            }
        },
    }


def _problem(document: dict, compiler: str) -> Any:
    providers = {"M.f": Refreshed(ROW), "M.g": Refreshed(GRID)}
    text = json.dumps(document)
    return esm_problem(load_string(text), (0.0, 1.0), compiler=compiler, providers=providers)


def _final(document: dict, compiler: str) -> dict[str, np.ndarray]:
    """Every variable at t = 1, as an array over its cells."""
    found = solve(_problem(document, compiler))
    if found.retcode.name != "Success":
        raise SimulationError(found.message)
    values: dict[str, dict] = {}
    for label, series in zip(found.vars, np.asarray(found.y)):
        name, _, cell = label.removeprefix("M.").rstrip("]").partition("[")
        at = tuple(int(k) - 1 for k in cell.split(",")) if cell else ()
        values.setdefault(name, {})[at] = series[-1]
    arrays = {}
    for name, cells in values.items():
        arrays[name] = np.empty([max(axis) + 1 for axis in zip(*cells)])
        for at, value in cells.items():
            arrays[name][at] = value
    return arrays


def _check(
    reads: dict[str, tuple[Any, tuple[str, ...]]], expected: dict[str, Any], compiler: str
) -> None:
    found = _final(_document(reads), compiler)
    wrong = {
        name: (found[name].tolist(), expected[name])
        for name in reads
        if not np.allclose(found[name], expected[name], rtol=1e-12, atol=0.0)
    }
    assert not wrong


def _nearest(x: float) -> float:
    return math.copysign(math.floor(abs(x) + 0.5), x) if math.isfinite(x) else 0


def _at(values: list, *subscripts: float) -> float:
    for x in subscripts:
        n = _nearest(x)
        if not 1 <= n <= len(values):
            return 0.0
        values = values[int(n) - 1]
    return values


#: A subscript, and the number it is at loop position i. The state s is 0.5.
_ZERO = _op("*", 0.0, "s")
SUBSCRIPTS: dict[str, tuple[Any, Callable[[int], float]]] = {
    "above": (_op("+", "i", 1), lambda i: i + 1),
    "below": (_op("-", "i", 1), lambda i: i - 1),
    "wholly_above": (_op("+", "i", 7), lambda i: i + 7),
    "wholly_below": (_op("-", "i", 7), lambda i: i - 7),
    "reversed": (_op("-", 6, "i"), lambda i: 6 - i),
    "scaled": (_op("*", 2, "i"), lambda i: 2 * i),
    "halves": (_op("-", "i", 0.5), lambda i: i - 0.5),
    "upper_halves": (_op("+", "i", 0.5), lambda i: i + 0.5),
    "fixed": (5, lambda i: 5),
    "zero": (0, lambda i: 0),
    "state_above": (_op("+", "i", _op("*", 4.0, "s")), lambda i: i + 2),
    "state_below": (_op("-", "i", _op("*", 4.0, "s")), lambda i: i - 2),
    "state_half": (_op("+", "i", _op("-", "s", 1.0)), lambda i: i - 0.5),
    "state_alone": (_op("*", 10.0, "s"), lambda i: 5),
    "infinite": (_op("+", "i", _op("/", 1.0, _ZERO)), lambda i: math.inf),
    "minus_infinite": (_op("-", "i", _op("/", 1.0, _ZERO)), lambda i: -math.inf),
    "not_a_number": (_op("+", "i", _op("/", _ZERO, _ZERO)), lambda i: math.nan),
}
COMPUTED = _op("+", "u", 0.0)


@pytest.mark.parametrize("array", ["u", "f", "o", COMPUTED], ids=["u", "f", "o", "computed"])
def test_one_axis(array: Any, compiler: str) -> None:
    reads = {
        name: (_over({"i": "x"}, _index(array, subscript), "i"), ("x",))
        for name, (subscript, _) in SUBSCRIPTS.items()
    }
    expected = {
        name: [_at(ROW, number(i)) for i in range(1, 5)] for name, (_, number) in SUBSCRIPTS.items()
    }
    _check(reads, expected, compiler)


@pytest.mark.parametrize("array", ["v", "g"])
def test_two_axes(array: str, compiler: str) -> None:
    reads, expected = {}, {}
    for row in ("above", "below", "state_above", "state_below", "halves"):
        for column in ("above", "below", "state_above", "fixed"):
            (first, down), (second, across) = SUBSCRIPTS[row], SUBSCRIPTS[column]
            first = json.loads(json.dumps(first).replace('"i"', '"j"'))
            body = _over({"j": "y", "i": "x"}, _index(array, first, second), "j", "i")
            name = f"{row}_{column}"
            reads[name] = (body, ("y", "x"))
            expected[name] = [
                [_at(GRID, down(j), across(i)) for i in range(1, 5)] for j in range(1, 4)
            ]
    _check(reads, expected, compiler)


@pytest.mark.parametrize("array", ["u", "f", "o"])
def test_scalar_equations(array: str, compiler: str) -> None:
    subscripts = [
        (_op("ceil", _op("*", 4.0, "s")), 2),
        (_op("ceil", _op("*", 10.0, "s")), 5),
        (_op("floor", _ZERO), 0),
        (_op("-", _op("floor", _ZERO), 1.0), -1),
        ("s", 0.5),
        (_op("*", 9.0, "s"), 4.5),
        (_op("-", _op("*", 9.0, "s"), 0.001), 4.499),
        (_op("/", 1.0, _ZERO), math.inf),
        (_op("/", _ZERO, _ZERO), math.nan),
        (4, 4),
        (5, 5),
        (0, 0),
        (-1, -1),
    ]
    reads = {f"w{k}": (_index(array, s), ()) for k, (s, _) in enumerate(subscripts)}
    expected = {f"w{k}": _at(ROW, n) for k, (_, n) in enumerate(subscripts)}
    _check(reads, expected, compiler)


def test_contractions_past_the_extent(compiler: str) -> None:
    """The plain products of gathers, whose factors are sliced, not indexed."""

    def product(array: str) -> dict:
        ranges = {"i": {"from": "x"}, "k": [0, 6]}
        body = _op("*", _index(array, "k"), _index("u", "i"))
        return _op("faq", output_idx=["i"], ranges=ranges, expr=body)

    reads = {f"w_{array}": (product(array), ("x",)) for array in ("u", "f", "o")}
    _check(reads, dict.fromkeys(reads, [sum(ROW) * u for u in ROW]), compiler)


def test_rows_past_the_extent(compiler: str) -> None:
    ranges = [[0, 3], [3, 6], [5, 8], [-3, 0], [2, -1, -1]]
    reads, expected = {}, {}
    for k, spec in enumerate(ranges):
        row = _op("faq", output_idx=["k"], ranges={"k": spec}, expr=_index("u", "k"))
        reads[f"w{k}"] = (_over({"i": "x"}, _index(row, "i"), "i"), ("x",))
        step = spec[1] if len(spec) == 3 else 1
        expected[f"w{k}"] = [_at(ROW, spec[0] + step * i) for i in range(4)]
    _check(reads, expected, compiler)


def test_an_observed(compiler: str) -> None:
    document = _document(
        {"w": (_over({"i": "x"}, _index("shifted", "i"), "i"), ("x",))},
        [("shifted", _over({"i": "x"}, _index("u", _op("+", "i", 1)), "i"))],
    )
    document["models"]["M"]["variables"]["shifted"] = {"type": "unknown", "shape": ["x"]}
    found = _final(document, compiler)
    np.testing.assert_allclose(found["w"], [20.0, 30.0, 40.0, 0.0])


@pytest.mark.parametrize("shift", [1, -1])
@pytest.mark.parametrize("array, fails", [("f", False), ("f_fixed", True), ("c", True)])
def test_an_initial_condition(array: str, fails: bool, shift: int, compiler: str) -> None:
    start = _over({"i": "x"}, _index(array, _op("+", "i", shift)), "i")
    still = _over({"i": "x"}, _op("*", 0.0, "i"), "i")
    document = _document({"w": (still, ("x",))}, [(_op("ic", "w"), start)])
    if fails:
        with pytest.raises(Exception, match="E_TREEWALK_CONSTARRAY_OOB"):
            _final(document, compiler)
        return
    expected = [_at(ROW, i + shift) for i in range(1, 5)]
    np.testing.assert_allclose(_final(document, compiler)["w"], expected)


@pytest.mark.parametrize("form", ["above", "below", "state_above", "infinite", "not_a_number"])
@pytest.mark.parametrize("array", ["f_fixed", "c"])
def test_a_const_array_still_fails(array: str, form: str, compiler: str) -> None:
    read = _over({"i": "x"}, _index(array, SUBSCRIPTS[form][0]), "i")
    with pytest.raises(Exception, match="E_TREEWALK_CONSTARRAY_OOB|compiler_refused_rule"):
        _final(_document({"w": (read, ("x",))}), compiler)


def test_infinite_vector_subscript_reads_zero() -> None:
    with np.errstate(invalid="raise"):
        result = ni._gather_index(np.array(ROW), [np.array([2.0, np.inf, 1.0])])
    np.testing.assert_array_equal(result, [20.0, 0.0, 10.0])


def test_loop_subscripts_are_located_once(monkeypatch: pytest.MonkeyPatch) -> None:
    """Later calls neither find nor test the positions that loop symbols give."""
    located = []
    locate = ni._array_positions
    monkeypatch.setattr(ni, "_array_positions", lambda *a: located.append(a) or locate(*a))
    read = ni._compile_expr(ExprNode(op="index", args=["u", ExprNode(op="+", args=["i", 1])]))
    ctx = ni.EvalContext(
        state_layout={"u": slice(0, 4)},
        state_shapes={"u": (4,)},
        param_values={},
        observed_values={},
        y=np.array(ROW),
        t=0.0,
    )
    for cells, expected in [([1, 2, 3], ROW[1:]), ([2, 3, 4], [30.0, 40.0, 0.0])] * 3:
        with ni._bound_index_box(ctx, ["i"], [cells]):
            assert read(ctx).tolist() == expected
    assert len(located) == 2

    ctx.const_array_names = frozenset({"u"})
    for mode, last in [("periodic", 10.0), ("clamp", 40.0)] * 3:
        ctx.const_array_boundaries = {"u": [mode]}
        with ni._bound_index_box(ctx, ["i"], [[2, 3, 4]]):
            assert read(ctx).tolist() == [30.0, 40.0, last]
    assert len(located) == 4


def test_a_ragged_row_past_the_lengths_is_empty() -> None:
    """The length of a row outside the array of lengths reads as 0, unless that
    array is a const array, which fails."""
    sets = {"near": {"kind": "ragged", "of": ["i"], "offsets": "count", "values": "cells"}}
    rows = ExprNode(
        op="faq",
        args=[],
        output_idx=["i"],
        ranges={"i": [0, 4], "k": {"from": "near", "of": ["i"]}},
        expr="k",
        reduce="+",
    )
    lengths = np.array([1.0, 2.0, 3.0])

    def context(**fields: Any) -> ni.EvalContext:
        return ni.EvalContext(
            state_layout={},
            state_shapes={},
            param_values={},
            observed_values={},
            y=np.zeros(0),
            t=0.0,
            index_sets=sets,
            input_arrays={"count": lengths},
            **fields,
        )

    np.testing.assert_array_equal(ni.eval_expr(rows, context()), [0.0, 1.0, 3.0, 6.0, 0.0])
    with pytest.raises(ni.ConstArrayOutOfRangeError, match="E_TREEWALK_CONSTARRAY_OOB"):
        ni.eval_expr(rows, context(const_array_names=frozenset({"count"})))
