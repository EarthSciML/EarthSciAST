"""Builds a Problem's right-hand side with JAX."""

from __future__ import annotations

import copy
from collections.abc import Callable, Mapping, Sequence
from typing import Any

import jax
import numpy as np

from ..array_program import ArrayProgram, LoweringOptions, WholeDomain, lower_system
from ..array_program.expressions import COMPILER
from ..array_program.initial import lower_initial_state
from ..array_program.names import classify_names, order_live_observeds
from ..compiler import CompilerRefusedRuleError, RuleTier, active_policy, use_policy
from ..esm_types import Expr
from ..flatten import FlattenedSystem
from ..prepared_system import PreparedSystem, prepare_system, refuse_unset_states
from ..simulation_array import _element_names
from ..sympy_bridge import SimulationError
from .emit import FragmentOutput, emit
from .faults import first_fault
from .forcing import ForcingSet, default_forcing


def evaluate_constants(program: ArrayProgram) -> list[np.ndarray]:
    """Run a program that reads no input: the evaluator a lowering is given."""
    nothing = np.zeros(0)
    output = jax.jit(emit(program))(nothing, nothing, 0.0, ())
    fault = first_fault(program, output.checks)
    if fault is not None:
        raise fault
    assert isinstance(output.value, dict)
    return [np.asarray(output.value[o.name]) for o in program.outputs]


class ArrayProblemBuild:
    """A compiled right-hand side and what a Problem reads from its build.

    The parameters and the forcing are arguments of the compiled function, so
    :meth:`with_parameters` and :meth:`with_forcing` compile nothing.
    """

    def __init__(self, prepared: PreparedSystem, y0: np.ndarray) -> None:
        self._prepared = prepared
        self.y0 = y0
        self.total_size = prepared.total_size
        self.state_names = prepared.state_names
        self.shapes = prepared.shapes
        self.state_layout = prepared.state_layout
        self.elem_names = _element_names(prepared.state_names, prepared.shapes)
        self.ordered_observed: list[tuple[str, Expr]] = prepared.ordered_observed
        self.param_values = prepared.param_values
        self.input_arrays = prepared.input_arrays
        #: Observeds that depend on nothing but build-time data, by name.
        self.static_observed_values: dict[str, float] = {}
        self.static_derived_rings: dict[str, np.ndarray] = {}
        #: What the ``initialization`` strip class removed.
        self.init_stripped: Any = None

        self.program = self._lower(LoweringOptions())
        self._names = classify_names(prepared)
        every = [name for name, _ in prepared.ordered_observed]
        #: Why each observed that cannot be computed cannot be.
        _, self.static_skip_reasons = order_live_observeds(prepared, self._names, ())
        self._observeds = [name for name in every if name not in self.static_skip_reasons]
        # Lowered now so that a refusal is a construction error, and compiled when
        # a value is first asked for.
        observed = self._lower(LoweringOptions(derivatives=False, observeds=tuple(self._observeds)))
        self.forcing: ForcingSet = default_forcing(self.program, prepared.input_arrays)
        self._p = self._parameter_vector(prepared.param_values)
        self._derivative = jax.jit(emit(self.program))
        self._compiled_observeds: dict[tuple[str, ...], Callable[..., FragmentOutput]] = {}
        self._report(observed)

    def _lower(self, options: LoweringOptions) -> ArrayProgram:
        return lower_system(self._prepared, WholeDomain(), options, evaluate_constants)

    def _report(self, observed: ArrayProgram) -> None:
        policy = active_policy()
        if policy is None:
            return
        for program, phase in ((self.program, "rhs"), (observed, "observed-output")):
            for rule in program.rules:
                policy.report.add(RuleTier(rule, phase, "array_program"))

    def _parameter_vector(self, values: Mapping[str, float]) -> np.ndarray:
        slots = self.program.inputs.parameters
        return np.array([values[slot.name] for slot in slots], dtype=np.float64)

    # -- evaluation -------------------------------------------------------------- #

    def rhs_function(self, t: float, y: Any) -> np.ndarray:
        """The derivative at ``(t, y)`` as a new array. Raises the first failed
        check, and for a derivative that is not finite."""
        u = np.asarray(y, dtype=np.float64)
        output = self._derivative(u, np.zeros(0), self._p, np.float64(t), self.forcing.buffers)
        fault = first_fault(self.program, output.checks)
        if fault is not None:
            raise fault
        du = np.array(output.value)
        if du.dtype != np.float64:
            raise SimulationError(
                "JAX's 64-bit mode was turned off after this Problem was built with "
                "compiler='jax'; turn it on again with "
                "`jax.config.update('jax_enable_x64', True)`"
            )
        if not np.isfinite(du).all():
            raise SimulationError("Non-finite derivatives encountered")
        return du

    def observed_values(self, names: Sequence[str], t: float, y: Any) -> dict[str, np.ndarray]:
        """The values of observeds, by flattened name, at ``(t, y)``."""
        wanted = tuple(names)
        for name in wanted:
            if name not in self._observeds:
                reason = self.static_skip_reasons.get(name, "this system defines no such observed")
                raise SimulationError(f"observed '{name}' has no value: {reason}")
        if not wanted:
            return {}
        if wanted not in self._compiled_observeds:
            program = self._lower(LoweringOptions(derivatives=False, observeds=wanted))
            self._compiled_observeds[wanted] = jax.jit(emit(program))
        u = np.asarray(y, dtype=np.float64)
        output = self._compiled_observeds[wanted](u, self._p, np.float64(t), self.forcing.buffers)
        assert isinstance(output.value, dict)
        return {name: np.asarray(output.value[name]) for name in wanted}

    # -- the same compiled functions with other arguments -------------------------- #

    def with_parameters(self, p: Mapping[str, float]) -> ArrayProblemBuild:
        """This build with the scalar parameters ``p``, by flattened name,
        replaced. The initial state stays as it is."""
        slots = {slot.name for slot in self.program.inputs.parameters}
        for name in p:
            if name in self.program.inputs.baked_parameters:
                raise SimulationError(
                    f"parameter '{name}' shaped the compiled program; build a new Problem to "
                    "change it"
                )
            if name not in slots:
                raise SimulationError(f"'{name}' is not a scalar parameter of this system")
        other = copy.copy(self)
        other.param_values = dict(self.param_values)
        for key in self.param_values:  # flattened names and their bare aliases
            entry = self._names.resolve(key)
            if entry is not None and entry.name in p:
                other.param_values[key] = float(p[entry.name])
        other._p = other._parameter_vector(other.param_values)
        return other

    def with_forcing(self, buffers: Mapping[str, np.ndarray]) -> ArrayProblemBuild:
        """This build with the named forcing arrays replaced."""
        raise SimulationError("compiler='jax' cannot replace a forcing array yet")


def build_array_problem(
    flat: FlattenedSystem,
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    **preparation: Any,
) -> ArrayProblemBuild:
    """Prepare, lower and compile a system, and run its right-hand side once at
    the initial state.

    The arguments are those of :func:`~earthsci_ast.prepared_system.prepare_system`.
    A rule that cannot be lowered is ``compiler_refused_rule``. A right-hand side
    that fails at the initial state still builds, and fails when it is used.
    """
    # What preparation evaluates is set-up shared by every compiler, not a rule
    # this one lowered, so it stays out of the report.
    with use_policy(None):
        prepared = prepare_system(flat, parameters, initial_conditions, **preparation)
    if prepared.refreshable_inputs & set(prepared.input_arrays):
        raise CompilerRefusedRuleError(
            COMPILER, "the time-varying inputs", "a forcing array cannot be lowered"
        )
    lower_initial_state(prepared, evaluate_constants)
    y0 = prepared.default_state.copy()
    for target, value in prepared.supplied_initial_values():
        y0[target] = value
    refuse_unset_states(prepared, y0)
    build = ArrayProblemBuild(prepared, y0)
    try:
        build.rhs_function(prepared.ic_time, y0)
    except SimulationError:
        pass
    return build
