"""What a kernel computes: the reading of kernel specs, and a kernel's layout."""

from __future__ import annotations

import json
from collections.abc import Mapping
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from ..array_program.names import output_blocks
from ..error_handling import KERNEL_OUTPUT_UNRESOLVED
from ..errors import SimulationError

if TYPE_CHECKING:
    from .kernel_programs import Kernel

#: The member of an output that says what kind it is.
OUTPUT_KINDS = ("observed", "expr", "residual", "condition", "update", "affect", "assign")


class KernelSpecError(SimulationError):
    """A kernel spec that cannot be compiled. ``code`` is
    ``kernel_output_unresolved`` or ``affect_reads_post_value``."""

    def __init__(self, message: str, code: str = KERNEL_OUTPUT_UNRESOLVED) -> None:
        self.code = code
        super().__init__(f"{code}: {message}")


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
    entries = _decoded(specs)
    if not isinstance(entries, (list, tuple)):
        raise KernelSpecError("kernel specs are a list")
    found: dict[str, KernelSpec] = {}
    for entry in entries:
        spec = _read_spec(_decoded(entry))
        if spec.name in found:
            raise KernelSpecError(f"two kernel specs are named '{spec.name}'")
        found[spec.name] = spec
    return tuple(found.values())


def _decoded(value: Any) -> Any:
    if not isinstance(value, str):
        return value
    try:
        return json.loads(value)
    except ValueError as error:
        raise KernelSpecError(f"a kernel spec is not valid JSON: {error}") from error


def _read_spec(entry: Any) -> KernelSpec:
    if not isinstance(entry, Mapping):
        raise KernelSpecError("a kernel spec is an object")
    name = entry.get("name")
    if not isinstance(name, str):
        raise KernelSpecError("a kernel spec needs a string `name`")
    dt_params = entry.get("dt_params", ())
    if not isinstance(dt_params, (list, tuple)) or not all(isinstance(p, str) for p in dt_params):
        raise KernelSpecError(f"kernel '{name}': `dt_params` is a list of parameter names")
    outputs = entry.get("outputs", ())
    if not isinstance(outputs, (list, tuple)):
        raise KernelSpecError(f"kernel '{name}': `outputs` is a list")
    if name == "rhs" and (outputs or dt_params):
        raise KernelSpecError(
            "kernel 'rhs' is the right-hand side and takes no `outputs` or `dt_params`"
        )
    for position, output in enumerate(outputs, 1):
        _check_output(f"kernel '{name}': output {position}", output)
    return KernelSpec(name, tuple(dt_params), tuple(outputs))


def _check_output(where: str, output: Any) -> None:
    if not isinstance(output, Mapping):
        raise KernelSpecError(f"{where} is not an object")
    kinds = [kind for kind in OUTPUT_KINDS if kind in output]
    if len(kinds) != 1:
        raise KernelSpecError(f"{where} has not exactly one of {', '.join(OUTPUT_KINDS)}")
    kind = kinds[0]
    for key in ("label", *(() if kind == "expr" else (kind,))):
        if key in output and not isinstance(output[key], str):
            raise KernelSpecError(f"{where}: `{key}` is a string")
    index = output.get("index", 1)
    if isinstance(index, bool) or not isinstance(index, int) or index < 1:
        raise KernelSpecError(f"{where}: `index` is an integer counted from 1, not {index!r}")
    if kind == "assign" and "from" not in output:
        raise KernelSpecError(f"{where} needs `from`")


def kernel_layout(kernel: Kernel) -> tuple[KernelBlock, ...]:
    """One block for each output of ``kernel``, in the order of its spec. A map and
    the right-hand side have those of the state."""
    return tuple(
        KernelBlock(label, block.offset, block.shape)
        for label, block in zip(kernel.labels, output_blocks(kernel.program))
    )
