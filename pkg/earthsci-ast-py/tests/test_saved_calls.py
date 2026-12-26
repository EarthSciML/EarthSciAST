"""What a save writes for a document edited after its load: the calls of what was
not edited, and every edit. Unedited documents are covered by the shared fixtures
of ``tests/conformance/round_trip`` and ``tests/conformance/flatten_wire``."""

from __future__ import annotations

import copy
import json
from dataclasses import replace
from typing import Any

import pytest

from earthsci_ast import load_document, to_json
from earthsci_ast.esm_types import EsmFile
from earthsci_ast.json_walk import ExpressionTemplateError


def _call(name: str, a: Any) -> dict[str, Any]:
    return {"op": "apply_operator", "args": [], "name": name, "bindings": {"a": a}}


def _sum(*args: Any) -> dict[str, Any]:
    return {"op": "+", "args": list(args)}


def _product(*args: Any) -> dict[str, Any]:
    return {"op": "*", "args": list(args)}


OPERATORS = {
    "half": {"defines": "half", "params": ["a"], "body": _product(0.5, "a")},
    "ident": {"defines": "ident", "params": ["a"], "body": "a"},
    "twice": {"defines": "twice", "params": ["a"], "body": _sum("a", "a")},
    # `a` as a range bound and as a `reshape` extent, where no call may stand.
    "sized": {
        "defines": "sized",
        "params": ["a"],
        "body": _product(
            2,
            {"op": "faq", "args": [], "output_idx": [], "ranges": {"i": [1, "a"]}, "expr": "i"},
        ),
    },
    "reshaped": {
        "defines": "reshaped",
        "params": ["a"],
        "body": _product(2, {"op": "reshape", "args": ["k"], "shape": ["a"]}),
    },
}


def _scoped(expression: Any) -> Any:
    """``expression``, over ``k``, as a coupling transform reads it: over ``N.o``."""
    return json.loads(json.dumps(expression).replace('"k"', '"N.o"'))


def _load(expression: Any) -> EsmFile:
    """A document with ``expression`` as an equation's right-hand side and, over
    ``N.o``, as a coupling transform."""
    return load_document(
        {
            "esm": "2.7.0",
            "metadata": {"name": "edited"},
            "models": {
                "M": {
                    "variables": {
                        "y": {"type": "unknown"},
                        "k": {"type": "parameter", "default": 2},
                    },
                    "operators": copy.deepcopy(OPERATORS),
                    "equations": [{"lhs": "y", "rhs": expression}],
                },
                "N": {
                    "variables": {"o": {"type": "unknown"}},
                    "equations": [{"lhs": "o", "rhs": 1}],
                },
            },
            "coupling": [
                {
                    "type": "variable_map",
                    "from": "N.o",
                    "to": "M.k",
                    "transform": _scoped(expression),
                }
            ],
        }
    )


def _saved(file: EsmFile) -> tuple[Any, Any, Any]:
    document = json.loads(to_json(file))
    model = document["models"]["M"]
    return model["equations"][0]["rhs"], document["coupling"][0]["transform"], model["operators"]


@pytest.mark.parametrize("value", [3, 3.0, 3.5])
def test_literal_call_round_trip(value):
    call = _call("ident", value)
    assert _saved(_load(call)) == (call, call, OPERATORS)


@pytest.mark.parametrize("inner", ["k", 3])
def test_calls_beside_and_inside_an_edited_expansion_are_kept(inner):
    file = _load(_sum(_call("half", "k"), _call("half", _call("ident", inner)), _call("ident", 3)))
    equation, entry = file.models["M"].equations[0], file.coupling[0]
    # In place, and by rebuilding the nodes around the edit.
    equation.rhs.args[1].args[0] = 0.25
    first, second, third = entry.transform.args
    second = replace(second, args=[0.25, *second.args[1:]])
    entry.transform = replace(entry.transform, args=[first, second, third])

    want = _sum(_call("half", "k"), _product(0.25, _call("ident", inner)), _call("ident", 3))
    assert _saved(file) == (want, _scoped(want), OPERATORS)


def test_an_expansion_is_written_as_it_stands_once_its_definition_changed():
    file = _load(_call("half", "k"))
    file.component_templates["models.M"]["half"]["body"]["args"][0] = 0.75
    assert _saved(file)[:2] == (_product(0.5, "k"), _product(0.5, "N.o"))


def test_deeply_shared_calls_are_saved_without_walking_their_expansion():
    nested: Any = "k"
    for _ in range(36):
        nested = _call("twice", nested)
    assert _saved(_load(nested)) == (nested, _scoped(nested), OPERATORS)


def test_bound_call_survives_variables_named_op_and_shape():
    bound = _call("half", 2)
    model = {
        "variables": {"op": {"type": "unknown"}, "shape": {"type": "unknown", "lb": bound}},
        "operators": copy.deepcopy(OPERATORS),
        "equations": [],
    }
    file = load_document({"esm": "2.7.0", "metadata": {"name": "bounds"}, "models": {"M": model}})
    assert json.loads(to_json(file))["models"]["M"]["variables"]["shape"]["lb"] == bound


@pytest.mark.parametrize(
    ("name", "size", "fields"),
    [
        ("sized", _call("ident", 3), {"ranges": {"i": [1, 3]}}),
        ("sized", _call("twice", 3), {"ranges": {"i": [1, _sum(3, 3)]}}),
        ("reshaped", _call("ident", 3), {"shape": [3]}),
    ],
)
def test_no_call_is_written_where_the_format_takes_none(name, size, fields):
    file = _load(_call(name, size))
    file.models["M"].equations[0].rhs.args[0] = 4
    operand = OPERATORS[name]["body"]["args"][1]
    assert _saved(file)[0] == _product(4, {**operand, **fields})
    load_document(json.loads(to_json(file)))


def test_expression_substituted_for_reshape_dimension_is_rejected():
    with pytest.raises(ExpressionTemplateError, match="reshape dimensions"):
        _load(_call("reshaped", _call("twice", 3)))
