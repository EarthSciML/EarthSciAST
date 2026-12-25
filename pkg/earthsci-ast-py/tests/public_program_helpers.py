"""The ``native`` reference of the tests of the public right-hand side."""

from __future__ import annotations

import json
from pathlib import Path

import numpy as np
from array_program_helpers import assert_field

import earthsci_ast as esa

CONFORMANCE = Path(__file__).resolve().parents[3] / "tests" / "conformance"
PUBLIC_SUITE = CONFORMANCE / "public_rhs_program"
GRIDDED = PUBLIC_SUITE / "fixtures" / "forcing_2d_gridded.esm"

#: The one read outside an array in the suite's documents.
_BELOW = {"op": "index", "args": ["q", {"op": "-", "args": ["i", 1]}, "j"]}


def _written_out(node: object) -> object:
    """``node`` with the zero that ``q[0, j]`` reads written as a condition."""
    if node == _BELOW:
        first = {"op": "==", "args": ["i", 1]}
        inside = {"op": "max", "args": [{"op": "-", "args": ["i", 1]}, 1]}
        return {"op": "ifelse", "args": [first, 0.0, {"op": "index", "args": ["q", inside, "j"]}]}
    if isinstance(node, dict):
        return {key: _written_out(value) for key, value in node.items()}
    if isinstance(node, list):
        return [_written_out(value) for value in node]
    return node


class NativeReference:
    """The derivative of a document under ``native``, in a program's layout.

    A state read below its first element is 0 (CONFORMANCE_SPEC §5.5.5), and the
    NumPy compilers read the last element there. The reference is therefore built
    from a document with that condition written out.
    """

    def __init__(self, path: Path, program: esa.RhsProgram) -> None:
        self._document = _written_out(json.loads(path.read_text()))
        self._base = str(path.parent)
        self._program = program

    def problem(self, forcing: esa.ForcingSet | None, parameters: dict[str, float]):
        """The Problem that holds the data of ``forcing``, or its own."""
        slots = self._program.forcing_slots
        data = {
            slot.name: np.asarray(buffer).reshape(slot.shape, order="F")
            for slot, buffer in zip(slots, forcing.buffers if forcing else ())
        }
        return esa.esm_problem(
            self._document,
            (0.0, 1.0),
            compiler="native",
            p=parameters,
            const_arrays=data or None,
            base_path=self._base,
        )

    def derivative(self, problem, u: np.ndarray, t: float) -> np.ndarray:
        """The derivative of ``problem`` at ``u``, both in the program's layout."""
        y = np.empty(u.size)
        # The place in the Problem's state of each element of `u`.
        y[self._program.from_problem_state(np.arange(u.size)).astype(int)] = u
        return self._program.from_problem_state(problem.build.rhs_function(t, y))


def assert_same_fields(program, found: np.ndarray, expected: np.ndarray, tolerance: float) -> None:
    """Each variable agrees within ``tolerance`` of its own largest magnitude."""
    for block in program.state_layout:
        part = slice(block.offset, block.offset + int(np.prod(block.shape)))
        assert_field(found[part], expected[part], tolerance, block.name)
