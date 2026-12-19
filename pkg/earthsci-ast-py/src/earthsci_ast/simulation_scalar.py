"""The ``sympy`` compiler (``API_SPEC.md`` §5.8): a lambdified SymPy SCALAR
right-hand side.

Implements the branch of :func:`earthsci_ast.problem.solve` that
``compiler="sympy"`` selects: the flattened system is lowered to a lambdified
SymPy RHS (via :func:`earthsci_ast.sympy_bridge._compile_flat_rhs`), integrated
with :func:`scipy.integrate.solve_ivp`, and its algebraic-only states and
observed bindings are recovered along the output trajectory.

A caller reaches this module by NAMING it, never by having a document inspected:
esm-libraries-spec §2.5.10 makes the choice of compiler the caller's and forbids
a binding switching strategy on document content. ``sympy`` is a SPECIALTY
compiler, one of the kind that runs only some documents: it refuses an array
document (``earthsci_ast.problem._refuse_array_document_under_sympy``) and
refuses an algebraic constraint it cannot solve, rather than dropping the
equation. It also owns :func:`_create_event_functions`,
the scalar continuous-event helper that builds SciPy root-finding callbacks
from a system's ``continuous_events``. ``earthsci_ast.simulation`` re-exports
this module's API and :func:`earthsci_ast.problem.solve` routes to
:func:`_simulate_scalar`.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Callable

import numpy as np
import sympy as sp

from .classification import _derivative_targets
from .errors import MissingDataError, MissingInitialValueError
from .esm_types import ContinuousEvent
from .flatten import (
    FlattenedSystem,
    UnsupportedDimensionalityError,
)
from .simulation_array import (
    _densify_solution,
    _saveat_times,
    scalar_ic_equations,
    start_of_run_scalar_ics,
)
from .simulation_common import (
    ReturnCode,
    Solution,
    _failure_result,
    _limit_iters,
    _observed_rows,
    _resolve_override,
    _retcode_for_error,
    _retcode_from_scipy,
    flat_namespace_scope,
    resolve_override_raw,
    solve_ivp,
)
from .sympy_bridge import (
    _LAMBDIFY_MODULES,
    SimulationError,
    _compile_flat_rhs,
    _expr_to_sympy,
    _lambdify,
)


def _create_event_functions(
    events: list[ContinuousEvent],
    symbol_map: dict[str, sp.Symbol],
    state_names: list[str],
) -> list[Callable]:
    """
    Create event functions for SciPy integration.

    Args:
        events: List of continuous events
        symbol_map: Mapping from variable names to SymPy symbols
        state_names: State/species names in the order they appear in the solver's
            ``y`` vector. Each condition symbol is resolved to the value of the
            state with the SAME NAME via this ordering — never positionally,
            since ``sympy.free_symbols`` iteration order is arbitrary.

    Returns:
        List of event functions
    """
    event_functions = []
    # Name -> index in the solver state vector ``y``. A condition symbol is bound
    # to ``y[state_index[name]]``; a symbol that names no state (a stray
    # parameter) contributes 0.0, matching the historic default-to-zero fallback.
    state_index = {name: i for i, name in enumerate(state_names)}

    for event in events:
        # Handle multiple conditions - create a function for each condition
        for condition in event.conditions:
            # Convert condition to SymPy
            condition_expr = _expr_to_sympy(condition, symbol_map)

            # Get variables in the condition
            variables = list(condition_expr.free_symbols)
            var_names = [str(var) for var in variables]

            # Create lambda function
            condition_func = _lambdify(variables, condition_expr, modules=_LAMBDIFY_MODULES)

            # Check if we have direction-dependent affects
            has_affect_neg = event.affect_neg is not None and len(event.affect_neg) > 0
            has_affect_pos = event.affects is not None and len(event.affects) > 0

            # One closure factory for every crossing flavour: the event bodies are
            # identical (evaluate the condition at the current state), differing only
            # in the SciPy ``direction`` and which ``affects`` list they carry.
            def _make_event_function(
                direction, affects, condition_func, var_names, event, state_index
            ):
                def event_function(
                    t,
                    y,
                    condition_func=condition_func,
                    var_names=var_names,
                    event=event,
                    state_index=state_index,
                ):
                    # Resolve each condition symbol to the value of the state with
                    # that NAME (via ``state_index``), so the lambdified condition
                    # sees the correct state regardless of free-symbol order.
                    var_values = [
                        y[state_index[name]]
                        if name in state_index and state_index[name] < len(y)
                        else 0.0
                        for name in var_names
                    ]
                    return condition_func(*var_values) if var_values else condition_func()

                event_function.terminal = True
                event_function.direction = direction
                event_function.affects = affects
                event_function.event_name = event.name
                return event_function

            if has_affect_neg and has_affect_pos:
                # Separate event functions for positive- and negative-going crossings.
                event_functions.append(
                    _make_event_function(
                        1, event.affects, condition_func, var_names, event, state_index
                    )
                )
                event_functions.append(
                    _make_event_function(
                        -1, event.affect_neg, condition_func, var_names, event, state_index
                    )
                )
            else:
                # Original behavior for events without affect_neg: detect all
                # zero crossings (direction 0).
                event_functions.append(
                    _make_event_function(
                        0,
                        event.affects if has_affect_pos else [],
                        condition_func,
                        var_names,
                        event,
                        state_index,
                    )
                )

    return event_functions


def _resolve_parameter_values(
    flat: FlattenedSystem,
    parameter_names: list[str],
    parameter_overrides: dict[str, float],
) -> list[float]:
    """Resolve parameter values for a scalar solve() call.

    Caller overrides win (dot-namespaced first, then bare name, then a
    more-qualified key that resolves to this parameter), then the flattened
    parameter metadata default, then 0. The returned list is aligned with
    ``parameter_names`` so it can be spliced into the lambdified function's
    argument tuple.

    The WHOLE flattened parameter set is handed to each resolution, not just the
    name being resolved: rule 2 of esm-spec §6.6.2 maps a key to the one name it
    designates, so a key that exactly names another parameter must not also be
    read as a more-qualified spelling of this one.
    """
    known = set(flat.parameters)
    namespaces = flat_namespace_scope(flat)
    values: list[float] = []
    for pname in parameter_names:
        pvar = flat.parameters[pname]
        if (
            getattr(pvar, "distribution", None) is None
            and resolve_override_raw(
                pname, parameter_overrides, pvar.default, known=known, namespaces=namespaces
            )
            is None
        ):
            # esm-spec §10.10: neither a default nor a supplied value.
            raise MissingDataError(pname, pvar)
        values.append(
            _resolve_override(
                pname,
                parameter_overrides,
                flat.parameters[pname].default,
                known=known,
                namespaces=namespaces,
            )
        )
    return values


@dataclass
class _ScalarRhsBuild:
    """The compiled product of a scalar (non-array) flattened system.

    This is the scalar pathway's half of what esm-libraries-spec §2.5.2 calls
    "the compile": the lambdified SymPy right-hand side, the resolved parameter
    vector, the initial state, and the continuous-event root functions. A
    :class:`~earthsci_ast.problem.EsmProblem` builds one at construction and both
    :func:`_simulate_scalar` and the stepping integrator run it.

    ``rhs_function`` is ``None`` for an observed-only system (no ODE states):
    there is nothing to integrate, but the observed bodies are still samplable.
    """

    compiled: Any
    param_values: Any
    state_names: list[str]
    y0: np.ndarray
    rhs_function: Callable | None
    event_functions: list[Callable]


def _build_scalar_rhs(
    flat: FlattenedSystem,
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    cse: bool = True,
    t0: float = 0.0,
    *,
    compile_cache_owner: FlattenedSystem | None = None,
) -> _ScalarRhsBuild:
    """Lower a scalar flattened system to a lambdified NumPy right-hand side.

    Extracted verbatim from :func:`_simulate_scalar` so the compile can happen
    once, at EsmProblem construction, and be reused by both the one-shot solve and
    the stepping integrator. Pure code motion: the values it produces are the
    ones the inline version produced.
    """
    compiled = _compile_flat_rhs(flat, cse=cse, cache_owner=compile_cache_owner)
    state_names = compiled.state_names
    param_values = _resolve_parameter_values(flat, compiled.parameter_names, parameters)

    if not state_names:
        return _ScalarRhsBuild(
            compiled=compiled,
            param_values=param_values,
            state_names=[],
            y0=np.empty(0, dtype=float),
            rhs_function=None,
            event_functions=[],
        )

    # Initial conditions, in the esm-spec §11.4 precedence: an explicit
    # ``initial_conditions`` override (dot-namespaced key, then bare name)
    # wins; else this state's own ``ic`` equation; else the declared
    # ``default``; else 0.
    #
    # The ``ic`` tier used to be MISSING on this pathway. `_compile_flat_rhs`
    # lowers only `D(x)/dt = …` / algebraic equations, so an `ic`-LHS
    # equation reached neither the RHS nor u0 and was dropped without a
    # word: `ic(u) ~ 3.0` still started the run at `u`'s declared default.
    # A silent wrong answer, and — since §6.6.5 puts model PARAMETERS in the
    # build-time scope of an `ic` RHS — one a `parameter_overrides` could
    # not move either.
    # Each is evaluated once, at the run's start ``t0``, in the start-of-run
    # scope of esm-spec §11.4.2: ``t`` is ``t0``, and an observed it reads is
    # evaluated there too. One that reads a state is refused (`ic_reads_state`).
    ic_eqs = scalar_ic_equations(flat)
    for target, _rhs in ic_eqs:
        if target not in state_names:
            raise SimulationError(
                f"ic({target}): the target is not a state variable of the flattened system"
            )
    eq_ics = start_of_run_scalar_ics(
        flat,
        ic_eqs,
        dict(zip(compiled.parameter_names, param_values)),
        float(t0),
    )
    y0_list: list[float] = []
    known_states = set(flat.state_variables)
    state_namespaces = flat_namespace_scope(flat)
    unset: list[str] = []
    # Only an ODE state needs a starting value; an algebraic one is overwritten
    # from its definition below.
    ode = set().union(*(_derivative_targets(eq.lhs) for eq in flat.equations))
    for name in state_names:
        default = eq_ics.get(name, flat.state_variables[name].default)
        if name in ode and (
            resolve_override_raw(
                name,
                initial_conditions,
                default,
                known=known_states,
                namespaces=state_namespaces,
                surface="initial_conditions",
                kind="state",
            )
            is None
        ):
            unset.append(name)
        y0_list.append(
            _resolve_override(
                name,
                initial_conditions,
                default,
                known=known_states,
                namespaces=state_namespaces,
                surface="initial_conditions",
                kind="state",
            )
        )
    y0 = np.array(y0_list, dtype=float)
    if flat.initialization_equations:
        _apply_scalar_initialization_system(
            flat,
            y0,
            state_names,
            eq_ics,
            initial_conditions,
            dict(zip(compiled.parameter_names, param_values)),
            float(t0),
            unset,
        )
    if unset:
        # esm-spec §11.4: an unknown with no starting value.
        raise MissingInitialValueError(unset)

    # Override y0 for algebraic states so the t=0 sample is consistent.
    algebraic_vector_func = compiled.algebraic_vector_func
    if algebraic_vector_func is not None:
        try:
            alg_vals_at_0 = np.asarray(algebraic_vector_func(*y0, *param_values), dtype=float)
            for i, name in enumerate(compiled.algebraic_state_names):
                idx = state_names.index(name)
                y0[idx] = float(alg_vals_at_0[i])
        except Exception:
            # If the algebraic body can't be evaluated at the supplied IC
            # (e.g. division by zero from a missing differential IC), keep
            # the user-supplied / default value rather than crashing.
            pass

    # Clip only chemical species to non-negative before RHS evaluation;
    # generic state variables (position, velocity, etc.) may legitimately
    # be negative and must not be mutated.
    species_mask = np.array(
        [flat.state_variables[name].type == "species" for name in state_names],
        dtype=bool,
    )
    rhs_vector_func = compiled.rhs_vector_func

    def rhs_function(t: float, y: np.ndarray) -> np.ndarray:
        if species_mask.any():
            y_eval = y.copy()
            y_eval[species_mask] = np.maximum(y_eval[species_mask], 0.0)
        else:
            y_eval = y
        dydt = np.asarray(rhs_vector_func(*y_eval, *param_values), dtype=float)
        if not np.all(np.isfinite(dydt)):
            raise SimulationError("Non-finite derivatives encountered")
        return dydt

    event_functions: list[Callable] = []
    if flat.continuous_events:
        event_functions = _create_event_functions(
            flat.continuous_events, compiled.symbol_map, state_names
        )

    return _ScalarRhsBuild(
        compiled=compiled,
        param_values=param_values,
        state_names=state_names,
        y0=y0,
        rhs_function=rhs_function,
        event_functions=event_functions,
    )


def _simulate_scalar(
    flat: FlattenedSystem,
    tspan: tuple[float, float],
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    method: str,
    rtol: float,
    atol: float,
    cse: bool,
    prebuilt: _ScalarRhsBuild | None = None,
    maxiters: int | None = None,
    saveat: Any = None,
    callback: Any = None,
) -> Solution:
    """Integrate a scalar (non-array) flattened system via lambdified SymPy + SciPy.

    See :func:`earthsci_ast.problem.esm_problem` / :func:`earthsci_ast.problem.solve`
    for the full argument contract; this is the pathway a EsmProblem routes to when
    its system has no declared (resolvable) shapes, no array ops, no loader
    fields, and no provider injections.

    ``prebuilt`` is the :class:`_ScalarRhsBuild` the EsmProblem compiled at
    construction; ``None`` compiles here (the SymPy lambdify is cached on the
    flattened system either way, so the numbers are identical).
    """
    try:
        build = (
            prebuilt
            if prebuilt is not None
            else _build_scalar_rhs(
                flat, parameters, initial_conditions, cse=cse, t0=float(tspan[0])
            )
        )
        compiled = build.compiled
        state_names = build.state_names
        algebraic_state_names = compiled.algebraic_state_names
        algebraic_vector_func = compiled.algebraic_vector_func
        observed_names = compiled.observed_names
        observed_vector_func = compiled.observed_vector_func
        param_values = build.param_values

        # Observed-only path: no state variables to integrate, but the model
        # has observed bindings whose values we still need to expose to the
        # caller (e.g. tests that assert against algebraic-only quantities
        # like cloud_albedo's R_c and γ). Sample observed bodies on a
        # synthetic uniform grid over tspan.
        if not state_names:
            t0_, t1_ = float(tspan[0]), float(tspan[1])
            # `saveat` is honoured HERE too. An algebraic body can be evaluated
            # at any time at all, so a caller naming its output times is the
            # cheapest possible request — and answering it from a fixed grid
            # instead meant an inline test asserting an algebraic quantity at,
            # say, t=60 s of a 3600 s span was told "no saved state at t=60.0".
            t_out = _saveat_times(saveat, t0_, t1_)
            if t_out is None:
                # 1001-node sampling grid for this stateless path (unrelated to
                # the dense-output budget ``DENSE_OUTPUT_MIN_POINTS``).
                t_out = np.linspace(t0_, t1_, 1001)
            if not t_out.size:
                y_out = np.empty((len(observed_names), 0), dtype=float)
            elif observed_names and observed_vector_func is not None:
                obs_vals = observed_vector_func(t_out, *param_values)
                y_out = _observed_rows(obs_vals, t_out.size, observed_names)
            else:
                y_out = np.empty((0, t_out.size), dtype=float)
            if callback is not None:
                callback(t_out, y_out)
            return Solution(
                t=t_out,
                y=y_out,
                vars=list(observed_names),
                retcode=ReturnCode.Success,
                message="The solver successfully reached the end of the integration interval.",
                nfev=0,
                njev=0,
                nlu=0,
            )

        y0 = build.y0
        solver_options: dict[str, Any] = {
            "method": method,
            "rtol": rtol,
            "atol": atol,
            "dense_output": True,
        }
        if build.event_functions:
            solver_options["events"] = build.event_functions

        sol = solve_ivp(
            fun=_limit_iters(build.rhs_function, maxiters),
            t_span=tspan,
            y0=y0,
            **solver_options,
        )

        t_out, y_out = _densify_solution(sol, tspan, saveat=saveat)

        # Recover algebraic-only state values along the entire output trajectory.
        # The integrator does not advance them (their derivative is 0), so the
        # only faithful values are the ones computed from the algebraic body
        # with the differential states at each output time.
        if algebraic_state_names and y_out.size and algebraic_vector_func is not None:
            y_out = y_out.copy()
            state_arrays = [y_out[i, :] for i in range(len(state_names))]
            alg_results = algebraic_vector_func(*state_arrays, *param_values)
            for i, name in enumerate(algebraic_state_names):
                idx = state_names.index(name)
                val = alg_results[i]
                if np.isscalar(val):
                    y_out[idx, :] = float(val)
                else:
                    y_out[idx, :] = np.asarray(val, dtype=float)

        # Compute observed-variable trajectories from the (now algebraic-state-
        # corrected) state trajectory and append them to the result so callers
        # can query observed quantities (e.g. cloud_albedo's R_c and γ) on the
        # same time grid as the states.
        out_vars: list[str] = list(state_names)
        if observed_names and y_out.size and observed_vector_func is not None:
            state_arrays = [y_out[i, :] for i in range(len(state_names))]
            obs_results = observed_vector_func(t_out, *state_arrays, *param_values)
            obs_block = _observed_rows(obs_results, t_out.size, observed_names)
            y_out = np.vstack([y_out, obs_block])
            out_vars.extend(observed_names)

        retcode, message = _retcode_from_scipy(sol)
        if callback is not None:
            callback(t_out, y_out)
        return Solution(
            t=t_out,
            y=y_out,
            vars=out_vars,
            retcode=retcode,
            message=message,
            nfev=sol.nfev,
            njev=sol.njev,
            nlu=sol.nlu,
            events=sol.t_events if sol.t_events is not None and len(sol.t_events) > 0 else None,
        )

    except UnsupportedDimensionalityError:
        # Spec contract: PDE rejection is a hard error, never a result code.
        raise
    except Exception as e:
        return _failure_result(f"Simulation failed: {e}", retcode=_retcode_for_error(e))


def _apply_scalar_initialization_system(
    flat: FlattenedSystem,
    y0: np.ndarray,
    state_names: list[str],
    eq_ics: dict[str, float],
    initial_conditions: dict[str, Any],
    params: dict[str, float],
    t0: float,
    unset: list[str],
) -> None:
    """The initialization system (esm-spec §11.4.3) on the scalar pathway, by
    the array pathway's plan and step evaluation over a layout of one cell per
    state. ``y0`` holds the defaults, the explicit initial conditions and the
    supplied values; a state a step sets leaves ``unset``. This pathway takes
    no ``strip``, so a truly implicit part is refused."""
    from .simulation_array import (
        _apply_initialization_system,
        _plan_initialization_system,
        start_of_run_observeds,
    )

    layout = {n: slice(i, i + 1) for i, n in enumerate(state_names)}
    overridden: set[int] = set()
    defaulted: set[int] = set()
    for name in state_names:
        raw = resolve_override_raw(
            name,
            initial_conditions,
            None,
            known=set(flat.state_variables),
            namespaces=flat_namespace_scope(flat),
            surface="initial_conditions",
            kind="state",
        )
        if raw is not None:
            overridden.add(layout[name].start)
        if flat.state_variables[name].default is not None:
            defaulted.add(layout[name].start)
    arrays, scalars = start_of_run_observeds(flat, list(eq_ics.items()), params, t0)
    # An unset state starts as NaN, so a step that gives it a value is seen.
    for name in unset:
        y0[layout[name].start] = np.nan
    planned = _plan_initialization_system(
        flat,
        shapes={},
        state_layout=layout,
        field_ic_eqs=list(eq_ics.items()),
        overridden=overridden,
        defaulted=defaulted,
        var_axes={},
    )
    _apply_initialization_system(
        flat,
        y0,
        planned,
        shapes={},
        state_layout=layout,
        var_axes={},
        scope_arrays=arrays,
        param_values=params,
        observed_scalars=scalars,
        t0=t0,
    )
    for name in list(unset):
        i = layout[name].start
        if np.isnan(y0[i]):
            y0[i] = 0.0
        else:
            unset.remove(name)
