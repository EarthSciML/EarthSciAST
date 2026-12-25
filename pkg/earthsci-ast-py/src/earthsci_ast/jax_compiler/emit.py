"""Turns an array program into a pure JAX function.

The program's nodes are visited once, in order, inside the caller's trace. Each
kind of node has one function that emits it. What a program computes was decided
when it was built, so nothing here depends on the value of an input.
"""

from __future__ import annotations

from collections import Counter
from collections.abc import Callable, Sequence
from dataclasses import dataclass, replace
from typing import Any, Literal, NamedTuple

import jax
import jax.numpy as jnp
from jax import lax
from jax.scipy import special

from ..array_program.names import output_blocks
from ..array_program.nodes import (
    ArrayProgram,
    Assemble,
    Binary,
    Block,
    Box,
    Broadcast,
    Cadence,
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
    ReadLaneCoordinate,
    ReadOrigin,
    ReadParameter,
    ReadState,
    ReadStepSize,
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
    operands,
    vector_type,
)
from ..array_program.targets import LaneTarget, TileTarget
from ..array_program.verify import box_shape
from .emit_gather import (
    emit_gather,
    emit_outside_range,
    emit_position_value,
    emit_round_subscript,
    emit_write_block,
)
from .emit_loops import emit_call, emit_fold, emit_scan, emit_scatter_fold, emit_sweep
from .faults import FaultRecord, collect_faults, faults_where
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


class FragmentOutput(NamedTuple):
    """What a fragment returns. A caller that ignores ``checks`` must watch for
    the NaN a failed check leaves in ``value``."""

    value: jax.Array | dict[str, jax.Array]
    checks: FaultRecord


class Inputs(NamedTuple):
    """The arguments of a fragment by name, ``None`` where it has none."""

    u: jax.Array | None = None
    aux: jax.Array | None = None
    z: jax.Array | None = None
    p: jax.Array | None = None
    t: jax.Array | None = None
    dt: jax.Array | None = None
    forcing: Sequence[jax.Array] = ()
    origin: jax.Array | None = None
    cells: jax.Array | None = None
    active: jax.Array | None = None


#: The arguments of a fragment, in order, by the kind of its outputs. A program
#: for a tile takes ``origin`` after them, and one for lanes ``cells`` and, where
#: some lanes are not in use, ``active``.
_ARGUMENTS: dict[str, tuple[str, ...]] = {
    "derivative": ("u", "aux", "p", "t", "forcing"),
    "observed": ("u", "p", "t", "forcing"),
    "initial_state": ("p", "t", "forcing"),
    "kernel": ("u", "z", "p", "t", "dt", "forcing"),
}


class Fragment:
    """A pure function of arrays, for a caller to trace in a program of its own.

    The arguments depend on what the program computes: ``(u, aux, p, t,
    forcing)`` for derivatives, ``(u, p, t, forcing)`` for observeds, ``(p, t,
    forcing)`` for the initial state and ``(u, z, p, t, dt, forcing)`` for
    kernels, with ``origin`` after them for a tile, and for lanes ``cells``, whose
    indices are counted from one, and an optional ``active``: which lanes are in
    use, one bool each. The others give zero and fail no check.
    ``forcing`` is a tuple of flat column-major buffers. Observeds come back as
    arrays by name, and everything else as one vector: the outputs of a kernel
    are in the program's order, each column-major.
    """

    def __init__(self, program: ArrayProgram, options: EmitOptions) -> None:
        without_outputs = "kernel" if program.inputs.step_size else "derivative"
        kind = program.outputs[0].kind if program.outputs else without_outputs
        self._by_name = kind == "observed"
        self.program = program
        self.options = options
        self._kind = kind
        self._layout = output_blocks(program) if kind == "kernel" else program.inputs.state
        self._arguments = _ARGUMENTS[kind]
        if isinstance(program.target, TileTarget):
            self._arguments += ("origin",)
        elif isinstance(program.target, LaneTarget):
            self._arguments += ("cells", "active")

    def __call__(self, *arguments: Any) -> FragmentOutput:
        values, checks = self._run(arguments)
        outputs = self.program.outputs
        if self._by_name:
            return FragmentOutput({o.name: values[o.value] for o in outputs}, checks)
        packed = pack_derivative(self._blocks(values), vector_type(self._layout))
        return FragmentOutput(packed, checks)

    def blocks(self, *arguments: Any) -> tuple[tuple[DerivativeBlock, ...], FaultRecord]:
        """The derivative as one entry per variable, and the checks."""
        if self._kind != "derivative":
            raise ValueError("only a program of derivatives has derivative blocks")
        values, checks = self._run(arguments)
        return self._blocks(values), checks

    def _run(self, arguments: Sequence[Any]) -> tuple[list[jax.Array], FaultRecord]:
        names = self._arguments
        if len(arguments) not in (len(names), len(names) - names.count("active")):
            raise TypeError(f"expected the arguments {names}, got {len(arguments)}")
        inputs = Inputs(**dict(zip(names, arguments)))
        walk = BlockWalk(self.program, self.options, inputs)
        values = walk.block(self.program.body, ())
        checks = collect_faults(self.program, values)
        if inputs.active is not None:
            checks = faults_where(inputs.active, checks)
            for output in {o.value for o in self.program.outputs}:
                values[output] = _in_lanes(inputs.active, values[output])
        return values, checks

    def _blocks(self, values: Sequence[jax.Array]) -> tuple[DerivativeBlock, ...]:
        pieces = [(o.name, o.box, values[o.value]) for o in self.program.outputs]
        return derivative_blocks(self._layout, pieces)


def _in_lanes(active: jax.Array, value: jax.Array) -> jax.Array:
    """``value``, whose first axis is the lanes, and zero where a lane is not in use."""
    active = jnp.reshape(active, (-1, *(1,) * (value.ndim - 1)))
    return jnp.where(active, value, jnp.zeros_like(value))


def emit(program: ArrayProgram, options: EmitOptions = EmitOptions()) -> Fragment:
    """The function that computes ``program``."""
    return Fragment(program, options)


def _moved_and_kept(block: Block) -> set[ValueId]:
    """The values a gather reads and something else reads too."""
    readers = Counter(block.results)
    for node in block.nodes:
        readers.update(set(operands(node)))
    gathered = {node.x for node in block.nodes if isinstance(node, Gather)}
    return {value for value in gathered if readers[value] > 1}


def _computed_once(value: jax.Array) -> jax.Array:
    """``value``, kept from being recomputed by everything that reads it.

    XLA merges cheap arithmetic into each of its readers when they read it at
    different positions. In a chain of stencils every stage then recomputes the
    stages before it, and the work was measured to grow much faster than the
    length of the chain.
    """
    return lax.optimization_barrier(value)


#: The inputs whose declared precision a caller's vector or buffer may not have.
_TYPED_INPUTS = (ReadState, ReadParameter, ReadForcing)


class BlockWalk:
    """The walk of one block: the values so far, and how each node is emitted."""

    def __init__(self, program: ArrayProgram, options: EmitOptions, inputs: Inputs) -> None:
        self.program = program
        self.options = options
        self.inputs = inputs
        #: The block being walked.
        self.current = program.body
        self._values: list[jax.Array] = []
        #: The results of the loops and calls emitted so far. Nodes that differ
        #: only in the result they name are one loop or call.
        self._results: dict[Node, tuple[jax.Array, ...]] = {}
        self._functions: dict[int, Callable[..., tuple[jax.Array, ...]]] = {}

    def block(self, block: Block, parameters: Sequence[jax.Array]) -> list[jax.Array]:
        """Every value of ``block``, by id, given those of its parameters. A loop
        body is a block of its own, walked inside the loop."""
        inner = BlockWalk(self.program, self.options, self.inputs)
        inner._functions = self._functions
        inner.current = block
        inner._values = list(parameters)
        moved = _moved_and_kept(block)
        for node in block.nodes:
            emitter = _EMITTERS.get(type(node))
            if emitter is None:
                raise ProgramError(f"no JAX code for this node: {node}")
            value = emitter(inner, node)
            if isinstance(node, _TYPED_INPUTS):
                # A caller may hold a binary32 variable in binary64.
                element_type = block.types[len(inner._values) - len(parameters)].element_type
                value = lax.convert_element_type(value, element_type)
            if len(inner._values) in moved and isinstance(node, (Unary, Binary, Select)):
                value = _computed_once(value)
            inner._values.append(value)
        return inner._values

    def value(self, value: ValueId) -> jax.Array:
        return self._values[value]

    def result(self, node: Sweep | Call, emitter: Callable[..., Any]) -> jax.Array:
        """The result ``node`` names, of a loop or call that is emitted once."""
        key = replace(node, result=0)
        if key not in self._results:
            self._results[key] = emitter(self, node)
        return self._results[key][node.result]

    def function(self, index: int) -> Callable[..., tuple[jax.Array, ...]]:
        """One of the program's functions, of the program's inputs and a list of
        arguments. It is the same object on every request, so JAX keeps one copy
        of its code."""
        if index not in self._functions:
            block = self.program.functions[index]

            def body(inputs: Inputs, arguments: list[jax.Array]) -> tuple[jax.Array, ...]:
                values = BlockWalk(self.program, self.options, inputs).block(block, arguments)
                return tuple(values[r] for r in block.results)

            self._functions[index] = jax.jit(body)
        return self._functions[index]


# --------------------------------------------------------------------------- #
# Inputs
# --------------------------------------------------------------------------- #


def _constant(walk: BlockWalk, node: Constant) -> jax.Array:
    return jnp.asarray(walk.program.constants[node.index].array)


def _argument(walk: BlockWalk, name: str) -> Any:
    value = getattr(walk.inputs, name)
    if value is None:
        raise ProgramError(f"the program reads '{name}' and is given none")
    return value


def _read_state(walk: BlockWalk, node: ReadState) -> jax.Array:
    signature = walk.program.inputs
    blocks = {"u": signature.state, "aux": signature.aux, "z": signature.unknowns}[node.source]
    block = next(b for b in blocks if b.name == node.name)
    return unpack_block(_argument(walk, node.source), block)


def _read_parameter(walk: BlockWalk, node: ReadParameter) -> jax.Array:
    return _argument(walk, "p")[node.slot]


def _read_forcing(walk: BlockWalk, node: ReadForcing) -> jax.Array:
    slot = walk.program.inputs.forcing[node.slot]
    return unpack_forcing(walk.inputs.forcing[node.slot], slot)


def _read_time(walk: BlockWalk, node: ReadTime) -> jax.Array:
    return jnp.asarray(_argument(walk, "t"), jnp.float64)


def _read_step_size(walk: BlockWalk, node: ReadStepSize) -> jax.Array:
    return jnp.asarray(_argument(walk, "dt"), jnp.float64)


def _read_origin(walk: BlockWalk, node: ReadOrigin) -> jax.Array:
    return jnp.asarray(_argument(walk, "origin")[node.axis_slot], jnp.int64)


def _read_lane_coordinate(walk: BlockWalk, node: ReadLaneCoordinate) -> jax.Array:
    return jnp.asarray(_argument(walk, "cells")[node.axis_slot], jnp.int64) - 1


# --------------------------------------------------------------------------- #
# Elementwise nodes
# --------------------------------------------------------------------------- #


def _log10(x: jax.Array) -> jax.Array:
    """The base 10 logarithm, exact at the powers of ten a float holds exactly.

    JAX's ``log10`` is one unit in the last place short at some of them, 10 and
    100 included, and ``floor`` then counts one digit too few. Those results are
    read from a table instead.
    """
    count = 23 if x.dtype == jnp.float64 else 11
    powers = jnp.asarray([float(10**k) for k in range(count)], x.dtype)
    found = jnp.log10(x)
    whole = jnp.clip(jnp.round(found), 0, count - 1)
    return jnp.where(powers[whole.astype(jnp.int32)] == x, whole, found)


_UNARY: dict[str, Callable[[jax.Array], jax.Array]] = {
    "negate": lax.neg,
    "exp": jnp.exp,
    "log": jnp.log,
    "log10": _log10,
    "sqrt": lax.sqrt,
    "abs": lax.abs,
    "sign": lax.sign,
    "sin": jnp.sin,
    "cos": jnp.cos,
    "tan": jnp.tan,
    "asin": jnp.arcsin,
    "acos": jnp.arccos,
    "atan": jnp.arctan,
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


def _divisor_is_rewritten(block: Block, divisor: ValueId) -> bool:
    """Whether XLA may turn a division by ``divisor`` into a product.

    It does so when the divisor is one constant number, a square root or a power.
    A parameter is a constant too when the caller closes over it. Nodes that only
    move values are looked through, because XLA drops one that moves nothing. A
    call's code is merged into its caller, so its arguments and results may be
    anything.
    """
    kind = block.type_of(divisor)
    # Protecting a single number costs nothing.
    if not kind.shape or kind.cadence <= Cadence.PARAMETER or divisor < len(block.parameters):
        return True
    node = block.nodes[divisor - len(block.parameters)]
    if isinstance(node, Unary):
        return node.op == "sqrt"
    if isinstance(node, Binary):
        return node.op == "power"
    if isinstance(node, (Gather, Reshape, Transpose, Broadcast)):
        return _divisor_is_rewritten(block, node.x)
    if isinstance(node, (Concatenate, Assemble)):
        return any(_divisor_is_rewritten(block, v) for v in operands(node))
    return isinstance(node, Call)


def _divide(walk: BlockWalk, node: Binary) -> jax.Array:
    """A true division: a quotient that a float can hold exactly comes out exact.

    XLA turns ``x / c`` into ``x * (1 / c)``, whose last bit can be wrong. This is
    not a matter of tolerance: ``floor``, ``ceil``, rounding, comparisons,
    conversions to integers and subscripts turn an error in the last bit into one
    of a whole unit. The barrier hides what the divisor is.
    """
    x, y = walk.value(node.x), walk.value(node.y)
    if _divisor_is_rewritten(walk.current, node.y):
        y = lax.optimization_barrier(y)
    return lax.div(*_spread(x, y))


def _binary(walk: BlockWalk, node: Binary) -> jax.Array:
    if node.op == "divide":
        return _divide(walk, node)
    return _BINARY[node.op](*_spread(walk.value(node.x), walk.value(node.y)))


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
    dtype = walk.value(node.pieces[0][1]).dtype if node.pieces else jnp.float64
    pieces = [
        (box, jnp.broadcast_to(walk.value(value), box_shape(box)))
        for box, value in node.pieces
        if 0 not in box_shape(box)
    ]
    axis = _joined_axis(node.shape, [box for box, _ in pieces])
    if axis is not None:
        return lax.concatenate([value for _, value in pieces], axis)
    result = jnp.zeros(node.shape, dtype)
    for box, value in pieces:
        result = lax.dynamic_update_slice(result, value, [start for start, _ in box])
    return result


def _joined_axis(shape: Shape, boxes: Sequence[Box]) -> int | None:
    """The axis along which ``boxes`` in their order fill an array of ``shape``
    end to end, or ``None`` when they do not."""
    for axis, extent in enumerate(shape):
        stops = [0, *(box[axis][1] for box in boxes)]
        across = [n for k, n in enumerate(shape) if k != axis]
        if (
            stops[-1] == extent > 0
            and all(box[axis][0] == stop for box, stop in zip(boxes, stops))
            and all(
                [stop - start for start, stop in (*box[:axis], *box[axis + 1 :])] == across
                for box in boxes
            )
        ):
            return axis
    return None


_EMITTERS: dict[type[Node], Callable[[BlockWalk, Any], jax.Array]] = {
    Constant: _constant,
    ReadState: _read_state,
    ReadParameter: _read_parameter,
    ReadForcing: _read_forcing,
    ReadTime: _read_time,
    ReadStepSize: _read_step_size,
    ReadOrigin: _read_origin,
    ReadLaneCoordinate: _read_lane_coordinate,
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
    Sweep: lambda walk, node: walk.result(node, emit_sweep),
    Call: lambda walk, node: walk.result(node, emit_call),
}
