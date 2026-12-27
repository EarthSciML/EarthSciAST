"""Regression tests for region matching and coverage at flatten."""

import importlib
import json
from unittest.mock import patch

import pytest
from conftest import CONFORMANCE_DIR

from earthsci_ast import flatten, load_string, region_cover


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


@pytest.mark.parametrize("shortfall", [0, 1])
def test_interleaved_strips_avoid_pairwise_intersections(shortfall):
    n = 1024
    stop = 2 * n - shortfall
    regions = [(region_cover._stepped(i, n, stop),) for i in range(n, 0, -1)]
    with patch.object(region_cover, "_first_overlap", side_effect=AssertionError):
        assert region_cover.cover_defect(regions, ((1, stop, 1),)) is None
