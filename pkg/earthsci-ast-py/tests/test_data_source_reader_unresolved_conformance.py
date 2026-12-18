"""Manifest-driven adapter for ``tests/conformance/data_source_reader_unresolved``.

``providers_from_document`` refuses a data source it builds when it declares
no reader and none is inferred from its location's extension (esm-spec §8.1.1,
§9.6.6). Reader selection precedes the optional EarthSciIO import.
"""

from __future__ import annotations

import json
import pathlib

import pytest

from earthsci_ast import load_path, to_json
from earthsci_ast.data_sources.esio_provider import providers_from_document, reader_format
from earthsci_ast.error_handling import ERROR_CODES
from earthsci_ast.errors import DataSourceReaderUnresolvedError

CATEGORY_DIR = (
    pathlib.Path(__file__).resolve().parents[3]
    / "tests"
    / "conformance"
    / "data_source_reader_unresolved"
)
MANIFEST = json.loads((CATEGORY_DIR / "manifest.json").read_text())
CASES = MANIFEST["cases"]
INFERENCE = MANIFEST["inference"]


def test_the_code_is_registered():
    code = MANIFEST["code"]
    assert code == ERROR_CODES.DATA_SOURCE_READER_UNRESOLVED == DataSourceReaderUnresolvedError.code


@pytest.mark.parametrize("case", CASES, ids=[c["id"] for c in CASES])
def test_case(case, tmp_path):
    path = CATEGORY_DIR / case["path"]
    doc = json.loads(to_json(load_path(path)) if case.get("load") else path.read_text())

    def build():
        return providers_from_document(
            doc, cache_root=str(tmp_path / "cache"), loaders=case["loaders"]
        )

    if case["expect"] == "refuse":
        with pytest.raises(DataSourceReaderUnresolvedError) as err:
            build()
        assert err.value.source == case["source"]
        assert MANIFEST["code"] in str(err.value)
        assert case["source"] in str(err.value)
    elif case["expect"] == "providers":
        pytest.importorskip("earthsciio")
        assert sorted(build()) == sorted(case["providers"])
    else:
        assert case["expect"] == "no_providers"
        assert build() == {}


@pytest.mark.parametrize("entry", INFERENCE, ids=[e["url_template"] for e in INFERENCE])
def test_reader_inference(entry):
    assert reader_format(entry.get("metadata"), entry["url_template"]) == entry["reader"]
