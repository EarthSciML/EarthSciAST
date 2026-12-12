#!/usr/bin/env python3
"""Check the Lean scalar flattener on shared ESM fixtures."""

from __future__ import annotations

import argparse
import json
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TESTS = ROOT / "tests"
DEFAULT_ADAPTER = ROOT / "formal/.lake/build/bin/esm-lean"


def flatten(adapter, fixture):
    result = subprocess.run(
        [adapter, "flatten", TESTS / fixture], capture_output=True, check=False, timeout=60
    )
    if result.returncode:
        raise AssertionError(f"{fixture}: {result.stderr.decode().strip()}")
    return json.loads(result.stdout)


def check_reaction_mount(adapter):
    directory = "conformance/toplevel_reaction_system_ref"
    mounted = flatten(adapter, f"{directory}/basic.esm")
    inline = flatten(adapter, f"{directory}/basic_inline.esm")
    assert mounted == inline, "mounted and inline documents flattened differently"
    assert list(mounted["state_variables"]) == ["Host.y", "Chem.A", "Chem.B"]
    assert list(mounted["parameters"]) == ["Chem.k"]
    assert [eq["lhs"]["args"][0] for eq in mounted["equations"]] == [
        "Host.y",
        "Chem.A",
        "Chem.B",
    ]


def check_reaction_parameter_updates(adapter):
    fixture = "valid/reaction_system_only.esm"
    authored = json.loads((TESTS / fixture).read_bytes())["reaction_systems"]["PureChemistry"]
    flat = flatten(adapter, fixture)
    assert list(flat["state_variables"]) == [
        f"PureChemistry.{name}" for name in authored["species"]
    ]
    assert list(flat["parameters"]) == [f"PureChemistry.{name}" for name in authored["parameters"]]
    updated = {
        f"PureChemistry.{name}": var["update"]
        for name, var in authored["parameters"].items()
        if "update" in var
    }
    assert list(flat["discrete_parameters"]) == list(updated)
    fields = flat["loader_fields"]
    assert [field["name"] for field in fields] == list(updated)
    for field in fields:
        name = field["name"]
        assert flat["parameters"][name]["update"] == updated[name]
        assert field["owner"] == "PureChemistry"
        assert field["source"] == updated[name]["source"]
        assert field["file_variable"] == updated[name]["from"]["file_variable"]
    ozone = next(eq for eq in flat["equations"] if eq["lhs"]["args"] == ["PureChemistry.O3"])
    assert '"PureChemistry.jO3"' in json.dumps(ozone["rhs"])


def check_shared_case(adapter, case_id):
    corpus = json.loads((TESTS / "conformance/flatten/cases.json").read_bytes())["cases"]
    expected = next(case for case in corpus if case["id"] == case_id)
    flat = flatten(adapter, expected["fixture"])
    assert flat["system_kind"] == expected["system_kind"]
    assert flat["independent_variables"] == expected["independent_variables"]
    for key in ("state_variables", "parameters", "observed_variables"):
        assert list(flat[key]) == [item["name"] for item in expected[key]], key
    assert len(flat["equations"]) == expected["equation_count"]
    for got, want in zip(flat["equations"], expected["equations"], strict=True):
        for key in ("lhs", "rhs", "source_system"):
            assert got[key] == want[key], (
                f"{want['lhs']} {key}: expected {want[key]}, got {got[key]}"
            )
        contributions = [
            {"rhs": term["expr"], "origins": term["origins"]} for term in got["contributions"]
        ]
        assert contributions == want["contributions"], f"{want['lhs']} contributions"


def check_reaction_forms(adapter):
    corpus = json.loads((TESTS / "conformance/reactions/lowering_form.json").read_bytes())
    for case in corpus["cases"]:
        if case["lifted"]:
            continue
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory) / f"{case['name']}.esm"
            fixture.write_text(json.dumps(case["document"]), encoding="utf-8")
            flat = flatten(adapter, fixture)
        assert len(flat["equations"]) == len(case["flatten"]), case["name"]
        for got, want in zip(flat["equations"], case["flatten"], strict=True):
            lhs = {"op": "D", "args": [want["species"]], "wrt": "t"}
            assert got["lhs"] == lhs, case["name"]
            # A JSON integer and float compare equal in Python, but the lowering
            # contract also pins the literal kind.
            assert json.dumps(got["rhs"], sort_keys=True) == json.dumps(
                want["contribution"], sort_keys=True
            ), (case["name"], want["species"], got["rhs"])
            assert got["contributions"] == [
                {"expr": got["rhs"], "origins": [{"component": case["system"]}]}
            ], (case["name"], want["species"])


def check_expanded_transform_provenance(adapter):
    fixture = TESTS / "conformance/expression_templates/coupling_transform_expression/fixture.esm"
    document = json.loads(fixture.read_bytes())
    document["models"]["Sink"]["expression_templates"]["double_plus"]["body"] = "x"
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / fixture.name
        path.write_text(json.dumps(document), encoding="utf-8")
        flat = flatten(adapter, path)
    assert "Sink.F_in" in flat["observed_variables"]
    target = next(eq for eq in flat["equations"] if eq["lhs"] == "Sink.F_in")
    assert target["rhs"] == "Src.F"
    assert target["contributions"] == [{"expr": "Src.F", "origins": [{"coupling": 0}]}]


def check_coupled_mount(adapter):
    directory = "conformance/expression_templates/coupling_transform_rule_and_import"
    mounted = flatten(adapter, f"{directory}/mounted.esm")
    inline = flatten(adapter, f"{directory}/fixture.esm")
    assert mounted == inline, "mounting the receiver changed the flattened system"
    target = next(eq for eq in mounted["equations"] if eq["lhs"] == "Sink.F_in")
    assert target["contributions"] == [{"expr": target["rhs"], "origins": [{"coupling": 0}]}]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adapter", type=Path, default=DEFAULT_ADAPTER)
    args = parser.parse_args()
    check_reaction_mount(args.adapter)
    check_reaction_parameter_updates(args.adapter)
    check_reaction_forms(args.adapter)
    check_expanded_transform_provenance(args.adapter)
    check_coupled_mount(args.adapter)
    for case in (
        "autocatalytic_reaction",
        "term_provenance_variable_map",
        "variable_map_named_targets",
        "variable_map_subsystem_endpoints",
        "variable_bounds_coupled",
    ):
        check_shared_case(args.adapter, case)
    print("Lean scalar flattening conformance passed")


if __name__ == "__main__":
    main()
