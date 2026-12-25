import json
from unittest.mock import patch

import pytest
from conftest import FIXTURES_ROOT

from earthsci_ast import load_path, load_string
from earthsci_ast.validation import validate_text
from earthsci_ast.flatten import ShapeCoverError, _index_set_extents, flatten
from earthsci_ast.shape_cover import _span

FIXTURES = FIXTURES_ROOT / "conformance" / "declared_shape_cover" / "fixtures"


def test_flatten_checks_expanded_operator_axes():
    doc = json.loads((FIXTURES / "definition_foreign_set.esm").read_text())
    model = doc["models"]["DefinitionForeignSet"]
    eq = model["equations"][0]
    model["operators"] = {"grid": {"params": ["x"], "body": eq["rhs"]}}
    eq["rhs"] = {"op": "apply_operator", "args": [], "name": "grid", "bindings": {"x": 1}}
    with pytest.raises(ShapeCoverError) as error:
        flatten(load_string(json.dumps(doc)))
    assert error.value.code == "array_shape_mismatch"
    assert error.value.details["missing_index_set"] == "box"


@pytest.mark.parametrize("side", ["lhs", "rhs"])
def test_validate_solved_initial_shape(side):
    doc = json.loads((FIXTURES / "initial_condition_solved_long.esm").read_text())
    eq = doc["models"]["InitialConditionSolvedLong"]["equations"][3]
    if side == "lhs":
        eq["lhs"], eq["rhs"] = eq["rhs"], eq["lhs"]
    errors = validate_text(json.dumps(doc)).structural_errors
    assert ("array_shape_mismatch", f"/models/InitialConditionSolvedLong/equations/3/{side}") in [
        (e.code, e.path) for e in errors
    ]


def test_flatten_shares_extents_with_initial_placement():
    file = load_path(FIXTURES / "initial_condition_solved.esm")
    with patch("earthsci_ast.flatten._index_set_extents", wraps=_index_set_extents) as lookup:
        flatten(file)
    lookup.assert_called_once()


def test_stepped_cells_use_reached_endpoints():
    assert _span("i", {"i": [10, -3, 2]}, {}, True) == (4, 10)
    assert _span("i", {"i": [2, 3, 10]}, {}, True) == (2, 8)
