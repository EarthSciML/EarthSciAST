"""Builds a Problem's right-hand side with JAX."""

from __future__ import annotations

import copy
from collections.abc import Callable, Mapping, Sequence
from functools import cached_property
from typing import Any

import jax
import numpy as np

from ..array_program import ArrayProgram, LoweringOptions, WholeDomain, lower_system
from ..array_program.expressions import ObservedExtentsError
from ..array_program.initial import (
    Assignments,
    explicit_initial_conditions,
    initialization_steps,
    lower_starting_values,
    start_of_run,
)
from ..array_program.names import classify_names, order_live_observeds
from ..compiler import CompilerRefusedRuleError, RuleTier, active_policy, use_policy
from ..esm_types import Expr
from ..expr_walk import iter_free_names
from ..flatten import FlattenedSystem
from ..numpy_interpreter import DocumentFaultError, NumpyInterpreterError
from ..precision import read_by_derived_sets
from ..prepared_system import PreparedSystem, prepare_system, refuse_unset_states
from ..simulation_array import _element_names, _time_varying_observeds, refuse_ic_reads_state
from ..state_precision import round_states
from ..sympy_bridge import SimulationError
from .emit import FragmentOutput, emit
from .faults import first_fault
from .forcing import ForcingSet, default_forcing, forcing_from_sample, replace_forcing

_NOTHING = np.zeros(0)


def evaluate_constants(program: ArrayProgram) -> list[np.ndarray]:
    """The outputs of a program that reads no input: the evaluator a lowering is
    given."""
    value = _checked(program, jax.jit(emit(program))(_NOTHING, _NOTHING, 0.0, ()))
    return [np.asarray(value[output.name]) for output in program.outputs]


def _checked(program: ArrayProgram, output: FragmentOutput, cells: Any = None) -> Any:
    """The value of ``output``. Raises the first check of ``program`` that failed,
    naming the cell of a lane from ``cells``."""
    fault = first_fault(program, output.checks, cells)
    if fault is not None:
        raise fault
    return output.value


class CompiledPrograms:
    """The programs compiled so far, by signature. Builds of one document share
    one, so that a program that comes out the same is not compiled again."""

    def __init__(self) -> None:
        self._functions: dict[str, Callable[..., FragmentOutput]] = {}
        self._constants: dict[str, list[np.ndarray]] = {}

    def run(self, program: ArrayProgram, *arguments: Any, cells: Any = None) -> Any:
        """The value of ``program``. Raises the first of its checks that fails.
        A program over lanes takes ``cells`` last, or with ``active`` after it, and
        given here as well they are named in the message."""
        if program.signature not in self._functions:
            self._functions[program.signature] = jax.jit(emit(program))
        return _checked(program, self._functions[program.signature](*arguments), cells)

    def constants(self, program: ArrayProgram) -> list[np.ndarray]:
        """What :func:`evaluate_constants` gives, computed once."""
        if program.signature not in self._constants:
            self._constants[program.signature] = evaluate_constants(program)
        return self._constants[program.signature]


class ArrayProblemBuild:
    """A compiled right-hand side and what a Problem reads from its build.

    The parameters and the forcing are arguments of the compiled functions, so
    :meth:`rebound`, :meth:`with_parameters` and :meth:`with_forcing` give a new
    build that shares them.
    """

    def __init__(
        self,
        flat: FlattenedSystem,
        parameters: Mapping[str, Any],
        initial_conditions: Mapping[str, Any],
        compiled: CompiledPrograms,
        data: dict[str, np.ndarray],
        preparation: dict[str, Any],
    ) -> None:
        self._flat = flat
        self._compiled = compiled
        #: The programs of the starting values, by what they depend on, with the
        #: system each was lowered for.
        self._initial_programs: dict[Any, tuple[ArrayProgram, PreparedSystem]] = {}
        #: What the ``initialization`` strip class removed.
        self.init_stripped: Any = None

        self._bind(parameters, initial_conditions, {**preparation, "loader_arrays": data})
        prepared = self._prepared
        if preparation.get("gated_providers"):
            # The fetch depends on the parameters it was made for: it is not repeated.
            given = self._preparation["loader_arrays"]
            for name in prepared.input_arrays.keys() - self._array_parameter_names():
                given[name] = prepared.input_arrays[name]
            self._preparation["gated_providers"] = None
        self.y0 = self._initial_state()

        self.total_size = prepared.total_size
        self.state_names = prepared.state_names
        self.shapes = prepared.shapes
        self.state_layout = prepared.state_layout
        #: The elements of the state that are stored in binary32.
        self.narrow_states = prepared.narrow_states
        self.ordered_observed: list[tuple[str, Expr]] = prepared.ordered_observed
        self.program = self._lower(LoweringOptions())
        #: Why each observed that has no value has none.
        _, self.static_skip_reasons = order_live_observeds(prepared, self._names, ())
        #: The errors of the observeds that cannot be lowered.
        self._refused: dict[str, SimulationError | NumpyInterpreterError] = {}
        self._observeds = self._lower_observeds()
        self._observed_programs: dict[tuple[str, ...], ArrayProgram] = {}
        self.forcing: ForcingSet = default_forcing(self.program, prepared.input_arrays)
        self._report()

    def _bind(
        self,
        parameters: Mapping[str, Any],
        initial_conditions: Mapping[str, Any],
        preparation: dict[str, Any],
    ) -> None:
        """Resolve the system for these values."""
        self._parameters = dict(parameters)
        self._initial_conditions = dict(initial_conditions)
        # Preparation adds the shaped parameters to the arrays it is given.
        given = dict(preparation["loader_arrays"])
        self._preparation = {**preparation, "loader_arrays": given}
        # What preparation evaluates is set-up shared by every compiler, not a rule
        # this one lowered, so it stays out of the report.
        with use_policy(None):
            self._prepared = prepare_system(
                self._flat, self._parameters, self._initial_conditions, **preparation
            )
        self.param_values = self._prepared.param_values
        self.input_arrays = self._prepared.input_arrays
        self._names = classify_names(self._prepared)
        slots = self._names.parameters
        self._p = np.array([self.param_values[slot.name] for slot in slots], dtype=np.float64)

    # -- lowering --------------------------------------------------------------- #

    def _lower(self, options: LoweringOptions) -> ArrayProgram:
        return lower_system(self._prepared, WholeDomain(), options, self._compiled.constants)

    def _lower_observeds(self) -> ArrayProgram:
        """The program of every observed that can be lowered.

        One that cannot be lowered refuses the document only if a derivative or a
        starting value reads it, and those are lowered by now. Otherwise it is
        noted, with those that read it, and refused when its value is asked for.
        """
        wanted = [name for name, _ in self.ordered_observed if name not in self.static_skip_reasons]
        while True:
            try:
                return self._lower(LoweringOptions(derivatives=False, observeds=tuple(wanted)))
            except (
                CompilerRefusedRuleError,
                NumpyInterpreterError,
                ObservedExtentsError,
            ) as error:
                cause = self._observed_that_raised(error, wanted)
                if cause not in wanted:
                    raise
                for name, definition in self.ordered_observed:
                    reads = iter_free_names(definition, seen=set())
                    if name == cause or any(read in self._refused for read in reads):
                        self._refused.setdefault(name, error)
                        self.static_skip_reasons.setdefault(name, str(error))
                wanted = [name for name in wanted if name not in self._refused]

    def _observed_that_raised(self, error: Exception, wanted: Sequence[str]) -> str | None:
        """The first observed whose lowering raises ``error``. A refusal and a
        mismatch of its extents name it; an error the NumPy compilers raise too
        does not. Any other fault of the document is no observed's: it refuses
        the document."""
        if isinstance(error, CompilerRefusedRuleError):
            return error.rule.removeprefix("observed ")
        if isinstance(error, ObservedExtentsError):
            return error.observed
        if isinstance(error, DocumentFaultError):
            return None
        for name in wanted:
            try:
                self._lower(LoweringOptions(derivatives=False, observeds=(name,)))
            except NumpyInterpreterError:
                return name
        return None

    def _report(self) -> None:
        policy = active_policy()
        if policy is None:
            return
        lowered = [(program, "construction") for program, _ in self._initial_programs.values()]
        lowered += [(self.program, "rhs"), (self._observeds, "observed-output")]
        for program, phase in lowered:
            for rule in program.rules:
                policy.report.add(RuleTier(rule, phase, "array_program"))
        for name, refusal in self._refused.items():
            why = (("array_program", getattr(refusal, "reason", str(refusal))),)
            policy.report.add(RuleTier(f"observed {name}", "observed-output", "refused", why))

    # -- the state at the start of the run ---------------------------------------- #

    def _initial_state(self) -> np.ndarray:
        """The declared defaults, then the explicit initial conditions, then the
        caller's values, then the initialization equations."""
        prepared = self._prepared
        refuse_ic_reads_state(self._flat, bound=lambda name: name in prepared.ic_inputs)
        y0 = prepared.default_state.copy()
        self._assign(y0, "explicit", explicit_initial_conditions(prepared))
        for target, value in prepared.supplied_initial_values():
            y0[target] = value
        # Which equations are solved depends on which values the caller gave.
        self._assign(y0, frozenset(self._initial_conditions), initialization_steps(prepared))
        refuse_unset_states(prepared, y0)
        return round_states(y0, prepared.narrow_states)

    def _assign(self, y0: np.ndarray, stage: Any, assignments: Assignments) -> None:
        """Write the states ``assignments`` set into ``y0``."""
        if not assignments:
            return
        start = start_of_run(self._prepared)
        key = (stage, start.refreshable_inputs)
        if key not in self._initial_programs:
            program = lower_starting_values(start, assignments, self._compiled.constants)
            self._initial_programs[key] = program, self._prepared
        program, lowered_for = self._initial_programs[key]
        _refuse_baked_change(program, lowered_for, self._prepared)
        forcing = default_forcing(program, start.input_arrays)
        values = self._compiled.run(
            program, y0, self._p, np.float64(start.ic_time), forcing.buffers
        )
        for name, value in values.items():
            y0[start.state_layout[name]] = np.asarray(value).reshape(-1)

    # -- evaluation -------------------------------------------------------------- #

    @cached_property
    def elem_names(self) -> list[str]:
        """The name of each element of the state vector. Made when it is first
        read, because it is one string for each."""
        return _element_names(self.state_names, self.shapes)

    def rhs_function(self, t: float, y: Any) -> np.ndarray:
        """The derivative at ``(t, y)`` as a new array. Raises the first failed
        check, and for a derivative that is not finite."""
        if not jax.config.jax_enable_x64:
            raise SimulationError(
                "JAX's 64-bit mode was turned off after this Problem was built with "
                "compiler='jax'; turn it on again with "
                "`jax.config.update('jax_enable_x64', True)`"
            )
        u = np.asarray(y, dtype=np.float64)
        value = self._compiled.run(
            self.program, u, _NOTHING, self._p, np.float64(t), self.forcing.buffers
        )
        du = np.array(value, dtype=np.float64)
        if not np.isfinite(du).all():
            raise SimulationError("Non-finite derivatives encountered")
        return du

    def observed_values(self, names: Sequence[str], t: float, y: Any) -> dict[str, np.ndarray]:
        """The values of observeds, by flattened name, at ``(t, y)``."""
        for name in names:
            if name in self._refused:
                raise self._refused[name]
            if name not in self._computable:
                reason = self.static_skip_reasons.get(name, "this system defines no such observed")
                raise SimulationError(f"observed '{name}' has no value: {reason}")
        if not names:
            return {}
        program = self._observed_program(names)
        u = np.asarray(y, dtype=np.float64)
        value = self._compiled.run(program, u, self._p, np.float64(t), self.forcing.buffers)
        return {name: np.asarray(value[name], dtype=np.float64) for name in names}

    @cached_property
    def _computable(self) -> dict[str, tuple[int, ...]]:
        """The shape of each observed that has a value, in dependency order."""
        return {o.name: tuple(stop for _, stop in o.box) for o in self._observeds.outputs}

    def _observed_program(self, names: Sequence[str]) -> ArrayProgram:
        """A program that computes ``names``: one that is there already, or a new
        one that computes nothing else."""
        # Checks for any extra output could fail at the requested state.
        requested = set(names)
        for held, program in self._observed_programs.items():
            available = set(held)
            if requested == available or (not program.checks and requested < available):
                return program
        program = self._lower(LoweringOptions(derivatives=False, observeds=tuple(names)))
        self._observed_programs[tuple(names)] = program
        return program

    def observed_at(self, name: str, t: float, y: Any) -> float | np.ndarray | None:
        """One observed at ``(t, y)``, by its flattened name or a dotted suffix that
        only it has; ``None`` when it has no value."""
        if name not in self._computable:
            matches = [key for key in self._computable if key.endswith(f".{name}")]
            if len(matches) != 1:
                return None
            name = matches[0]
        value = self.observed_values([name], t, y)[name]
        return value if value.ndim else float(value)

    def observed_trajectory(
        self, times: np.ndarray, states: np.ndarray
    ) -> tuple[list[str], np.ndarray]:
        """The scalar observeds and those with a declared shape at each time, one
        row per element, and the names of the rows. ``states`` has a column per
        time."""
        flat = self._flat
        declared = {**flat.state_variables, **flat.observed_variables}
        shapes = {
            name: shape
            for name, shape in self._computable.items()
            if not shape or (name in declared and declared[name].shape)
        }
        rows = {name: np.empty((int(np.prod(s)), times.size)) for name, s in shapes.items()}
        for column, t in enumerate(times):
            values = self.observed_values(list(shapes), float(t), states[:, column])
            for name, value in values.items():
                rows[name][:, column] = value.reshape(-1)
        blocks = [*rows.values(), np.empty((0, times.size))]
        return _element_names(list(shapes), shapes), np.vstack(blocks)

    @cached_property
    def _constant_fields(self) -> dict[str, np.ndarray]:
        """The observeds that read neither the state nor the time."""
        varying = _time_varying_observeds(self.ordered_observed, set(self.state_names))
        names = [name for name in self._computable if name not in varying]
        return self.observed_values(names, self._prepared.ic_time, self.y0)

    @property
    def static_observed_values(self) -> dict[str, float]:
        """The scalar observeds that stay the same along a trajectory."""
        return {name: float(v) for name, v in self._constant_fields.items() if not v.ndim}

    @property
    def static_derived_rings(self) -> dict[str, np.ndarray]:
        """The array observeds that stay the same along a trajectory."""
        return {name: v for name, v in self._constant_fields.items() if v.ndim}

    # -- the same compiled functions with other arguments -------------------------- #

    def rebound(
        self,
        parameters: Mapping[str, Any],
        initial_conditions: Mapping[str, Any],
        **preparation: Any,
    ) -> ArrayProblemBuild:
        """This build for other parameter values and initial values, or, with
        ``start_time`` and ``ic_start_samples``, another start.

        Refuses a value that shaped the compiled program. Nothing is compiled
        unless the new values change which equations set the starting state.
        """
        other = self._copy()
        again = self._preparation_again(parameters, **preparation)
        other._bind(parameters, initial_conditions, again)
        self._refuse_other_program(other._prepared)
        other.forcing = default_forcing(self.program, other.input_arrays)
        other.y0 = other._initial_state()
        return other

    def with_parameters(self, p: Mapping[str, Any]) -> ArrayProblemBuild:
        """This build with the parameters ``p``, by flattened name, replaced: scalar
        ones, and arrays that are inputs of the program. The initial state and the
        forcing that data gives stay as they are."""
        arrays = self._prepared.array_parameters
        slots = {slot.name for slot in self.program.inputs.parameters} | arrays
        for name in p:
            if name not in slots:
                raise SimulationError(
                    f"'{name}' is not a scalar parameter of this system, nor an array parameter "
                    "that is an input of its program"
                )
        other = self._copy()
        parameters = {**self._parameters, **p}
        # The initial state is not evaluated again, so neither is its data sampled.
        preparation = self._preparation_again(parameters, ic_start_samples=None)
        other._bind(parameters, self._initial_conditions, preparation)
        self._refuse_other_program(other._prepared)
        replaced = {name: other.input_arrays[name] for name in arrays.intersection(p)}
        other._replace_arrays(self.input_arrays, replaced)
        return other

    def with_forcing(self, buffers: Mapping[str, np.ndarray]) -> ArrayProblemBuild:
        """This build with the named forcing arrays, in logical axis order,
        replaced. The initial state stays as it is."""
        fed = {slot.name for slot in self.forcing.slots if slot.kind == "forcing"}
        for name, sample in buffers.items():
            if name not in fed:
                raise SimulationError(f"'{name}' is not a time-varying input of this system")
        other = self._copy()
        other._replace_arrays(self.input_arrays, {n: np.array(b) for n, b in buffers.items()})
        return other

    def _replace_arrays(
        self, held: Mapping[str, np.ndarray], replaced: Mapping[str, np.ndarray]
    ) -> None:
        """Use the arrays ``held`` with some ``replaced``, which have forcing slots."""
        self.input_arrays = {**held, **replaced}
        for k, slot in enumerate(self.forcing.slots):
            if slot.name in replaced:
                buffer = forcing_from_sample(replaced[slot.name], slot)
                self.forcing = replace_forcing(self.forcing, k, buffer)

    def _array_parameter_names(self) -> set[str]:
        """Every name of a parameter that is an array input of the program."""
        arrays = self._prepared.array_parameters
        return {
            name
            for name in self._prepared.input_arrays
            if name in arrays or self._names.entries[name].name in arrays
        }

    def _preparation_again(self, parameters: Mapping[str, Any], **changes: Any) -> dict[str, Any]:
        """The preparation arguments with ``changes``, for the values ``parameters``.
        Preparation prefers an array a caller gave at construction to them, so one
        that has a newer value is left out."""
        kept = {**self._preparation, **changes}
        newer = [
            name
            for name, value in parameters.items()
            if name not in self._parameters or value is not self._parameters[name]
        ]
        arrays = dict(kept["loader_arrays"])
        for name in self._array_parameter_names() & arrays.keys():
            owner = self._names.entries[name].name
            if any(owner == new or owner.endswith(f".{new}") for new in newer):
                del arrays[name]
        return {**kept, "loader_arrays": arrays}

    def _copy(self) -> ArrayProblemBuild:
        other = copy.copy(self)
        other.__dict__.pop("_constant_fields", None)
        return other

    def _refuse_other_program(self, new: PreparedSystem) -> None:
        """Refuse values that the compiled programs do not take as arguments."""
        old = self._prepared
        for program in (self.program, self._observeds):
            _refuse_baked_change(program, old, new)
        inputs = old.refreshable_inputs | self._array_parameter_names()
        for name in sorted({*old.input_arrays, *new.input_arrays} - inputs):
            if _is_changed(name, old, new):
                raise _shaped_the_program(f"the array '{name}'")
        if (
            old.derived_extents != new.derived_extents
            or old.vi_members.keys() != new.vi_members.keys()
            or any(
                not np.array_equal(members, new.vi_members[name])
                for name, members in old.vi_members.items()
            )
        ):
            read = read_by_derived_sets(self._flat)[0]
            changed = [name for name in sorted(read) if _is_changed(name, old, new)]
            what = " and ".join(map(repr, changed)) or "a parameter"
            raise _shaped_the_program(f"{what}, which decides the members of a derived index set,")


def _shaped_the_program(what: str) -> SimulationError:
    return SimulationError(f"{what} shaped the compiled program; build a new Problem to change it")


def _is_changed(name: str, before: PreparedSystem, after: PreparedSystem) -> bool:
    """Whether the parameter ``name`` has another value."""
    old, new = before.input_arrays.get(name), after.input_arrays.get(name)
    if old is not None and new is not None:
        return old is not new and not np.array_equal(old, new, equal_nan=True)
    if old is not None or new is not None:
        return True
    return before.param_values.get(name) != after.param_values.get(name)


def _refuse_baked_change(
    program: ArrayProgram, before: PreparedSystem, after: PreparedSystem
) -> None:
    """Refuse a new value of a parameter ``program`` holds the value of."""
    for name in (*program.inputs.baked_parameters, *program.inputs.baked_forcing):
        if _is_changed(name, before, after):
            raise _shaped_the_program(f"parameter '{name}'")


def build_array_problem(
    flat: FlattenedSystem,
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    *,
    loader_arrays: dict[str, np.ndarray] | None = None,
    static_cache: dict[str, Any] | None = None,
    **preparation: Any,
) -> ArrayProblemBuild:
    """Prepare, lower and compile a system, and run its right-hand side once at
    the initial state.

    The arguments are those of :func:`~earthsci_ast.prepared_system.prepare_system`,
    except that ``static_cache`` keeps only the compiled programs from one build to
    the next. A rule that cannot be lowered is ``compiler_refused_rule``. A
    right-hand side that fails at the initial state still builds, and fails when
    it is used.
    """
    cache = {} if static_cache is None else static_cache
    compiled = cache.setdefault("compiled_programs", CompiledPrograms())
    data = {} if loader_arrays is None else loader_arrays
    policy = active_policy()
    if policy is not None:
        preparation["runtime_array_parameters"] = policy.runtime_array_parameters
    build = ArrayProblemBuild(flat, parameters, initial_conditions, compiled, data, preparation)
    try:
        build.rhs_function(build._prepared.ic_time, build.y0)
    except SimulationError:
        pass
    return build
