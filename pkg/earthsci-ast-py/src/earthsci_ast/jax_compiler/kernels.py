"""What a kernel computes: the reading of kernel specs, and a kernel's layout."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from .programs import not_provided

if TYPE_CHECKING:
    from .kernel_programs import Kernel


@dataclass(frozen=True)
class KernelBlock:
    """One output of a kernel: its label, its offset counted from zero and its
    shape. The block is column-major."""

    label: str
    offset: int
    shape: tuple[int, ...]


@dataclass(frozen=True)
class KernelSpec:
    """A spec after its form is checked. ``dt_params`` are the scalar parameters
    that read the step size, and ``outputs`` the entries as they were written."""

    name: str
    dt_params: tuple[str, ...]
    outputs: tuple[Mapping[str, Any], ...]


def read_specs(specs: Any) -> tuple[KernelSpec, ...]:
    """Kernel specs from a list whose entries are mappings or JSON strings, or from
    one JSON string of an array. One that is not well formed is
    ``kernel_output_unresolved``."""
    raise not_provided("read_specs")


def kernel_layout(kernel: Kernel) -> tuple[KernelBlock, ...]:
    """One block for each output of ``kernel``, in the order of its spec."""
    raise not_provided("kernel_layout")
