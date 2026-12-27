"""The ``native`` reference of the tests of the public right-hand side."""

from __future__ import annotations

import json
from pathlib import Path

import numpy as np
from array_program_helpers import assert_field
from conftest import CONFORMANCE_DIR as CONFORMANCE

import earthsci_ast as esa

PUBLIC_SUITE = CONFORMANCE / "public_rhs_program"
GRIDDED = PUBLIC_SUITE / "fixtures" / "forcing_2d_gridded.esm"


class NativeReference:
    """The derivative of a document under ``native``, in a program's layout."""

    def __init__(self, path: Path, program: esa.RhsProgram) -> None:
        self._document = json.loads(path.read_text())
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
