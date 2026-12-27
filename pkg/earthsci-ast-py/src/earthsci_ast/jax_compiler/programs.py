"""The programs a caller gets from a Problem built with ``compiler="jax"``.

A program is a value: it is built once and holds no state of an evaluation. Its
:attr:`~Program.fragment` is a pure function for a caller's own compiled code,
and calling the program runs the same function from the host. This module
imports JAX only when a program is built or called, so that its types can be
named without it.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from functools import cached_property
from math import prod
from typing import TYPE_CHECKING, Any, Literal

import numpy as np

from ..array_program import ArrayProgram, LoweringOptions, WholeDomain, lower_system
from ..array_program.nodes import (
    ElementType,
    ForcingSlot,
    ParameterSlot,
    StateBlock,
    vector_type,
)
from ..compiler import use_policy
from ..errors import SimulationError
from ..precision import read_by_derived_sets
from ..prepared_system import PreparedSystem, prepare_system
from .forcing import ForcingSet, default_forcing
from .runtime import require_jax

if TYPE_CHECKING:
    from ..flatten import FlattenedSystem
    from .emit import Fragment
    from .kernel_programs import KernelSet
    from .problem_build import ArrayProblemBuild, CompiledPrograms

ParamSlot = ParameterSlot


@dataclass(frozen=True)
class ProgramSource:
    """What the programs of one Problem share: a program derived from another is
    lowered from the same system and takes the same parameters and forcing."""

    prepared: PreparedSystem
    compiled: CompiledPrograms
    default_forcing: ForcingSet
    #: The forcing slots whose data decided the members of a derived index set.
    baked_forcing: frozenset[str] = frozenset()
    baked_parameters: frozenset[str] = frozenset()


class Program:
    """A compiled right-hand side, or a part of one.

    Offsets are counted from zero, and vectors are in the layout
    :attr:`state_layout` gives. One parameter vector and one forcing set serve a
    program and every program derived from it.
    """

    def __init__(self, program: ArrayProgram, source: ProgramSource) -> None:
        self.program = program
        self.source = source

    def __repr__(self) -> str:
        return f"{type(self).__name__}(n_states={self.n_states})"

    # -- the signature, as data ---------------------------------------------------- #

    @property
    def n_states(self) -> int:
        """The length of ``u``."""
        return _length(self.state_layout)

    @property
    def state_layout(self) -> tuple[StateBlock, ...]:
        """The blocks of ``u``: 0-d states by name, then arrays by name, each
        column-major."""
        return self.program.inputs.state

    @property
    def aux_layout(self) -> tuple[StateBlock, ...]:
        """The blocks of ``aux``, the states the program reads and does not write."""
        return self.program.inputs.aux

    @property
    def state_type(self) -> ElementType:
        """The type of ``u`` and of the derivative: binary32 when every state in it is,
        else binary64, in which a binary32 state is exact."""
        return vector_type(self.state_layout)

    @property
    def aux_type(self) -> ElementType:
        """The type of ``aux``, by the rule of :attr:`state_type`."""
        return vector_type(self.aux_layout)

    @property
    def parameter_type(self) -> ElementType:
        """The type of ``p``, by the rule of :attr:`state_type`."""
        return vector_type(self.parameters)

    @property
    def parameters(self) -> tuple[ParameterSlot, ...]:
        """The entries of ``p``: the scalar parameters that no data feeds, by name,
        each with its declared default."""
        return self.program.inputs.parameters

    @property
    def forcing_slots(self) -> tuple[ForcingSlot, ...]:
        """The buffers of a forcing set, by name."""
        return self.program.inputs.forcing

    @cached_property
    def baked_parameters(self) -> dict[str, float]:
        """The parameters whose value shaped the program, with that value. Their
        entries of ``p`` must hold it: a fragment does not look."""
        values = self.source.prepared.param_values
        names = self.source.baked_parameters.union(self.program.inputs.baked_parameters)
        return {name: values[name] for name in names}

    @property
    def baked_forcing(self) -> frozenset[str]:
        """The forcing slots whose data shaped the program. Their buffers must hold
        the data of the default set: a fragment does not look."""
        return self.source.baked_forcing.union(self.program.inputs.baked_forcing)

    # -- evaluation ------------------------------------------------------------------ #

    @cached_property
    def fragment(self) -> Fragment:
        """The program as a pure function of arrays that is not compiled, for a
        caller's own ``jit``, loop or ``vmap``. It takes the buffers of a forcing
        set as a tuple, and returns its value with the record of the first check
        that failed: it never raises one."""
        return self.fragment_with()

    def fragment_with(
        self, *, fold: Literal["sequential", "tree", "device"] = "sequential"
    ) -> Fragment:
        """:attr:`fragment` with another order of its reductions."""
        from .emit import EmitOptions, emit

        return emit(self.program, EmitOptions(fold=fold))

    def __call__(self, u: Any, aux: Any, p: Any, t: Any, forcing: ForcingSet, *rest: Any) -> Any:
        """The value at these arguments as a NumPy array. Compiles on the first
        call only, and raises the first check that fails, with its code.

        ``rest`` is what the fragment takes after ``forcing``.
        """
        return self._run(u, aux, p, t, forcing, *rest)

    def _run(
        self, u: Any, aux: Any, p: Any, t: Any, forcing: ForcingSet, *rest: Any, cells: Any = None
    ) -> np.ndarray:
        """The compiled call. ``cells`` are those of lanes, for the message of a check."""
        # The 64-bit mode may have been turned off since the program was built.
        require_jax()
        arguments = (
            _vector("u", u, self.n_states, self.state_type),
            _vector("aux", aux, _length(self.aux_layout), self.aux_type),
            self.checked_arguments(p, forcing),
        )
        time = np.asarray(t, dtype=np.float64)
        value = self.source.compiled.run(
            self.program, *arguments, time, forcing.buffers, *rest, cells=cells
        )
        return np.asarray(value)

    def checked_arguments(self, p: Any, forcing: ForcingSet) -> np.ndarray:
        """``p`` as a vector. Raises if it or ``forcing`` does not go with the program."""
        parameters = _vector("p", p, len(self.parameters), self.parameter_type)
        self.refuse_baked_change(parameters)
        if forcing.slots != self.forcing_slots:
            raise SimulationError(
                "this forcing set was made for other slots: "
                f"{_shown(forcing.slots)}, where the program has {_shown(self.forcing_slots)}"
            )
        self.refuse_baked_forcing_change(forcing)
        return parameters

    def refuse_baked_change(self, p: np.ndarray) -> None:
        """Raise if ``p`` changes a parameter whose value shaped the program."""
        if not self.baked_parameters:
            return
        for slot, given in zip(self.parameters, p):
            if slot.name not in self.baked_parameters:
                continue
            held = self.baked_parameters[slot.name]
            if np.dtype(slot.element_type).type(given) != held:
                raise SimulationError(
                    f"parameter '{slot.name}' shaped the compiled program, which was built with "
                    f"{held} and is given {given}; build a new Problem to change it"
                )

    def refuse_baked_forcing_change(self, forcing: ForcingSet) -> None:
        """Raise if ``forcing`` changes data that shaped the program."""
        held = self.source.default_forcing.buffers
        for slot, buffer, built in zip(forcing.slots, forcing.buffers, held):
            if slot.name not in self.baked_forcing or buffer is built:
                continue
            if not np.array_equal(buffer, built, equal_nan=True):
                raise SimulationError(
                    f"the data of '{slot.name}' shaped the compiled program and is given with "
                    "other values; build a new Problem to change it"
                )


class RhsProgram(Program):
    """The right-hand side of a Problem over its whole domain, or the part of it
    that :func:`~earthsci_ast.select` kept.

    The fragment is ``f(u, aux, p, t, forcing)`` and returns the derivative of
    ``u``.
    """

    def from_problem_state(self, state: Any) -> np.ndarray:
        """``u`` from a state in the Problem's element order, which is that of
        ``initial_state`` and of a solution's rows."""
        prepared = self.source.prepared
        state = _vector("state", state, prepared.total_size, self.state_type)
        blocks = [
            state[prepared.state_layout[block.name]].reshape(block.shape).ravel(order="F")
            for block in self.state_layout
        ]
        return np.concatenate([np.zeros(0, self.state_type), *blocks])


def _length(blocks: tuple[StateBlock, ...]) -> int:
    return sum(prod(block.shape) for block in blocks)


def _shown(slots: tuple[ForcingSlot, ...]) -> str:
    return ", ".join(f"{slot.name} {slot.shape}" for slot in slots) or "none"


def _vector(
    name: str, values: Any, length: int, element_type: ElementType = "float64"
) -> np.ndarray:
    array = np.asarray(values, dtype=element_type)
    if array.shape != (length,):
        raise SimulationError(
            f"`{name}` is a vector of {length} elements and is given with the shape {array.shape}"
        )
    return array


# --------------------------------------------------------------------------- #
# From a Problem
# --------------------------------------------------------------------------- #


def rhs_program(prob: Any) -> RhsProgram:
    """The right-hand side of ``prob`` over its whole domain."""
    build = _build_of(prob)
    fed = _fed_parameters(build._flat)
    values = _data_of(prob, build)
    for name in fed:
        value = values[name] if name in values else build.param_values[name]
        value = np.asarray(value, dtype=np.float64)
        scalar = value.size == 1 and not build._flat.parameters[name].shape
        values[name] = value.reshape(()) if scalar else value
    drop_aliases(values, fed, build._flat)
    refreshable = frozenset(fed) | build._prepared.refreshable_inputs
    preparation: dict[str, Any] = {
        **build._preparation,
        "loader_arrays": values,
        "refreshable_inputs": refreshable,
        # Only the derivative is lowered, so no data of the start is sampled.
        "ic_start_samples": None,
    }
    # What preparation evaluates is set-up and not a rule that is compiled.
    with use_policy(None):
        prepared = prepare_system(
            build._flat, build._parameters, build._initial_conditions, **preparation
        )
        drop_aliases(prepared.input_arrays, fed, build._flat)
        program = lower_system(
            prepared,
            WholeDomain(),
            LoweringOptions(layout="public"),
            build._compiled.constants,
        )
    forcing = default_forcing(program, prepared.input_arrays)
    inputs = prepared.array_parameters.union(fed)
    dependencies = read_by_derived_sets(build._flat)[0]
    scalars = dependencies.intersection(slot.name for slot in program.inputs.parameters)
    source = ProgramSource(prepared, build._compiled, forcing, dependencies & inputs, scalars)
    return RhsProgram(program, source)


def _build_of(prob: Any) -> ArrayProblemBuild:
    """The build of ``prob``. One whose data is refreshed during a run has that of
    the first stretch."""
    build = prob.build
    if build is None and prob.segment_seed is not None:
        build = prob.segment_seed.build
    if build is None:
        raise SimulationError(
            "this Problem has no compiled right-hand side: its data could not be read when it "
            "was built, and `solve` reports why"
        )
    return build


def _fed_parameters(flat: FlattenedSystem) -> list[str]:
    """The parameters whose value a data source or a handler gives."""
    fed = []
    for name, variable in flat.parameters.items():
        update = variable.update
        rules = update if isinstance(update, list) else [update]
        if any(r is not None and (r.from_source or r.handler) for r in rules):
            fed.append(name)
    return fed


def drop_aliases(arrays: dict[str, np.ndarray], fed: list[str], flat: FlattenedSystem) -> None:
    """Take out the arrays under the bare names of the parameters ``fed``. An
    alias is not a forcing slot, so a rule that read one would hold its value."""
    for name in fed:
        bare = name.rsplit(".", 1)[-1]
        if bare not in flat.parameters:
            arrays.pop(bare, None)


def _data_of(prob: Any, build: ArrayProblemBuild) -> dict[str, np.ndarray]:
    """The arrays ``build`` was made with, by name, with the providers that refresh
    during a run sampled at the Problem's sample time."""
    values = dict(build.input_arrays)
    seed = prob.segment_seed
    if seed is not None and prob.sample_time != seed.t0:
        # The refresh writes into the registry the runs share.
        registry = seed.loader_arrays
        held = dict(registry)
        try:
            seed.refresh_fn(prob.sample_time)
            values.update({name: registry[name] for name in seed.refreshable_inputs})
        finally:
            registry.clear()
            registry.update(held)
    return values


def initial_state(prob: Any) -> np.ndarray:
    """The state ``prob`` integrates from, in the order of its element names. A
    Problem without a state has none."""
    build = _build_of(prob)
    if not build.total_size:
        raise SimulationError("this Problem has no state, so there is nothing to integrate from")
    return build.y0.copy()


def parameter_vector(
    program: Program | KernelSet, overrides: Mapping[str, float] | None = None
) -> np.ndarray:
    """``p`` with the declared defaults and ``overrides``, by flattened name."""
    given = dict(overrides or {})
    p = np.zeros(len(program.parameters), vector_type(program.parameters))
    for index, slot in enumerate(program.parameters):
        value = given.pop(slot.name, slot.default)
        if value is None:
            raise SimulationError(f"parameter '{slot.name}' has no default and no value is given")
        p[index] = value
    if given:
        raise SimulationError(
            f"{', '.join(map(repr, sorted(given)))} names no parameter of this program; it has "
            f"{', '.join(slot.name for slot in program.parameters) or 'none'}"
        )
    return p
