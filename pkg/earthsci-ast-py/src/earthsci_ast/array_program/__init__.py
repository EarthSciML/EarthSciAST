"""A compiler-neutral form of a model's equations: typed operations on whole
arrays, with every shape, range and refusal decided when it is built.

:func:`lower_system` turns a :class:`~earthsci_ast.prepared_system.PreparedSystem`
into an :class:`ArrayProgram`; an emitter turns that into code for one library.
Nothing here imports such a library.
"""

from __future__ import annotations

from .builder import Builder
from .equations import LoweringOptions, lower_system
from .nodes import ArrayProgram, ProgramError
from .show import show
from .targets import LaneTarget, Target, TileTarget, WholeDomain
from .verify import verify

__all__ = [
    "ArrayProgram",
    "Builder",
    "LaneTarget",
    "LoweringOptions",
    "ProgramError",
    "Target",
    "TileTarget",
    "WholeDomain",
    "lower_system",
    "show",
    "verify",
]
