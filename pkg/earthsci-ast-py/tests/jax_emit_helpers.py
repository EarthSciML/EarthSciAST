"""Runs hand-built array programs with JAX for the tests of its emitted code."""

from __future__ import annotations

import re
from collections.abc import Callable
from typing import Any

import numpy as np

from earthsci_ast.array_program import Builder, WholeDomain, verify
from earthsci_ast.array_program.nodes import (
    ArrayProgram,
    ForcingSlot,
    InputSignature,
    Output,
    ReadForcing,
    ValueType,
)

#: Relative tolerances, by what a value is computed with: arithmetic alone, or a
#: reduction whose terms the compiler may group as it likes.
ALGEBRAIC = 1e-13
REDUCTION = 1e-11

#: Adds nodes to a builder, given the values of the inputs, and returns one value
#: or several.
Build = Callable[..., Any]


def program_of(build: Build, *arrays: Any, target: Any = WholeDomain()) -> ArrayProgram:
    """The program ``build`` makes over inputs like ``arrays``. The inputs are
    forcing buffers, converted to the element types of the arrays, so that nothing
    is known about their values when the program is compiled. The outputs are named
    ``o0``, ``o1`` and so on."""
    builder = Builder()
    held = [np.asarray(a) for a in arrays]
    slots = tuple(ForcingSlot(f"f{k}", "field", a.shape) for k, a in enumerate(held))
    values = [
        builder.convert(builder.add(ReadForcing(k), ValueType(a.shape)), str(a.dtype))  # type: ignore[arg-type]
        for k, a in enumerate(held)
    ]
    built = build(builder, *values)
    outputs = [
        Output("observed", f"o{k}", value, tuple((0, n) for n in builder.shape_of(value)))
        for k, value in enumerate(built if isinstance(built, tuple) else (built,))
    ]
    program = builder.finish(target, InputSignature(forcing=slots), outputs)
    verify(program)
    return program


def arguments(*arrays: Any) -> tuple:
    """The arguments of a fragment of :func:`program_of`."""
    nothing = np.zeros(0)
    buffers = tuple(np.asarray(a).astype(np.float64).ravel(order="F") for a in arrays)
    return nothing, nothing, np.float64(0.0), buffers


def run_all(build: Build, *arrays: Any, fold: Any = "sequential") -> Any:
    """What the compiled program returns: its values by name, and its checks."""
    import jax

    from earthsci_ast.jax_compiler.emit import EmitOptions, emit

    fragment = emit(program_of(build, *arrays), EmitOptions(fold=fold))
    return jax.jit(fragment)(*arguments(*arrays))


def run(build: Build, *arrays: Any, fold: Any = "sequential") -> np.ndarray:
    """The one value of the compiled program."""
    return np.asarray(run_all(build, *arrays, fold=fold).value["o0"])


def emitted_text(build: Build, *arrays: Any, fold: Any = "sequential") -> str:
    """The code handed to XLA."""
    import jax

    from earthsci_ast.jax_compiler.emit import EmitOptions, emit

    fragment = emit(program_of(build, *arrays), EmitOptions(fold=fold))
    return jax.jit(fragment).lower(*arguments(*arrays)).as_text()


def emitted_size(build: Build, *arrays: Any, fold: Any = "sequential") -> tuple[int, int]:
    """The number of lines of the code handed to XLA, and the number of
    characters its tables of numbers take."""
    text = emitted_text(build, *arrays, fold=fold)
    return len(text.splitlines()), sum(map(len, re.findall(r'dense<(["\[][^>]*)>', text)))
