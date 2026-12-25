"""Regression tests for region matching and coverage at flatten."""

from copy import deepcopy
import importlib
import json
from unittest.mock import patch

import pytest
from conftest import CONFORMANCE_DIR

from earthsci_ast import flatten, load_string, region_cover
from earthsci_ast.expression import UnsupportedConstructError
from earthsci_ast.flatten import EquationCountMismatchError, normalize_indexed_definitions
from earthsci_ast.inline_tests import run_inline_tests


@pytest.mark.parametrize("bare", [False, True])
def test_individually_indexed_equations_match_in_linear_work(bare):
    n = 128
    doc = json.loads(
        (
            CONFORMANCE_DIR / "array_expression_forms/fixtures/compose_per_cell_regions.esm"
        ).read_text()
    )
    doc["index_sets"]["x"]["size"] = n
    for model, name in zip(doc["models"].values(), ("w", "A.w"), strict=True):
        model["equations"] = [
            {"lhs": {"op": "D", "args": [{"op": "index", "args": [name, i]}], "wrt": "t"}, "rhs": i}
            if not bare
            else {
                "lhs": {"op": "index", "args": [name, "k"]},
                "rhs": {
                    "op": "faq",
                    "args": [],
                    "output_idx": ["k"],
                    "ranges": {"k": [i, i]},
                    "expr": i,
                },
            }
            for i in range(1, n + 1)
        ]
    module = importlib.import_module("earthsci_ast.flatten")
    with patch.object(module, "same_cells", wraps=module.same_cells) as compare:
        flat = flatten(load_string(json.dumps(doc)))
    assert len(flat.equations) == n
    assert compare.call_count <= 2 * n


def test_translated_definition_becomes_integrated_state():
    doc = json.loads(
        (
            CONFORMANCE_DIR
            / "array_expression_forms/fixtures/compose_definition_with_derivative.esm"
        ).read_text()
    )
    a, b = doc["models"]["A"], doc["models"]["B"]
    b["variables"]["u"] = a["variables"]["v"]
    b["equations"][1]["lhs"] = deepcopy(a["equations"][0]["lhs"])
    b["equations"][1]["lhs"]["expr"]["args"][0]["args"][0] = "u"
    doc["coupling"][0]["translate"] = {"A.v": {"var": "B.u", "factor": 1.0}}
    results = run_inline_tests(load_string(json.dumps(doc)), compiler="interpreter")
    assert len(results) == 6 and all(result.passed for result in results), results


@pytest.mark.parametrize("shortfall", [0, 1])
def test_interleaved_strips_avoid_pairwise_intersections(shortfall):
    n = 1024
    stop = 2 * n - shortfall
    regions = [(region_cover._stepped(i, n, stop),) for i in range(n, 0, -1)]
    with patch.object(region_cover, "_first_overlap", side_effect=AssertionError):
        assert region_cover.cover_defect(regions, ((1, stop, 1),)) is None


def test_stepped_definitions_validate_before_evaluator_refusal():
    doc = json.loads(
        (
            CONFORMANCE_DIR / "broadcast_alignment/fixtures/split_definition_interleaved.esm"
        ).read_text()
    )
    flat = flatten(load_string(json.dumps(doc)))
    with pytest.raises(UnsupportedConstructError):
        normalize_indexed_definitions(flat)
    doc["models"]["SplitDefinitionInterleaved"]["equations"].pop()
    with pytest.raises(EquationCountMismatchError, match=r"w\[2\]"):
        flatten(load_string(json.dumps(doc)))
