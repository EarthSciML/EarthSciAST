#!/usr/bin/env python3
"""Check the exact Lean stoichiometry against the shared reaction corpus."""

import json
import subprocess
import tempfile
from decimal import Decimal
from fractions import Fraction
from pathlib import Path

FORMAL = Path(__file__).resolve().parents[1]
CORPUS = FORMAL.parent / "tests/conformance/reactions/species_order.json"

# Each vector conserves a nonzero sum across the case's active species.
WEIGHTS = {"reservoir_and_fractional": [1, 1, 0, 0], "reverse_alphabetical": [1, 1, 1]}


def rational(value):
    fraction = Fraction(value)
    return f"(({fraction.numerator} : ℚ) / {fraction.denominator})"


def array(items):
    return "#[" + ", ".join(items) + "]"


def emit(case, index):
    system = case["document"]["reaction_systems"][case["system"]]
    names = list(system["species"])
    species = f"Fin {len(names)}"
    reactions = f"Fin {len(system['reactions'])}"

    def side(terms):
        fields = (
            f"⟨{names.index(term['species'])}, {rational(term['stoichiometry'])}, by decide +kernel⟩"
            for term in terms or []
        )
        return "[" + ", ".join(fields) + "]"

    rows = [
        f"  | {j} => ⟨{side(reaction['substrates'])}, {side(reaction['products'])}⟩"
        for j, reaction in enumerate(system["reactions"])
    ]
    expected = array(array(map(rational, row)) for row in case["stoichiometric_matrix"])
    frozen = array(str(decl.get("constant", False)).lower() for decl in system["species"].values())
    checks = [
        f"def reactions{index} (j : {reactions}) : Reaction ({species}) :=",
        "  match j.val with",
        *rows,
        "  | _ => ⟨[], []⟩",
        f"def expected{index} : Array (Array ℚ) := {expected}",
        f"example : ∀ (i : {species}) (j : {reactions}),",
        f"    stoichiometry reactions{index} i j = (expected{index}[i.val]!)[j.val]! := by",
        "  intro i j",
        "  fin_cases i <;> fin_cases j <;> decide +kernel",
    ]
    if case["name"] in WEIGHTS:
        weights = array(map(rational, WEIGHTS[case["name"]]))
        checks.extend(
            [
                f"def reservoirs{index} (i : {species}) : Bool := {frozen}[i.val]!",
                f"def weights{index} (i : {species}) : ℚ := {weights}[i.val]!",
                f"example : checkConservation (tendencyMatrix reactions{index} reservoirs{index})",
                f"    weights{index} = true := by decide +kernel",
                f"example : checkConservation (tendencyMatrix reactions{index} reservoirs{index})",
                "    (fun i => if i.val = 0 then 1 else 0) = false := by decide +kernel",
            ]
        )
    return "\n".join(checks)


def main():
    cases = json.loads(CORPUS.read_text(encoding="utf-8"), parse_float=Decimal)["cases"]
    blocks = [
        "import Esm.Reactions.Stoichiometry\nimport Mathlib.Tactic.FinCases",
        "open Esm.Reactions",
    ]
    blocks.extend(emit(case, i) for i, case in enumerate(cases))
    with tempfile.TemporaryDirectory() as directory:
        proof = Path(directory) / "ReactionCases.lean"
        proof.write_text("\n\n".join(blocks) + "\n", encoding="utf-8")
        subprocess.run(["lake", "env", "lean", str(proof)], cwd=FORMAL, check=True)
    print(f"Lean reaction matrices and conservation checks passed for {len(cases)} cases")


if __name__ == "__main__":
    main()
