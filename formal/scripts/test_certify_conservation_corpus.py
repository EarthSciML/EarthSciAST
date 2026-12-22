#!/usr/bin/env python3
"""Exercise certify_conservation_corpus.py on a small corpus built here.

Checks that every system is found (top level, below a model inline, and below
a model through a local `ref`), that a file it cannot read or a
`reaction_systems` that is not an object fails the run unless the ledger
lists it, and that a ledger reason must match the refusal it excuses.
"""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("certify_conservation_corpus.py")

# A <-> B: A + B is conserved.
SYSTEM = {
    "species": {"A": {"default": 1.0}, "B": {"default": 0.0}},
    "parameters": {"k": {"default": 1.0}},
    "reactions": [
        {
            "id": "R1",
            "substrates": [{"species": "A", "stoichiometry": 1}],
            "products": [{"species": "B", "stoichiometry": 1}],
            "rate": "k",
        },
    ],
}


def document(**sections):
    return {"esm": "2.6.0", "metadata": {"name": "corpus"}, **sections}


def write(root, relative, content):
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content if isinstance(content, str) else json.dumps(content), encoding="utf-8")


def run(root, ledger):
    ledger_file = root.parent / "ledger.json"
    ledger_file.write_text(json.dumps({"refused": ledger}), encoding="utf-8")
    return subprocess.run(
        [sys.executable, SCRIPT, root, "--ledger", ledger_file],
        text=True,
        capture_output=True,
        check=False,
    )


def main():
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp) / "corpus"
        write(root, "top.esm", document(reaction_systems={"Chem": SYSTEM}))
        host = {"variables": {}, "equations": [], "subsystems": {"Inner": SYSTEM}}
        write(root, "nested.esm", document(models={"Host": host}))
        write(root, "lib/chem.esm", document(reaction_systems={"Mounted": SYSTEM}))
        mount = {"variables": {}, "equations": [], "subsystems": {"Gas": {"ref": "./lib/chem.esm"}}}
        write(root, "mounted.esm", document(models={"Air": mount}))
        write(
            root, "aliases/chem.esm",
            document(reaction_systems={"Alias": {"ref": "../lib/chem.esm"}}),
        )
        mount["subsystems"]["Gas"] = {"ref": "./aliases/chem.esm", "reaction_system": "Alias"}
        write(root, "aliased.esm", document(models={"Host": mount}))

        result = run(root, {})
        assert result.returncode == 0, result.stdout + result.stderr
        for key in (
            "top.esm#Chem",
            "nested.esm#Host.Inner",
            "mounted.esm#Air.Gas",
            "lib/chem.esm#Mounted",
            "aliases/chem.esm#Alias",
            "aliased.esm#Host.Gas",
        ):
            assert f"{key}: 2 species, 1 reactions: 1 conserved" in result.stdout, (
                key,
                result.stdout,
            )

        write(root, "broken.esm", "{ not json")
        write(root, "odd.esm", document(reaction_systems=["Chem"]))
        result = run(root, {})
        assert result.returncode == 1, result.stdout
        assert "broken.esm: not certified and not in the ledger" in result.stderr, result.stderr
        assert (
            "odd.esm: not certified and not in the ledger: reaction_systems is not an object"
            in (result.stderr)
        ), result.stderr

        excused = {
            "broken.esm": "cannot be read as JSON",
            "odd.esm": "reaction_systems is not an object",
        }
        result = run(root, excused)
        assert result.returncode == 0, result.stdout + result.stderr

        result = run(root, {**excused, "odd.esm": "some other reason"})
        assert result.returncode == 1, result.stdout
        assert "odd.esm: refusal changed: the ledger says 'some other reason'" in result.stderr, result.stderr

        result = run(root, {**excused, "top.esm#Chem": "refused for a reason"})
        assert result.returncode == 1, result.stdout
        assert "top.esm#Chem: certifies now; remove its ledger entry" in result.stderr, (
            result.stderr
        )
    print("certify_conservation_corpus checks passed")


if __name__ == "__main__":
    main()
