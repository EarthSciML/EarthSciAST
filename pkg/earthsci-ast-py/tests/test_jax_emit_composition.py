"""A fragment as part of a caller's own JAX program: inside ``jit``, loops and
``vmap`` it agrees with the fragment compiled alone, and it is traced once."""

from __future__ import annotations

import numpy as np
import pytest

from earthsci_ast.array_program import Builder, WholeDomain, verify
from earthsci_ast.array_program.nodes import (
    Affine,
    ArrayProgram,
    AxisPosition,
    Fold,
    ForcingSlot,
    Gather,
    InputSignature,
    IntegerValue,
    Output,
    ParameterSlot,
    PositionValue,
    ReadForcing,
    ReadParameter,
    ReadState,
    ReadTime,
    Reshape,
    StateBlock,
    Sweep,
    ValueType,
    WriteBlock,
)
from jax_emit_helpers import ALGEBRAIC, arguments, program_of

pytestmark = pytest.mark.usefixtures("jax")

CELLS = 24
COLUMN = Affine.of(0, [(AxisPosition(0), 1)])


def _shifted(builder: Builder, x: int, offset: int, rule: str = "ghost") -> int:
    form = Affine(offset, COLUMN.terms)
    return builder.add(Gather(x, (form,), (rule,), (CELLS,)))


def _model() -> ArrayProgram:
    """Diffusion, a forcing at a phase that moves with time, a reduction, and a
    solve that sweeps along the cells. A check fails where the state exceeds the
    second parameter, and shows the one-based cell."""
    builder = Builder()
    u = builder.add(ReadState("u", "u"), ValueType((CELLS,)))
    forcing = builder.add(ReadForcing(0), ValueType((CELLS,)))
    rate, limit = builder.add(ReadParameter(0)), builder.add(ReadParameter(1))
    time = builder.add(ReadTime(), ValueType(()))

    neighbours = builder.binary("add", _shifted(builder, u, -1), _shifted(builder, u, 1))
    twice = builder.binary("multiply", builder.constant(2.0), u)
    diffusion = builder.binary("multiply", rate, builder.binary("subtract", neighbours, twice))
    source = builder.binary("multiply", forcing, builder.unary("sin", time))
    zero = builder.constant(0.0)
    total = builder.add(Fold("add", builder.binary("power", u, builder.constant(1.5)), zero))
    explicit = builder.binary("add", diffusion, builder.binary("divide", source, total))

    row = ValueType((CELLS,))
    with builder.subblock([ValueType((), "int64"), row]) as body:
        counter, held = body.own
        here = Affine.of(0, [(IntegerValue(counter), 1)])
        before = body.add(Gather(held, (Affine(-1, here.terms),), ("ghost",), ()))
        right = body.add(Gather(explicit, (here,), ("inside",), ()))
        cell = body.binary("add", right, body.binary("multiply", body.constant(0.4), before))
        written = body.add(WriteBlock(held, body.add(Reshape(cell, (1,))), (here,)))
        block = body.close([written])
    start = builder.constant(np.zeros(CELLS))
    swept = builder.add(Sweep(CELLS, (start,), block, 0))

    cells = builder.add(PositionValue(Affine(1, COLUMN.terms), (CELLS,)))
    too_large = builder.compare("greater", u, limit)
    builder.check("E_TOO_LARGE", "equation D(u)", too_large, [cells], "cell {0}")
    program = builder.finish(
        WholeDomain(),
        InputSignature(
            state=(StateBlock("u", (CELLS,), 0, (1,)),),
            parameters=(ParameterSlot("rate", 0.1), ParameterSlot("limit", 10.0)),
            forcing=(ForcingSlot("F", "field", (CELLS,)),),
        ),
        [Output("derivative", "u", swept, ((0, CELLS),))],
    )
    verify(program)
    return program


class _Traced:
    """A fragment that counts how often it is traced."""

    def __init__(self) -> None:
        from earthsci_ast.jax_compiler.emit import emit

        self._fragment = emit(_model())
        self.traces = 0

    def __call__(self, u, p, t, forcing):
        self.traces += 1
        return self._fragment(u, np.zeros(0), p, t, forcing)


@pytest.fixture
def fragment(jax) -> _Traced:
    return _Traced()


@pytest.fixture
def alone(jax):
    """The fragment compiled by itself, called with one set of arguments."""
    compiled = jax.jit(_Traced())
    return lambda u, p, t, f: np.asarray(compiled(u, p, t, (f,)).value)


RNG = np.random.default_rng(31)
P = np.array([0.1, 10.0])
STATES = RNG.uniform(0.5, 1.5, (5, CELLS))
TIMES = np.linspace(0.2, 1.4, 5)
FORCINGS = RNG.uniform(-1.0, 1.0, (5, CELLS))


def _close(found, expected) -> None:
    # Inside another program the compiler may group operations another way, so
    # the comparison has the algebraic tolerance, relative to the largest cell
    # because the neighbours of a cell may cancel.
    scale = np.abs(expected).max(axis=-1, keepdims=True)
    np.testing.assert_allclose(found / scale, expected / scale, rtol=0.0, atol=ALGEBRAIC)


def _expected(alone) -> np.ndarray:
    return np.stack([alone(u, P, t, f) for u, t, f in zip(STATES, TIMES, FORCINGS)])


def test_the_model_does_what_it_says(alone) -> None:
    u, f = STATES[0], FORCINGS[0]
    padded = np.concatenate([[0.0], u, [0.0]])
    explicit = 0.1 * (padded[:-2] + padded[2:] - 2 * u) + f * np.sin(0.3) / np.sum(u**1.5)
    expected = np.zeros(CELLS)
    for k in range(CELLS):
        expected[k] = explicit[k] + (0.4 * expected[k - 1] if k else 0.0)
    _close(alone(u, P, 0.3, f), expected)


def test_inside_a_callers_jit(jax, fragment: _Traced, alone) -> None:
    @jax.jit
    def step(u, t, f):
        return 2.0 * fragment(u, P, t, (f,)).value

    found = np.stack([step(u, t, f) for u, t, f in zip(STATES, TIMES, FORCINGS)])
    _close(found, 2.0 * _expected(alone))
    assert fragment.traces == 1


def test_inside_a_callers_scan(jax, fragment: _Traced, alone) -> None:
    @jax.jit
    def every(states, times, forcings):
        def step(_, x):
            return None, fragment(x[0], P, x[1], (x[2],)).value

        return jax.lax.scan(step, None, (states, times, forcings))[1]

    _close(every(STATES, TIMES, FORCINGS), _expected(alone))
    assert fragment.traces <= 2  # JAX may trace the body of a loop twice


def test_inside_a_callers_vmap(jax, fragment: _Traced, alone) -> None:
    batched = jax.jit(jax.vmap(lambda u, t, f: fragment(u, P, t, (f,)).value))
    _close(batched(STATES, TIMES, FORCINGS), _expected(alone))
    assert fragment.traces == 1


def _euler(jax, fragment, steps: int):
    """An integration that stops at the first fault and returns its record."""
    from jax import lax

    from earthsci_ast.jax_compiler.faults import combine_faults, no_fault

    def integrate(u, p, forcing):
        def go_on(state):
            k, _, record = state
            return (k < steps) & (record.index < 0)

        def step(state):
            k, u, record = state
            du, checks = fragment(u, p, 0.1 * k, forcing)
            return k + 1, u + 0.1 * du, combine_faults(record, checks)

        return lax.while_loop(go_on, step, (0, u, no_fault()))

    return integrate


def test_inside_a_callers_while_loop(jax, fragment: _Traced, alone) -> None:
    integrate = jax.jit(_euler(jax, fragment, 6))
    for p in (P, np.array([0.2, 10.0])):
        for f in FORCINGS[:3]:
            expected = STATES[0]
            for k in range(6):
                expected = expected + 0.1 * alone(expected, p, 0.1 * k, f)
            steps, found, record = integrate(STATES[0], p, (f,))
            assert (steps, record.index) == (6, -1)
            _close(found, expected)
    assert integrate._cache_size() == 1
    assert fragment.traces <= 2


def test_a_fault_is_carried_through_a_callers_loop(jax, fragment: _Traced) -> None:
    from earthsci_ast.jax_compiler.faults import first_fault

    # Nothing pulls the state down here, so it grows past the limit in time.
    limit, forcing = np.array([0.0, 2.0]), np.zeros(CELLS)
    forcing[6] = 400.0
    integrate = _euler(jax, fragment, 1000)
    steps, u, record = jax.jit(integrate)(STATES[0], limit, (forcing,))
    assert steps < 1000
    assert record.element == int(np.argmax(u > 2.0)) == 6
    assert str(first_fault(_model(), record)) == "E_TOO_LARGE: cell 7 in equation D(u)"

    # Side by side, one integration fails and the other is not disturbed.
    both = jax.jit(jax.vmap(_euler(jax, fragment, 20), (0, None, 0)))
    forcings = np.stack([np.zeros(CELLS), forcing])
    states = np.stack([STATES[0], STATES[0]])
    steps, _, records = both(states, limit, (forcings,))
    np.testing.assert_array_equal(records.index, [-1, 0])
    assert steps[0] == 20 > steps[1]
    assert "(lane 1)" in str(first_fault(_model(), records))


def test_new_parameters_and_forcing_trace_nothing(jax, fragment: _Traced) -> None:
    compiled = jax.jit(fragment)
    results = [
        compiled(STATES[0], np.array([rate, 10.0]), t, (f,)).value
        for rate, t, f in zip((0.1, 0.2, 0.3), TIMES, FORCINGS)
    ]
    assert not np.array_equal(results[0], results[1])
    assert fragment.traces == 1
    assert compiled._cache_size() == 1


def test_a_compiled_fragment_repeats_its_bits(jax, fragment: _Traced) -> None:
    compiled = jax.jit(fragment)
    first = compiled(STATES[0], P, 0.3, (FORCINGS[0],)).value
    for _ in range(3):
        again = compiled(STATES[0], P, 0.3, (FORCINGS[0],)).value
        np.testing.assert_array_equal(again, first)


def test_a_value_read_at_two_places_is_computed_once(jax) -> None:
    from earthsci_ast.jax_compiler.emit import emit

    def chain(stages: int):
        def build(builder: Builder, x: int) -> int:
            for _ in range(stages):
                x = builder.binary("add", _shifted(builder, x, -1), _shifted(builder, x, 1))
                x = builder.binary("multiply", x, builder.constant(0.37))
            return x

        return build

    def operations(stages: int) -> float:
        x = np.ones(CELLS)
        compiled = jax.jit(emit(program_of(chain(stages), x))).lower(*arguments(x)).compile()
        return compiled.cost_analysis()["flops"]

    assert operations(8) == 8 * operations(1)
