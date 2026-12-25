"""Expressions of a document compiled on their own, with the right-hand side's
parameters and forcing."""

from __future__ import annotations

from collections.abc import Iterator, Mapping
from typing import Any

from ..array_program.nodes import ForcingSlot, ParameterSlot, StateBlock
from .programs import Program, ProgramSource, RhsProgram, not_provided


class Kernel(Program):
    """One kernel of a set.

    The fragment is ``f(u, z, p, t, dt, forcing)`` and returns its outputs in one
    vector, in the order of its spec and each column-major. ``z`` holds the
    unknowns that ``strip`` removed.
    """


class KernelSet(Mapping[str, Kernel]):
    """The kernels of one call, by name. They take the same ``u``, ``z``, ``p`` and
    forcing set: those of ``rhs``, the right-hand side without what ``strip``
    removed, and the unknowns of ``z_layout``."""

    def __init__(
        self, kernels: Mapping[str, Kernel], rhs: RhsProgram, z_layout: tuple[StateBlock, ...]
    ) -> None:
        self._kernels = dict(kernels)
        self.rhs = rhs
        self.z_layout = z_layout

    @property
    def n_states(self) -> int:
        return self.rhs.n_states

    @property
    def state_layout(self) -> tuple[StateBlock, ...]:
        return self.rhs.state_layout

    @property
    def parameters(self) -> tuple[ParameterSlot, ...]:
        return self.rhs.parameters

    @property
    def forcing_slots(self) -> tuple[ForcingSlot, ...]:
        return self.rhs.forcing_slots

    @property
    def source(self) -> ProgramSource:
        return self.rhs.source

    def __getitem__(self, name: str) -> Kernel:
        return self._kernels[name]

    def __iter__(self) -> Iterator[str]:
        return iter(self._kernels)

    def __len__(self) -> int:
        return len(self._kernels)


def compile_kernels(prob: Any, specs: Any) -> KernelSet:
    """The kernels ``specs`` describe, for the document of ``prob`` and what
    ``strip`` removed from it.

    An output that names nothing is ``kernel_output_unresolved``, and an affect
    that reads a variable its own event assigns is ``affect_reads_post_value``.
    """
    raise not_provided("compile_kernels")
