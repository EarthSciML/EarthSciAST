#!/usr/bin/env python3
"""Exercise the conservation command on exact reaction cases and edge cases."""

import copy
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

FORMAL = Path(__file__).resolve().parents[1]
REPO = FORMAL.parent
ADAPTER = FORMAL / ".lake" / "build" / "bin" / "esm-lean"


def run(document_file, component=None, *, check=True):
    command = [ADAPTER, "certify", "conservation", document_file]
    if component is not None:
        command.append(component)
    # A built adapter uses the project toolchain even when the repository
    # root has no default Lean and the caller has not entered `lake env`.
    env = {key: val for key, val in os.environ.items() if key not in {"LEAN_PATH", "LEAN_SYSROOT"}}
    return subprocess.run(command, cwd=REPO, env=env, text=True, capture_output=True, check=check)


def check_corpus_driver(mounts, undeclared):
    driver = FORMAL / "scripts/certify_conservation_corpus.py"
    with tempfile.TemporaryDirectory() as temp:
        scratch = Path(temp)
        corpus = scratch / "corpus"
        corpus.mkdir()
        ledger = scratch / "ledger.json"
        report = scratch / "report.json"

        def audit(refused):
            ledger.write_text(json.dumps({"refused": refused}), encoding="utf-8")
            return subprocess.run(
                [sys.executable, driver, corpus, "--ledger", ledger, "--report", report],
                capture_output=True, text=True,
            )

        # Reuse the shared mount case and its leaf. Both are valid corpus entries.
        for file in ("basic.esm", "leaf.esm"):
            (corpus / file).write_bytes((mounts / file).read_bytes())
        result = audit({})
        assert result.returncode == 0, result.stderr
        mounted = next(
            entry for entry in json.loads(report.read_text()) if entry["system"] == "basic.esm#Chem"
        )
        assert (mounted["species"], mounted["reactions"], mounted["conserved"]) == (2, 1, 1), mounted

        broken = corpus / "malformed.esm"
        broken.write_text("{", encoding="utf-8")
        result = audit({})
        assert result.returncode == 1 and "malformed.esm: not certified and not in the ledger: cannot be read as JSON" in result.stderr, result
        assert "2 of 2 reaction systems certified" in result.stdout, result.stdout

        for path in corpus.iterdir():
            path.unlink()
        (corpus / undeclared.name).write_bytes(undeclared.read_bytes())
        component, = json.loads(undeclared.read_text())["reaction_systems"]
        key = f"{undeclared.name}#{component}"
        result = audit({key: "reaction 1 substrates: unknown species 'UndefinedSpecies'"})
        assert result.returncode == 0, result.stderr
        result = audit({key: "unsupported construct"})
        assert result.returncode == 1 and f"{key}: refusal changed" in result.stderr, result


def main():
    corpus = REPO / "tests/conformance/reactions/species_order.json"
    cases = {case["name"]: case for case in json.loads(corpus.read_text())["cases"]}
    stoichiometry = REPO / "tests/future/reactions/stoichiometric_matrix.json"
    source_sink = next(
        case["reaction_system"]
        for case in json.loads(stoichiometry.read_text())
        if case["description"].startswith("Source and sink reactions")
    )
    with tempfile.TemporaryDirectory() as temp:
        document_file = Path(temp) / "case.esm"

        def verify(document, component, species, basis, *, select=False):
            document_file.write_text(json.dumps(document), encoding="utf-8")
            output = run(document_file, component if select else None)
            assert json.loads(output.stdout) == {
                "component": component,
                "species": species,
                "reaction_count": len(document["reaction_systems"][component]["reactions"]),
                "basis": basis,
            }, output.stdout

        reservoir = cases["reservoir_and_fractional"]
        chain = cases["reverse_alphabetical"]
        frozen_and_conserved = [["1", "1", "0", "0"], ["0", "0", "0", "1"]]
        verify(
            reservoir["document"],
            "R",
            reservoir["species_declaration_order"],
            frozen_and_conserved,
        )
        verify(chain["document"], "Chain", ["Z", "Y", "X"], [["1", "1", "1"]], select=True)

        # Give the reservoir nonzero chemical stoichiometry. Its tendency row
        # is still zero, and its unit weight must survive.
        changed = copy.deepcopy(reservoir["document"])
        changed["reaction_systems"]["R"]["reactions"][0]["substrates"].append(
            {"species": "M", "stoichiometry": 0.25}
        )
        verify(changed, "R", reservoir["species_declaration_order"], frozen_and_conserved)

        def wrap(system):
            return {
                "esm": "2.4.0",
                "metadata": {"name": "certificates"},
                "reaction_systems": {"System": system},
            }

        verify(wrap(source_sink), "System", ["A"], [])
        verify(
            wrap({"species": {"Z": {}, "A": {}}, "parameters": {}, "reactions": []}),
            "System",
            ["Z", "A"],
            [["1", "0"], ["0", "1"]],
        )
        verify(wrap({"species": {}, "parameters": {}, "reactions": []}), "System", [], [])
        verify(
            wrap(
                {
                    "species": {"Z": {}, "A": {}},
                    "parameters": {},
                    "reactions": [
                        {
                            "id": "fractional",
                            "substrates": [{"species": "Z", "stoichiometry": 0.3}],
                            "products": [{"species": "A", "stoichiometry": 0.1}],
                            "rate": 1,
                        }
                    ],
                }
            ),
            "System",
            ["Z", "A"],
            [["1/3", "1"]],
        )

        # The first pivot comes from the last reaction, and the rank spans
        # more than one block of the inverse-minor certificate.
        names = [f"S{i}" for i in range(34)]
        chain_reactions = [
            {
                "id": f"step_{i}",
                "substrates": [{"species": names[i], "stoichiometry": 1}],
                "products": [{"species": names[i + 1], "stoichiometry": 1}],
                "rate": 1,
            }
            for i in [*range(1, len(names) - 1), 0]
        ]
        verify(
            wrap(
                {
                    "species": {name: {} for name in names},
                    "parameters": {},
                    "reactions": chain_reactions,
                }
            ),
            "System",
            names,
            [["1"] * len(names)],
        )

        ambiguous = copy.deepcopy(changed)
        ambiguous["reaction_systems"].update(chain["document"]["reaction_systems"])
        document_file.write_text(json.dumps(ambiguous), encoding="utf-8")
        rejected = run(document_file, check=False)
        assert rejected.returncode == 1 and "specify a component" in rejected.stderr
        rejected = run(document_file, "Unknown", check=False)
        assert rejected.returncode == 1 and "unknown reaction system" in rejected.stderr

    mounts = REPO / "tests/conformance/toplevel_reaction_system_ref"
    mounted = json.loads(run(mounts / "basic.esm", "Chem").stdout)
    inline = json.loads(run(mounts / "basic_inline.esm", "Chem").stdout)
    assert mounted == inline

    undeclared = REPO / "tests/invalid/reaction_undefined_species.esm"
    rejected = run(undeclared, check=False)
    assert rejected.returncode == 1 and "unknown species 'UndefinedSpecies'" in rejected.stderr
    check_corpus_driver(mounts, undeclared)

    expected = REPO / "tests/valid/reaction_system_only.esm"
    result = json.loads(run(expected).stdout)
    chemistry = json.loads(expected.read_text())["reaction_systems"]["PureChemistry"]
    assert result == {
        "component": "PureChemistry",
        "species": ["O", "O2", "O3", "NO", "NO2", "NO3", "N2O5", "HO2", "OH", "H2O2"],
        "reaction_count": len(chemistry["reactions"]),
        "basis": [
            ["1", "2", "3", "0", "1", "2", "3", "1", "0", "0"],
            ["-1/2", "-1", "-3/2", "0", "-1/2", "-1", "-3/2", "0", "1/2", "1"],
        ],
    }, result
    print("Lean conservation certificates passed on the shared reaction cases")


if __name__ == "__main__":
    main()
