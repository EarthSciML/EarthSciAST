"""Quotients that are whole numbers come out exact, so that what follows them
cannot be off by one. XLA replaces some divisions by products, which are not.

The results are integers, so every comparison here is exact.
"""

from __future__ import annotations

from collections.abc import Callable

import numpy as np
import pytest

from earthsci_ast.array_program import Builder, WholeDomain
from earthsci_ast.array_program.nodes import (
    Affine,
    Assemble,
    AxisPosition,
    Broadcast,
    Call,
    Convert,
    ForcingSlot,
    Gather,
    InputSignature,
    Output,
    ParameterSlot,
    ReadForcing,
    ReadParameter,
    ReadState,
    ReadTime,
    Reshape,
    RoundSubscript,
    StateBlock,
    Sweep,
    Transpose,
    ValueType,
)
from jax_emit_helpers import run

pytestmark = pytest.mark.usefixtures("jax")

COUNT = 20_000
#: A divisor whose reciprocal is rounded. Its products with the counts are exact.
DIVISOR = {"float64": 3_600_000.0, "float32": 49.0}
WHOLE = np.arange(1.0, COUNT + 1)


class _Sources:
    """The inputs a divisor is made from, in the type ``kind``. Each is the divisor
    of that type, or its square, or the exponent that turns one into the other."""

    def __init__(self, builder: Builder, kind: str) -> None:
        self.builder = builder
        self.kind = kind
        self.divisor = DIVISOR[kind]
        self.vector = ValueType((COUNT,), kind)
        self.square = builder.add(ReadState("u", "square"), self.vector)
        self.parameter = builder.add(ReadParameter(0), ValueType((), kind))
        self.forcing = builder.add(ReadForcing(0), self.vector)
        self.time = builder.convert(builder.add(ReadTime(), ValueType(())), kind)

    def constant(self, value) -> int:
        return self.builder.constant(value, self.kind)

    def root(self) -> int:
        return self.builder.unary("sqrt", self.square)


def _called_root(s: _Sources) -> int:
    with s.builder.subblock([s.vector]) as body:
        s.builder._tables.functions.append(body.close([body.unary("sqrt", body.own[0])]))
    return s.builder.add(Call(0, (s.square,), 0))


def _whole(s: _Sources, x: int) -> int:
    form = Affine.of(0, [(AxisPosition(0), 1)])
    return s.builder.add(Gather(x, (form,), ("inside",), (COUNT,)))


#: Forms of a divisor. All but the arrays that are read as they are go wrong when
#: nothing protects them.
DIVISORS: dict[str, Callable[[_Sources], int]] = {
    "constant": lambda s: s.constant(s.divisor),
    "array of one constant": lambda s: s.constant(np.full(COUNT, s.divisor)),
    "broadcast constant": lambda s: s.builder.add(Broadcast(s.constant(s.divisor), (COUNT,), ())),
    "product of constants": lambda s: s.builder.binary(
        "multiply", s.constant(s.divisor / 7), s.constant(7.0)
    ),
    "negated constant": lambda s: s.builder.unary("negate", s.constant(-s.divisor)),
    "converted constant": lambda s: s.builder.add(
        Convert(s.builder.constant(int(s.divisor), "int64"), s.kind)
    ),
    "parameter": lambda s: s.parameter,
    "broadcast parameter": lambda s: s.builder.add(Broadcast(s.parameter, (COUNT,), ())),
    "forcing": lambda s: s.forcing,
    "time": lambda s: s.time,
    "square root": _Sources.root,
    "square root of a parameter": lambda s: s.builder.unary(
        "sqrt", s.builder.binary("multiply", s.parameter, s.parameter)
    ),
    "square root read whole": lambda s: _whole(s, s.root()),
    "square root reshaped": lambda s: s.builder.add(Reshape(s.root(), (COUNT,))),
    "square root transposed": lambda s: s.builder.add(Transpose(s.root(), (0,))),
    "square root assembled": lambda s: s.builder.add(
        Assemble((COUNT,), ((((0, COUNT),), s.root()),))
    ),
    "square root from a function": _called_root,
    "power with a literal exponent": lambda s: s.builder.binary("power", s.square, s.constant(0.5)),
    "power": lambda s: s.builder.binary(
        "power", s.square, s.builder.binary("divide", s.parameter, s.constant(2 * s.divisor))
    ),
}


def _program(divisor: Callable[[_Sources], int], remainder: bool, kind: str):
    """The quotient of multiples of the divisor by it, and what jumps with it. XLA treats
    a divisor that nothing else reads in its own way, and the remainder is what
    else reads it here."""
    builder = Builder()
    sources = _Sources(builder, kind)
    x = builder.add(ReadState("u", "x"), sources.vector)
    d = divisor(sources)
    quotient = builder.binary("divide", x, d)
    down = builder.unary("floor", quotient)
    whole = sources.constant(WHOLE)
    values = {
        "floor": down,
        "ceil": builder.unary("ceil", quotient),
        "at least": builder.compare("greater_equal", quotient, whole),
        "at most": builder.compare("less_equal", quotient, whole),
        "integer": builder.add(Convert(quotient, "int64")),
        "subscript": builder.add(RoundSubscript(quotient)),
    }
    if remainder:  # x - d * floor(x / d)
        values["mod"] = builder.binary("subtract", x, builder.binary("multiply", d, down))
    inputs = InputSignature(
        state=(
            StateBlock("x", (COUNT,), 0, (1,), kind),
            StateBlock("square", (COUNT,), COUNT, (1,), kind),
        ),
        parameters=(ParameterSlot("divisor", None, kind),),
        forcing=(ForcingSlot("divisors", "field", (COUNT,), kind),),
    )
    outputs = [Output("observed", n, v, ((0, COUNT),)) for n, v in values.items()]
    return builder.finish(WholeDomain(), inputs, outputs)


EXPECTED = {
    "floor": WHOLE,
    "ceil": WHOLE,
    "at least": np.ones(COUNT, bool),
    "at most": np.ones(COUNT, bool),
    "mod": np.zeros(COUNT),
    "integer": WHOLE.astype(np.int64),
    "subscript": WHOLE.astype(np.int64) - 1,
}


def _arguments(kind: str) -> tuple:
    divisor = DIVISOR[kind]
    state = np.concatenate([WHOLE * divisor, np.full(COUNT, divisor**2)]).astype(kind)
    parameters, forcing = np.full(1, divisor, kind), np.full(COUNT, divisor, kind)
    return state, (parameters, divisor, (forcing,))


@pytest.mark.parametrize("kind", DIVISOR)
@pytest.mark.parametrize("remainder", [False, True], ids=["alone", "with remainder"])
@pytest.mark.parametrize("form", DIVISORS)
def test_a_whole_quotient_is_exact(jax, form: str, remainder: bool, kind: str) -> None:
    from jax import lax

    from earthsci_ast.jax_compiler.emit import emit

    fragment = emit(_program(DIVISORS[form], remainder, kind))
    state, rest = _arguments(kind)
    whole = {n: v for n, v in EXPECTED.items() if n != "mod" or remainder}

    @jax.jit
    def closed_over(u):
        return fragment(u, *rest).value

    @jax.jit
    def in_a_loop(u, p, t, forcing):
        kinds = jax.eval_shape(fragment, u, p, t, forcing).value
        start = {name: np.zeros(kind.shape, kind.dtype) for name, kind in kinds.items()}

        def step(held):
            return held[0] + 1, fragment(u, p, t, forcing).value

        return lax.while_loop(lambda held: held[0] < 2, step, (0, start))[1]

    @jax.jit
    def closed_over_in_a_loop(u):
        return in_a_loop(u, *rest)

    found = {
        "alone": jax.jit(fragment)(state, *rest).value,
        "in a caller's program": closed_over(state),
        "in a caller's loop": in_a_loop(state, *rest),
        "in a caller's loop, closed over": closed_over_in_a_loop(state),
        "one state of several": jax.tree.map(
            lambda v: v[1], jax.jit(jax.vmap(closed_over))(np.stack([0 * state + 1, state]))
        ),
    }
    for where, values in found.items():
        for name, expected in whole.items():
            wrong = int(np.sum(np.asarray(values[name]) != expected))
            assert wrong == 0, f"{name} {where}: {wrong} of {COUNT} are wrong"


@pytest.mark.parametrize("kind", DIVISOR)
def test_a_whole_quotient_is_exact_in_a_loop_body(jax, kind: str) -> None:
    divisor = DIVISOR[kind]

    def build(builder: Builder, x: int, square: int) -> int:
        with builder.subblock([ValueType((), "int64"), ValueType((COUNT,), kind)]) as body:
            hours = body.binary("divide", x, body.constant(divisor, kind))
            again = body.binary("divide", x, body.unary("sqrt", square))
            total = body.binary("add", body.unary("floor", hours), body.unary("floor", again))
            block = body.close([body.binary("add", body.own[1], total)])
        return builder.add(Sweep(3, (builder.constant(np.zeros(COUNT), kind),), block, 0))

    found = run(build, (WHOLE * divisor).astype(kind), np.full(COUNT, divisor**2, kind))
    np.testing.assert_array_equal(found, 6 * WHOLE)
