"""The program of a real document inside a caller's own compiled loop: one trace
serves every forcing set and parameter vector, each step agrees with ``native``,
and a failed check comes back as a value."""

from __future__ import annotations

from collections.abc import Callable
from typing import NamedTuple

import numpy as np
import pytest
from array_program_helpers import ALGEBRAIC
from public_program_helpers import GRIDDED, PUBLIC_SUITE, NativeReference, assert_same_fields

import earthsci_ast as esa

STEPS = 40
STEP_SIZE = 0.05
RNG = np.random.default_rng(17)


class _Run(NamedTuple):
    """What a loop returns: the state and the derivative of each step, the number
    of steps taken, and the record of the first check that failed."""

    states: np.ndarray
    derivatives: np.ndarray
    count: np.ndarray
    fault: object


class _Caller:
    """A caller's explicit Euler loop around a fragment, which stops at a fault."""

    def __init__(self, program: esa.RhsProgram) -> None:
        self._fragment = program.fragment
        #: How often JAX traced a function that holds the loop.
        self.traces = 0

    def integrate(self, u, p, forcing) -> _Run:
        import jax.numpy as jnp
        from jax import lax

        from earthsci_ast.jax_compiler.faults import no_fault

        self.traces += 1

        def going(carry):
            _, count, fault, _, _ = carry
            return (count < STEPS) & (fault.index < 0)

        def step(carry):
            u, count, _, states, derivatives = carry
            du, fault = self._fragment(u, jnp.zeros(0), p, STEP_SIZE * count, forcing)
            states = states.at[count].set(u)
            derivatives = derivatives.at[count].set(du)
            u = jnp.where(fault.index < 0, u + STEP_SIZE * du, u)
            return u, count + 1, fault, states, derivatives

        nothing = jnp.zeros((STEPS, u.size))
        start = (u, jnp.int32(0), no_fault(), nothing, nothing)
        _, count, fault, states, derivatives = lax.while_loop(going, step, start)
        return _Run(states, derivatives, count, fault)


def _program(path) -> esa.RhsProgram:
    return esa.rhs_program(esa.esm_problem(str(path), (0.0, 1.0), compiler="jax"))


@pytest.fixture
def gridded(jax) -> esa.RhsProgram:
    return _program(GRIDDED)


@pytest.fixture
def forcings(gridded) -> list[esa.ForcingSet]:
    """The default set, and one with another ``emis``."""
    default = esa.default_forcing_set(gridded)
    emis = gridded.forcing_slots[0]
    sample = RNG.uniform(0.5, 1.5, emis.shape)
    return [default, esa.replace_forcing(default, 0, esa.forcing_from_sample(sample, emis))]


def _assert_steps_agree(
    program: esa.RhsProgram, run: _Run, forcing: esa.ForcingSet, overrides: dict[str, float]
) -> None:
    """``native`` at the state and time of each step gives the step's derivative,
    and each state is the last one plus its step."""
    reference = NativeReference(GRIDDED, program)
    problem = reference.problem(forcing, overrides)
    assert int(run.count) == STEPS
    assert int(run.fault.index) == -1
    states, derivatives = np.asarray(run.states), np.asarray(run.derivatives)
    for count in range(STEPS):
        expected = reference.derivative(problem, states[count], STEP_SIZE * count)
        # Sums, products and quotients of a few terms, relative to the largest
        # element of each field. The states are the loop's, so nothing adds up.
        assert_same_fields(program, derivatives[count], expected, ALGEBRAIC)
    after = states[:-1] + STEP_SIZE * derivatives[:-1]
    # One product and one sum.
    np.testing.assert_allclose(states[1:], after, rtol=0.0, atol=ALGEBRAIC * np.abs(after).max())


CHANGES: list[tuple[int, dict[str, float]]] = [
    (0, {}),
    (1, {}),
    (1, {"Grid2D.k": 0.3}),
]


def test_a_loop_serves_every_forcing_set_and_parameter_vector(
    jax, gridded, forcings, compilations: list[float]
) -> None:
    caller = _Caller(gridded)
    integrate = jax.jit(caller.integrate)
    u = RNG.uniform(0.5, 1.5, gridded.n_states)
    runs = []
    for which, overrides in CHANGES:
        p = esa.parameter_vector(gridded, overrides)
        runs.append(integrate(u, p, forcings[which].buffers))
        if len(runs) == 1:
            compilations.clear()
    assert caller.traces == 1
    assert compilations == []
    ends = [np.asarray(run.states[-1]) for run in runs]
    assert not np.allclose(ends[0], ends[1])
    assert not np.allclose(ends[1], ends[2])
    for run, (which, overrides) in zip(runs, CHANGES):
        _assert_steps_agree(gridded, run, forcings[which], overrides)


def test_a_loop_over_a_batch_of_states(jax, gridded, forcings) -> None:
    caller = _Caller(gridded)
    integrate = jax.jit(jax.vmap(caller.integrate, in_axes=(0, None, None)))
    batch = RNG.uniform(0.5, 1.5, (4, gridded.n_states))
    for which, overrides in CHANGES:
        p = esa.parameter_vector(gridded, overrides)
        runs = integrate(batch, p, forcings[which].buffers)
        for lane in range(len(batch)):
            run = jax.tree.map(lambda leaf, lane=lane: leaf[lane], runs)
            _assert_steps_agree(gridded, run, forcings[which], overrides)
    assert caller.traces == 1


@pytest.fixture
def faulting(jax) -> tuple[esa.RhsProgram, Callable[[float], np.ndarray]]:
    """A document that reads an array of 5 at a subscript computed from the state
    ``w``, and a state for each start of ``w``."""
    program = _program(PUBLIC_SUITE / "fixtures" / "fault_state_gather.esm")
    names = [block.name for block in program.state_layout]
    return program, lambda w: np.array([w if n == "FaultGather.w" else 0.0 for n in names])


#: The evaluation that fails, or ``None``, for each start of ``w``. The subscript
#: is ``1 + floor(w)`` into 5 elements, and ``w`` falls by 0.1 a step, so that 2.25
#: is below 0 after 23 steps.
STARTS: list[tuple[float, int | None]] = [(4.75, None), (2.25, 24), (7.5, 1)]


def _assert_fault(program: esa.RhsProgram, fault, expected: int | None) -> None:
    from earthsci_ast.jax_compiler.faults import first_fault

    error = first_fault(program.program, fault)
    assert getattr(error, "code", None) == (expected and "E_TREEWALK_CONSTARRAY_OOB")


def test_a_failed_check_in_a_loop_is_a_value(jax, faulting) -> None:
    program, state = faulting
    integrate = jax.jit(_Caller(program).integrate)
    for w, failing in STARTS:
        run = integrate(state(w), esa.parameter_vector(program), ())
        assert int(run.count) == (failing or STEPS)
        _assert_fault(program, run.fault, failing)


def test_a_failed_check_in_a_batch_belongs_to_its_member(jax, faulting) -> None:
    program, state = faulting
    integrate = jax.jit(jax.vmap(_Caller(program).integrate, in_axes=(0, None, None)))
    states = np.stack([state(w) for w, _ in STARTS])
    runs = integrate(states, esa.parameter_vector(program), ())
    for member, (_, failing) in enumerate(STARTS):
        assert int(runs.count[member]) == (failing or STEPS)
        fault = jax.tree.map(lambda leaf, member=member: leaf[member], runs.fault)
        _assert_fault(program, fault, failing)
