"""Turns an array program into a pure JAX function.

The program's nodes are visited once, in order, inside the caller's trace. Each
kind of node has one function that emits it. What a program computes was decided
when it was built, so nothing here depends on the value of an input.
"""

from __future__ import annotations

from collections.abc import Callable, Sequence
from dataclasses import dataclass
from typing import Any, Literal, NamedTuple

import jax
import jax.numpy as jnp
from jax import lax
from jax.scipy import special

from ..array_program.nodes import (
    ArrayProgram,
    Assemble,
    Binary,
    Block,
    Broadcast,
    Call,
    Compare,
    Concatenate,
    Constant,
    Convert,
    Fold,
    Gather,
    Node,
    OutsideRange,
    PositionValue,
    ProgramError,
    ReadForcing,
    ReadParameter,
    ReadState,
    ReadTime,
    Reshape,
    RoundSubscript,
    Scan,
    ScatterFold,
    Select,
    Shape,
    Sweep,
    Transpose,
    Unary,
    ValueId,
    WriteBlock,
)
from ..array_program.targets import WholeDomain
from .emit_gather import (
    emit_gather,
    emit_outside_range,
    emit_position_value,
    emit_round_subscript,
    emit_write_block,
)
from .emit_loops import emit_call, emit_fold, emit_scan, emit_scatter_fold, emit_sweep
from .faults import FaultRecord, collect_faults
from .layout import (
    DerivativeBlock,
    derivative_blocks,
    pack_derivative,
    unpack_block,
    unpack_forcing,
)


@dataclass(frozen=True)
class EmitOptions:
    """Choices that change rounding or speed but not what is computed."""

    #: The order of a reduction: the specified left fold, a balanced tree, or
    #: whatever the device does fastest.
    fold: Literal["sequential", "tree", "device"] = "sequential"
    #: ``"specified"`` keeps XLA from rewriting binary64 operations into others
    #: that round differently; ``"fast"`` lets it.
    rounding: Literal["specified", "fast"] = "specified"


class FragmentOutput(NamedTuple):
    """What a fragment returns. A caller that ignores ``checks`` must watch for
    the NaN a failed check leaves in ``value``."""

    value: jax.Array | dict[str, jax.Array]
    checks: FaultRecord


class Inputs(NamedTuple):
    """The arguments of a fragment by name, ``None`` where it has none."""

    u: jax.Array | None = None
    aux: jax.Array | None = None
    p: jax.Array | None = None
    t: jax.Array | None = None
    forcing: Sequence[jax.Array] = ()


#: The arguments of a fragment, in order, by the kind of its outputs.
_ARGUMENTS: dict[str, tuple[str, ...]] = {
    "derivative": ("u", "aux", "p", "t", "forcing"),
    "observed": ("u", "p", "t", "forcing"),
    "initial_state": ("p", "t", "forcing"),
}


class Fragment:
    """A pure function of arrays, for a caller to trace in a program of its own.

    The arguments depend on what the program computes: ``(u, aux, p, t,
    forcing)`` for derivatives, ``(u, p, t, forcing)`` for observeds and ``(p,
    t, forcing)`` for the initial state. ``forcing`` is a tuple of flat
    column-major buffers. Derivatives and the initial state come back as one
    vector, observeds as arrays by name.
    """

    def __init__(self, program: ArrayProgram, options: EmitOptions) -> None:
        kind = program.outputs[0].kind if program.outputs else "derivative"
        if kind not in _ARGUMENTS or not isinstance(program.target, WholeDomain):
            raise ProgramError(f"no JAX code for {kind} outputs on {program.target}")
        self.program = program
        self.options = options
        self._kind = kind

    def __call__(self, *arguments: Any) -> FragmentOutput:
        values, checks = self._run(arguments)
        outputs = self.program.outputs
        if self._kind == "observed":
            return FragmentOutput({o.name: values[o.value] for o in outputs}, checks)
        return FragmentOutput(pack_derivative(self._blocks(values)), checks)

    def blocks(self, *arguments: Any) -> tuple[tuple[DerivativeBlock, ...], FaultRecord]:
        """The derivative as one entry per variable, and the checks."""
        if self._kind != "derivative":
            raise ValueError("only a program of derivatives has derivative blocks")
        values, checks = self._run(arguments)
        return self._blocks(values), checks

    def _run(self, arguments: Sequence[Any]) -> tuple[list[jax.Array], FaultRecord]:
        names = _ARGUMENTS[self._kind]
        if len(arguments) != len(names):
            raise TypeError(f"expected the arguments {names}, got {len(arguments)}")
        inputs = Inputs(**dict(zip(names, arguments)))
        walk = BlockWalk(self.program, self.options, inputs)
        values = walk.block(self.program.body, ())
        return values, collect_faults(self.program, values)

    def _blocks(self, values: Sequence[jax.Array]) -> tuple[DerivativeBlock, ...]:
        pieces = [(o.name, o.box, values[o.value]) for o in self.program.outputs]
        return derivative_blocks(self.program.inputs.state, pieces)


def emit(program: ArrayProgram, options: EmitOptions = EmitOptions()) -> Fragment:
    """The function that computes ``program``."""
    return Fragment(program, options)


class BlockWalk:
    """The walk of one block: the values so far, and how each node is emitted."""

    def __init__(self, program: ArrayProgram, options: EmitOptions, inputs: Inputs) -> None:
        self.program = program
        self.options = options
        self.inputs = inputs
        self._block: Block | None = None
        self._values: list[jax.Array] = []

    def block(self, block: Block, parameters: Sequence[jax.Array]) -> list[jax.Array]:
        """Every value of ``block``, by id, given those of its parameters. A loop
        body is a block of its own, walked inside the loop."""
        inner = BlockWalk(self.program, self.options, self.inputs)
        inner._block = block
        inner._values = list(parameters)
        for node in block.nodes:
            emitter = _EMITTERS.get(type(node))
            if emitter is None:
                raise ProgramError(f"no JAX code for this node: {node}")
            inner._values.append(inner._settle(node, emitter(inner, node)))
        return inner._values

    def value(self, value: ValueId) -> jax.Array:
        return self._values[value]

    def literal(self, value: ValueId) -> jax.Array | None:
        """The rank 0 constant ``value`` is, as a plain number XLA may use in its
        rewrites, or ``None``."""
        assert self._block is not None
        k = value - len(self._block.parameters)
        node = self._block.nodes[k] if k >= 0 else None
        if isinstance(node, Constant):
            array = self.program.constants[node.index].array
            return jnp.asarray(array) if array.ndim == 0 else None
        return None

    def _settle(self, node: Node, value: jax.Array) -> jax.Array:
        """``value``, kept from being rewritten where that could change its bits.

        This is the one place that puts a barrier in. XLA turns a division by a
        constant into a multiplication, drops an added zero, and rewrites
        products and quotients of square roots and powers, so in binary64 a
        constant, a square root and a power are barriers. In binary32 it also
        merges a multiplication into an addition, so there every value is one.
        """
        if value.dtype == jnp.float32:
            return lax.optimization_barrier(value)
        rewritten = (
            isinstance(node, Constant)
            or (isinstance(node, Unary) and node.op == "sqrt")
            or (isinstance(node, Binary) and node.op == "power")
        )
        if self.options.rounding == "specified" and rewritten and value.dtype == jnp.float64:
            return lax.optimization_barrier(value)
        return value


# --------------------------------------------------------------------------- #
# Inputs
# --------------------------------------------------------------------------- #


def _constant(walk: BlockWalk, node: Constant) -> jax.Array:
    return jnp.asarray(walk.program.constants[node.index].array)


def _read_state(walk: BlockWalk, node: ReadState) -> jax.Array:
    signature = walk.program.inputs
    if node.source == "z":
        raise ProgramError(f"no JAX code for this node: {node}")
    vector, blocks = (
        (walk.inputs.u, signature.state) if node.source == "u" else (walk.inputs.aux, signature.aux)
    )
    if vector is None:
        raise ProgramError(f"the program reads the state '{node.name}' and is given none")
    return unpack_block(vector, next(b for b in blocks if b.name == node.name))


def _read_parameter(walk: BlockWalk, node: ReadParameter) -> jax.Array:
    assert walk.inputs.p is not None
    return walk.inputs.p[node.slot]


def _read_forcing(walk: BlockWalk, node: ReadForcing) -> jax.Array:
    slot = walk.program.inputs.forcing[node.slot]
    return unpack_forcing(walk.inputs.forcing[node.slot], slot)


def _read_time(walk: BlockWalk, node: ReadTime) -> jax.Array:
    return jnp.asarray(walk.inputs.t, jnp.float64)


# --------------------------------------------------------------------------- #
# Elementwise nodes
# --------------------------------------------------------------------------- #


def _arctangent(x: jax.Array) -> jax.Array:
    # The two-operand form is the accurate one; the barrier keeps XLA from
    # turning it back into the other.
    return lax.atan2(x, lax.optimization_barrier(jnp.ones_like(x)))


_UNARY: dict[str, Callable[[jax.Array], jax.Array]] = {
    "negate": lax.neg,
    "exp": jnp.exp,
    "log": jnp.log,
    "log10": jnp.log10,
    "sqrt": lax.sqrt,
    "abs": lax.abs,
    "sign": lax.sign,
    "sin": jnp.sin,
    "cos": jnp.cos,
    "tan": jnp.tan,
    "asin": jnp.arcsin,
    "acos": jnp.arccos,
    "atan": _arctangent,
    "sinh": jnp.sinh,
    "cosh": jnp.cosh,
    "tanh": jnp.tanh,
    "asinh": jnp.arcsinh,
    "acosh": jnp.arccosh,
    "atanh": jnp.arctanh,
    "gamma": special.gamma,
    "loggamma": special.gammaln,
    "erf": special.erf,
    "erfc": special.erfc,
    "floor": lax.floor,
    "ceil": lax.ceil,
    "not": lax.bitwise_not,
}

_BINARY: dict[str, Callable[[jax.Array, jax.Array], jax.Array]] = {
    "add": lax.add,
    "subtract": lax.sub,
    "multiply": lax.mul,
    "divide": lax.div,
    "power": jnp.power,
    "minimum": lax.min,
    "maximum": lax.max,
    "atan2": lax.atan2,
    "and": lax.bitwise_and,
    "or": lax.bitwise_or,
}

_COMPARE: dict[str, Callable[[jax.Array, jax.Array], jax.Array]] = {
    "less": lax.lt,
    "less_equal": lax.le,
    "greater": lax.gt,
    "greater_equal": lax.ge,
    "equal": lax.eq,
    "not_equal": lax.ne,
}


def _spread(*values: jax.Array) -> list[jax.Array]:
    """The operands of an elementwise node, rank 0 ones repeated."""
    shape: Shape = max((v.shape for v in values), key=len)
    return [jnp.broadcast_to(v, shape) for v in values]


def _unary(walk: BlockWalk, node: Unary) -> jax.Array:
    return _UNARY[node.op](walk.value(node.x))


def _binary(walk: BlockWalk, node: Binary) -> jax.Array:
    x, y = walk.value(node.x), walk.value(node.y)
    if node.op == "power":
        exponent = walk.literal(node.y)
        y = y if exponent is None else exponent
    return _BINARY[node.op](*_spread(x, y))


def _compare(walk: BlockWalk, node: Compare) -> jax.Array:
    return _COMPARE[node.op](*_spread(walk.value(node.x), walk.value(node.y)))


def _select(walk: BlockWalk, node: Select) -> jax.Array:
    arms = walk.value(node.on_true), walk.value(node.on_false)
    return lax.select(*_spread(walk.value(node.condition), *arms))


def _convert(walk: BlockWalk, node: Convert) -> jax.Array:
    x = walk.value(node.x)
    if node.element_type == "bool":
        return lax.ne(x, jnp.zeros_like(x))
    return lax.convert_element_type(x, node.element_type)


# --------------------------------------------------------------------------- #
# Shape nodes
# --------------------------------------------------------------------------- #


def _broadcast(walk: BlockWalk, node: Broadcast) -> jax.Array:
    return lax.broadcast_in_dim(walk.value(node.x), node.shape, node.axes)


def _reshape(walk: BlockWalk, node: Reshape) -> jax.Array:
    return lax.reshape(walk.value(node.x), node.shape)


def _transpose(walk: BlockWalk, node: Transpose) -> jax.Array:
    return lax.transpose(walk.value(node.x), node.permutation)


def _concatenate(walk: BlockWalk, node: Concatenate) -> jax.Array:
    return lax.concatenate([walk.value(v) for v in node.values], node.axis)


def _assemble(walk: BlockWalk, node: Assemble) -> jax.Array:
    raise ProgramError(f"no JAX code for this node: {node}")


_EMITTERS: dict[type[Node], Callable[[BlockWalk, Any], jax.Array]] = {
    Constant: _constant,
    ReadState: _read_state,
    ReadParameter: _read_parameter,
    ReadForcing: _read_forcing,
    ReadTime: _read_time,
    Unary: _unary,
    Binary: _binary,
    Compare: _compare,
    Select: _select,
    Convert: _convert,
    PositionValue: emit_position_value,
    Broadcast: _broadcast,
    Reshape: _reshape,
    Transpose: _transpose,
    Concatenate: _concatenate,
    Assemble: _assemble,
    RoundSubscript: emit_round_subscript,
    Gather: emit_gather,
    OutsideRange: emit_outside_range,
    WriteBlock: emit_write_block,
    Fold: emit_fold,
    Scan: emit_scan,
    ScatterFold: emit_scatter_fold,
    Sweep: emit_sweep,
    Call: emit_call,
}
