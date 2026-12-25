"""The buffers a program reads its time-varying inputs from."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass

import numpy as np

from ..array_program.nodes import ArrayProgram, ProgramError


@dataclass(frozen=True)
class ForcingSet:
    """One flat column-major buffer per forcing slot, in slot order. ``epoch``
    counts the replacements made since the first set."""

    buffers: tuple[np.ndarray, ...] = ()
    epoch: int = 0


def default_forcing(program: ArrayProgram, inputs: Mapping[str, np.ndarray]) -> ForcingSet:
    """The set filled from the arrays the program was built with, by name."""
    if program.inputs.forcing:
        raise ProgramError("no buffers for the forcing slots of a program")
    return ForcingSet()


def replace_forcing(forcing: ForcingSet, slot: int, buffer: np.ndarray) -> ForcingSet:
    """A new set with one buffer replaced and the next epoch."""
    raise ProgramError("a forcing buffer cannot be replaced")


def forcing_from_sample(program: ArrayProgram, slot: int, sample: np.ndarray) -> np.ndarray:
    """The buffer of one slot from an array in logical axis order."""
    raise ProgramError("a sample cannot be turned into a forcing buffer")
