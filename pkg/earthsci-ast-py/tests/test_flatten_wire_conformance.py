"""The flattened system on the wire (``tests/conformance/flatten_wire/``).

Each golden is the flattened system's canonical JSON: its equations and field
initial conditions with every elementwise application lifted (esm-spec §9.6.11)
and every declaration as it was. This binding expands references at load, so it
checks the ``golden`` form directly.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from earthsci_ast import flatten, load_path
from earthsci_ast.serialize import _serialize_expression

TIER = Path(__file__).resolve().parents[3] / "tests" / "conformance" / "flatten_wire"
CASES = json.loads((TIER / "cases.json").read_text())["cases"]


@pytest.mark.parametrize("case", CASES, ids=[c["name"] for c in CASES])
def test_the_flattened_system_is_the_golden(case):
    flat = flatten(load_path(TIER / case["fixture"]))
    variables = {**flat.state_variables, **flat.parameters, **flat.observed_variables}
    got = {
        "equations": [
            {"lhs": _serialize_expression(e.lhs), "rhs": _serialize_expression(e.rhs)}
            for e in flat.equations
        ],
        "field_ics": [
            {"target": name, "rhs": _serialize_expression(rhs)} for name, rhs in flat.field_ics
        ],
        "shapes": {n: None if v.shape is None else list(v.shape) for n, v in variables.items()},
    }
    want = json.loads((TIER / case["golden"]).read_text())
    assert got == want
