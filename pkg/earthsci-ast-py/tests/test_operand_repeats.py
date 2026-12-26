"""Operands without named axes: placed by position, repeated along an axis they
have one element on or leave out (esm-spec §4.3.4 rule 2), in each position a
right-hand side stands in. A literal array of a definition's own body is one; a
literal array bound to a parameter that is read as a value is refused (§9.6.11).
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from earthsci_ast.inline_tests import run_inline_tests
from earthsci_ast.parse import load_string
from earthsci_ast.structural_checks import StructuralValidationError

ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "tests" / "conformance" / "declared_shape_cover" / "fixtures"
COMPILERS = ("interpreter", "native")


def _results(document: Path | dict, compiler: str) -> list:
    text = json.dumps(document) if isinstance(document, dict) else document.read_text()
    return run_inline_tests(load_string(text), compiler=compiler)


@pytest.mark.parametrize("compiler", COMPILERS)
@pytest.mark.parametrize("name", sorted(p.stem for p in FIXTURES.glob("*_operand_[rfocb]*.esm")))
def test_an_operand_repeats(name: str, compiler: str) -> None:
    results = _results(FIXTURES / f"{name}.esm", compiler)
    assert results and all(r.passed for r in results), [r for r in results if not r.passed][:3]


def _op(op: str, *args: object, **fields: object) -> dict:
    return {"op": op, "args": list(args), **fields}


def _apply(name: str, **bindings: object) -> dict:
    return _op("apply_operator", name=name, bindings=bindings)


def _literal(value: list) -> dict:
    return _op("const", value=value)


OPERATORS = {
    "twice": {"params": ["x"], "body": _op("*", 2, "x")},
    "profile": {"params": [], "body": _literal([10, 20, 30, 40])},
    "inner": {"params": [], "body": _apply("twice", x=_literal([10, 20, 30, 40]))},
    "short": {"params": ["factor"], "body": _op("*", "factor", _literal([1, 2, 3]))},
    "scaled": {"params": ["factor"], "body": _op("*", "factor", _literal([10, 20, 30, 40]))},
}
GRID = {"i": {"from": "lat"}, "k": {"from": "lev"}}


def _document(position: str, value: object, expected: object) -> dict:
    """``u`` over 4 by 3 cells given ``value`` in ``position``. ``w`` is
    ``10 i + k``, and the scalar ``s`` starts at 1."""

    def unknown(**fields: object) -> dict:
        return {"type": "unknown", "units": "1", "shape": ["lat", "lev"], **fields}

    def rate(name: str) -> dict:
        return _op("D", name, wrt="t")

    def over_grid(expr: object) -> dict:
        return _op("faq", output_idx=["i", "k"], ranges=GRID, expr=expr)

    variables = {
        "w": unknown(),
        "u": unknown(default=0.0),
        "s": {"type": "unknown", "units": "1"},
    }
    equations = [
        {"lhs": "w", "rhs": over_grid(_op("+", _op("*", 10, "i"), "k"))},
        {"lhs": rate("s"), "rhs": 0.0},
        {"lhs": _op("ic", "s"), "rhs": 1.0},
    ]
    if position == "definition":
        variables["h"] = unknown()
        equations += [
            {"lhs": "h", "rhs": value},
            {"lhs": rate("u"), "rhs": over_grid(_op("index", "h", "i", "k"))},
        ]
    elif position == "tendency":
        equations.append({"lhs": rate("u"), "rhs": value})
    else:
        start = value if position == "initial" else _op("*", _op("ic", "s"), value)
        equations += [
            {"lhs": _op("ic", "u"), "rhs": start},
            {"lhs": rate("u"), "rhs": 0.0},
        ]
    assertions = [
        {"variable": f"u[{i},{k}]", "time": 1.0, "expected": expected(i, k)}
        for i in range(1, 5)
        for k in range(1, 4)
    ]
    test = {
        "id": "t",
        "time_span": {"start": 0, "end": 1},
        "tolerance": {"rel": 1e-9},
        "assertions": assertions,
    }
    return {
        "esm": "2.6.0",
        "metadata": {"name": "Operand"},
        "index_sets": {
            n: {"kind": "interval", "size": size} for n, size in (("lat", 4), ("lev", 3))
        },
        "models": {
            "M": {
                "operators": OPERATORS,
                "variables": variables,
                "equations": equations,
                "tests": [test],
            }
        },
    }


POSITIONS = ("definition", "tendency", "initial", "solved")


@pytest.mark.parametrize("compiler", COMPILERS)
@pytest.mark.parametrize("position", POSITIONS)
@pytest.mark.parametrize(
    "value",
    [
        _apply("twice", x=_literal([[7]])),
        _apply("twice", x=_literal([10, 20, 30, 40])),
        _apply("twice", x=_literal([[1, 2, 3]] * 4)),
        _apply("twice", x=_apply("profile")),
        _apply("inner"),
    ],
    ids=["one", "column", "full", "of_a_definition", "in_a_body"],
)
def test_a_literal_argument_read_as_a_value_is_refused(
    value: dict, position: str, compiler: str
) -> None:
    results = _results(_document(position, value, lambda i, k: 0.0), compiler)
    assert not any(r.passed for r in results)
    assert "array_shape_mismatch" in results[0].message
    assert "anonymous" in results[0].message


@pytest.mark.parametrize("compiler", COMPILERS)
@pytest.mark.parametrize("position", POSITIONS)
def test_a_literal_beside_an_elementwise_application_is_read_at_the_cell(
    position: str, compiler: str
) -> None:
    """``twice(w)`` lifts the equation, so the literal is read by position."""
    cases = {
        "in place": (
            _op("+", _apply("twice", x="w"), _literal([10, 20, 30, 40])),
            lambda i, k: 2.0 * (10 * i + k) + 10 * i,
        ),
        "of a definition": (
            _op("+", _apply("twice", x="w"), _apply("profile")),
            lambda i, k: 2.0 * (10 * i + k) + 10 * i,
        ),
        "inside the application": (
            _apply("scaled", factor="w"),
            lambda i, k: (10.0 * i + k) * 10 * i,
        ),
    }
    for what, (value, expected) in cases.items():
        results = _results(_document(position, value, expected), compiler)
        assert results and all(r.passed for r in results), (what, results[:2])


@pytest.mark.parametrize("compiler", COMPILERS)
@pytest.mark.parametrize("position", POSITIONS)
def test_a_short_operand_of_an_elementwise_application_is_refused(
    position: str, compiler: str
) -> None:
    for value in (
        _op("+", _apply("twice", x="w"), _literal([1, 2, 3])),
        _apply("short", factor="w"),
    ):
        document = _document(position, value, lambda i, k: 0.0)
        try:
            message = _results(document, compiler)[0].message
        except StructuralValidationError as e:  # loading refuses what it can see
            message = str([code for code, _ in e.findings])
        assert "array_shape_mismatch" in message


@pytest.mark.parametrize("compiler", COMPILERS)
@pytest.mark.parametrize("lifted", [False, True])
def test_reshape_repeats_by_position(compiler: str, lifted: bool) -> None:
    column = _op("reshape", _literal([10, 20, 30, 40]), shape=[4])
    value = _apply("offset", x="w") if lifted else _op("+", "w", column)
    doc = _document("tendency", value, lambda i, k: 20 * i + k)
    doc["models"]["M"]["operators"] = {"offset": {"params": ["x"], "body": _op("+", "x", column)}}
    results = _results(doc, compiler)
    assert results and all(r.passed for r in results), results[:2]


@pytest.mark.parametrize("compiler", COMPILERS)
def test_mixed_ranges_repeat_on_named_singleton(compiler: str) -> None:
    row = _op("faq", output_idx=["j", "k"], ranges={"j": {"from": "one"}, "k": [1, 3]}, expr="k")
    value = _op("+", _apply("twice", x="w"), row)
    doc = _document("tendency", value, lambda i, k: 2 * (10 * i + k) + k)
    doc["index_sets"]["one"] = {"kind": "interval", "size": 1}
    results = _results(doc, compiler)
    assert results and all(r.passed for r in results), results[:2]
