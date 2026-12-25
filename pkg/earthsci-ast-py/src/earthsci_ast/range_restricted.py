"""The public right-hand side and its range restrictions: programs, forcing
sets, operator selection, tiles and lanes.

API_SPEC.md §5.8, "The public right-hand side" and "Range-restricted right-hand
sides". Python answers these for a Problem built with ``compiler="jax"``, from
:mod:`earthsci_ast.jax_compiler`. Under any other compiler each raises
``compiler_unavailable``, naming the call; none is answered by evaluating the
whole right-hand side and discarding the rest.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import Any

import numpy as np

from .compiler import CompilerUnavailableError
from .jax_compiler import element_reads as _element_reads
from .jax_compiler import forcing as _forcing
from .jax_compiler import lane_programs as _lane_programs
from .jax_compiler import lanes as _lanes
from .jax_compiler import programs as _programs
from .jax_compiler import range_programs as _range_programs
from .jax_compiler import selection as _selection
from .jax_compiler import tiles as _tiles
from .jax_compiler.element_reads import CellElements, ElementReads
from .jax_compiler.forcing import ForcingSet
from .jax_compiler.kernel_programs import KernelSet
from .jax_compiler.lane_programs import CellProgram, LaneProgram
from .jax_compiler.lanes import LaneKind, LaneLayout, LaneTimes
from .jax_compiler.programs import Program, RhsProgram
from .jax_compiler.range_programs import TileProgram
from .jax_compiler.tiles import Decomposition, Range, TileLayout

__all__ = [
    "rhs_program",
    "initial_state",
    "parameter_vector",
    "forcing_set",
    "default_forcing_set",
    "forcing_epoch",
    "select",
    "halo",
    "element_reads",
    "reads_at_cells",
    "tile_layout",
    "restrict",
    "lane_layout",
    "lanes",
    "cell_program",
]


def unavailable(call: str, compiler: Any = "native") -> CompilerUnavailableError:
    """The refusal of ``call`` under a compiler that has no programs."""
    return CompilerUnavailableError(
        str(compiler),
        f"`{call}` (API_SPEC §5.8) is provided in Python by compiler='jax' only; the Julia "
        f"and Rust bindings provide it under 'native'",
    )


def require_jax_problem(call: str, prob: Any) -> None:
    """Refuse a Problem that another compiler built."""
    compiler = getattr(prob, "compiler", "native")
    if compiler != "jax":
        raise unavailable(call, compiler)


def _require(call: str, value: Any, *kinds: type) -> None:
    """Refuse anything but a value of ``kinds``, which only the ``jax`` compiler
    makes."""
    if isinstance(value, kinds):
        return
    require_jax_problem(call, value)
    raise TypeError(f"`{call}` takes what `rhs_program` returns or is derived from it, not {value}")


def rhs_program(prob: Any) -> RhsProgram:
    """The Problem's right-hand side as a program: a pure function for a caller's
    own compiled code, its layouts, and a compiled call."""
    require_jax_problem("rhs_program", prob)
    return _programs.rhs_program(prob)


def initial_state(prob: Any) -> np.ndarray:
    """The state the Problem integrates from, in the order of its element names."""
    require_jax_problem("initial_state", prob)
    return _programs.initial_state(prob)


def parameter_vector(
    prog: Program | KernelSet, overrides: Mapping[str, float] | None = None
) -> np.ndarray:
    """The parameter vector of ``prog``: the declared defaults, and ``overrides`` by
    flattened name. An unknown name, or a parameter with no value, is an error."""
    _require("parameter_vector", prog, Program, KernelSet)
    return _programs.parameter_vector(prog, overrides)


def forcing_set(prog: Program | KernelSet, bufs: Sequence[Any]) -> ForcingSet:
    """An epoch-stamped forcing set for ``prog``, from one flat column-major buffer
    for each of its forcing slots."""
    _require("forcing_set", prog, Program, KernelSet)
    return _forcing.make_forcing_set(prog.forcing_slots, bufs)


def default_forcing_set(prog: Program | KernelSet) -> ForcingSet:
    """The forcing the Problem was built with. Every call returns the same set."""
    _require("default_forcing_set", prog, Program, KernelSet)
    return prog.source.default_forcing


def forcing_epoch(forcing: ForcingSet) -> int:
    """The number of this forcing set, which no other set of the process has."""
    _require("forcing_epoch", forcing, ForcingSet)
    return forcing.epoch


def select(prog: RhsProgram, *, writes: Any = "all", terms: Any = "all") -> RhsProgram:
    """One operator's program, by provenance."""
    _require("select", prog, RhsProgram)
    return _selection.select(prog, writes=writes, terms=terms)


def halo(op: RhsProgram, dec: Decomposition) -> dict[tuple[str, str], Range]:
    """How far ``op`` reads across the cuts of ``dec``, by ``(variable, index set)``."""
    _require("halo", op, RhsProgram)
    return _tiles.halo(op, dec)


def element_reads(op: RhsProgram) -> ElementReads:
    """The elements each output element reads."""
    _require("element_reads", op, RhsProgram)
    return _element_reads.element_reads(op)


def reads_at_cells(reads: ElementReads, sets: Sequence[str], cells: Any) -> dict[str, CellElements]:
    """The elements a list of cells reads, by variable."""
    _require("reads_at_cells", reads, ElementReads)
    return _element_reads.reads_at_cells(reads, sets, cells)


def tile_layout(prog: RhsProgram | TileProgram) -> TileLayout:
    """The layout of the buffers of a tile or of a whole-domain program."""
    _require("tile_layout", prog, RhsProgram, TileProgram)
    return _tiles.tile_layout(prog)


def restrict(
    op: RhsProgram,
    dec: Decomposition,
    *,
    owned: Mapping[str, Range],
    storage: Mapping[str, Range],
) -> TileProgram:
    """``op`` restricted to one tile."""
    _require("restrict", op, RhsProgram)
    return _range_programs.restrict(op, dec, owned=owned, storage=storage)


def lane_layout(prog: LaneProgram) -> LaneLayout:
    """The layout of the buffers of a lane program."""
    _require("lane_layout", prog, LaneProgram)
    return _lanes.lane_layout(prog)


def lanes(
    op: RhsProgram,
    kind: LaneKind,
    sets: Sequence[str],
    *,
    capacity: int,
    times: LaneTimes = "shared",
) -> LaneProgram:
    """``op`` over a run-time list of cells or columns, ``capacity`` of them."""
    _require("lanes", op, RhsProgram)
    return _lane_programs.lanes(op, kind, sets, capacity=capacity, times=times)


def cell_program(op: RhsProgram, sets: Sequence[str], *, capacity: int = 64) -> CellProgram:
    """``op`` at a run-time list of cells, in its own layout."""
    _require("cell_program", op, RhsProgram)
    return _lane_programs.cell_program(op, sets, capacity=capacity)
