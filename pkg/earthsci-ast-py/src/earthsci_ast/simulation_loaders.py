"""Loader-segmented simulation pathway (data-loader cadence segmentation).

Implements the data-loader execution path of
:func:`earthsci_ast.simulation.simulate` — provider sampling / epoch
mapping / value-coercion helpers, cadence-boundary computation, and
:func:`_simulate_with_loaders`, which integrates a system in
piecewise-constant forcing segments, refreshing the loader arrays between
segments (RFC pure-io-data-loaders §4.3).
``earthsci_ast.simulation`` re-exports this module's API.
"""

from __future__ import annotations

import datetime as _dt
from dataclasses import dataclass
from collections.abc import Mapping, Sequence
from typing import Any, Callable

import numpy as np

from .compiler import CompilerRefusedRuleError, active_policy
from .errors import MissingDataError
from .flatten import (
    FlattenedSystem,
    LoaderField,
    UnsupportedDimensionalityError,
)
from .simulation_array import (
    _densify_solution,
    _fill_build_inspection,
    _NumpyRhsBuild,
    _observed_trajectory,
    single_build,
)
from .simulation_common import (
    DENSE_OUTPUT_MIN_POINTS,
    ReturnCode,
    Solution,
    _failure_result,
    _limit_iters,
    _retcode_for_error,
    solve_ivp,
)
from .state_precision import round_states, storing_states
from .sympy_bridge import SimulationError

# A loader provider executes one data-loader field at a simulation time and
# returns its current value as a flat float array. Time is the simulation
# clock (the same ``t`` the RHS sees); a const field is queried once at the
# start, a discrete field once per cadence segment. Inject a custom provider
# (e.g. a fixture stub) via ``esm_problem(..., loader_provider=...)``; the default
# executes the real loader I/O.
LoaderProvider = Callable[[LoaderField, float], "np.ndarray"]


def _provider_sample_field(provider: Any, t: float) -> np.ndarray:
    """Sample a top-level ``providers`` entry at simulation time ``t``.

    Accepts four duck-typed shapes so a fixture stub or a real EarthSciIO
    ``Provider`` both fit with no per-script glue (DESIGN pde_simulation_pipeline
    §2): a plain callable ``(t) -> array_like``; an object exposing ``sample(t)``;
    one exposing ``provider_sample(t)`` (the Julia-parity name); or a real
    EarthSciIO ``Provider`` (``materialize()`` / ``refresh()`` →
    ``NativeDataset``, plus ``refresh_times()``).

    The EarthSciIO branch is duck-typed on the ``materialize`` + ``refresh_times``
    contract so ESS keeps NO hard ``earthsciio`` import — the Python analog of the
    Julia weakdep extension (``EarthSciASTEarthSciIOExt``), keeping the
    two rigs decoupled (see ``data_sources/esio_provider.py``). The ``providers=``
    seam samples ONCE at build time, so ``materialize()`` is the right entry
    (CONST reads the single file; DISCRETE primes at the window start), and the
    provider's native array is returned UNREORDERED — ESS is agnostic to
    dimension order and any [lat,lon]→[x,y] reconciliation is the model's job.
    One provider is bound per consumer variable, so exactly one data variable is
    expected; a multi-variable sample is a binding error the caller must split."""
    if (
        callable(provider)
        and not hasattr(provider, "sample")
        and not hasattr(provider, "provider_sample")
    ):
        return provider(t)
    if hasattr(provider, "sample"):
        return provider.sample(t)
    if hasattr(provider, "provider_sample"):
        return provider.provider_sample(t)
    if hasattr(provider, "materialize") and hasattr(provider, "refresh_times"):
        # One provider is bound per consumer variable, so exactly one data
        # variable is expected; the single-variable extraction / error is shared
        # with the DISCRETE refresh path (:func:`_single_var_array`).
        return _single_var_array(provider.materialize())
    raise SimulationError(
        "provider must be callable (t)->array, expose sample(t) / "
        "provider_sample(t), or be an EarthSciIO Provider (materialize/"
        f"refresh_times); got {type(provider).__name__}"
    )


def _field_epoch(field: LoaderField) -> _dt.datetime | None:
    """Absolute instant of simulation-clock 0 for ``field`` (C1's clock mapping).

    ``temporal.start`` is sim-clock zero, so a provider's ``refresh_times``
    anchor converts back to the simulation clock by subtracting it. ``None`` when
    the loader has no temporal anchor (a CONST loader, or a discrete loader with
    no ``start``) — the caller then falls back to local frequency arithmetic.
    """
    temporal = field.data_source.temporal
    start = getattr(temporal, "start", None) if temporal is not None else None
    if not start:
        return None
    from .data_sources.time_resolution import _coerce_datetime

    return _coerce_datetime(start)


def _sim_clock_epoch(flat: FlattenedSystem) -> _dt.datetime | None:
    """Absolute instant of simulation-clock 0: the run domain's ``reference_time``
    (falling back to its ``temporal.start``), as a naive UTC datetime.

    This is the clock origin that maps a loader refresh at sim-time ``when`` to
    the absolute instant ``epoch + when``. A loader's own ``temporal.start`` is a
    data-availability bound and cadence-alignment anchor (e.g. 1940 for ERA5),
    NOT the simulation clock origin; anchoring the clock there made loaders
    request data at the availability start (1940) instead of the actual run
    window. Normalised to naive UTC so it stays comparable with the loaders'
    naive temporal anchors (avoids aware/naive datetime errors in the cadence
    path). Returns ``None`` when the domain has no temporal anchor, so the caller
    falls back to the per-loader epoch (unchanged behaviour for such systems).
    """
    domain = getattr(flat, "domain", None)
    temporal = getattr(domain, "temporal", None) if domain is not None else None
    if temporal is None:
        return None
    from .data_sources.time_resolution import _coerce_datetime

    for attr in ("reference_time", "start"):
        value = getattr(temporal, attr, None)
        if not value:
            continue
        when = _coerce_datetime(value)
        if when.tzinfo is not None:
            when = when.astimezone(_dt.timezone.utc).replace(tzinfo=None)
        return when
    return None


def _coerce_field_values(obj: Any) -> np.ndarray:
    """Float array from a provider field, regardless of its container.

    Handles an EarthSciIO ``NativeField`` (``.data`` + ``.dims``), an xarray
    ``DataArray`` (``.values``), and a bare ndarray / list.
    """
    if hasattr(obj, "values") and not isinstance(obj, np.ndarray):
        return np.asarray(obj.values, dtype=float)
    if hasattr(obj, "data") and hasattr(obj, "dims"):
        return np.asarray(obj.data, dtype=float)
    return np.asarray(obj, dtype=float)


def _extract_loader_var(native: Any, var: str) -> np.ndarray:
    """Pull ``var``'s raw values from a provider's native dataset.

    Accepts a :class:`~earthsci_ast.data_sources.grid.GridLoadResult` or an
    EarthSciIO ``NativeDataset`` (either exposes a ``.variables`` mapping), or a
    bare array returned by a minimal stub provider.

    ``var`` is the reader's ON-DISK key. From esm 1.0.0 that is exactly what a
    :class:`~earthsci_ast.flatten.LoaderField` carries: the binding lives on the
    consuming parameter and names its ``file_variable`` directly, so the
    semantic-name -> file-name remap 0.x needed (a GeoTIFF band ``"Band1"``
    behind a model-facing ``"fuel_model"``) has nothing left to do — the
    model-facing name is the PARAMETER's, and it is ``field.name``.
    """
    variables = getattr(native, "variables", None)
    if variables is not None:
        return _coerce_field_values(variables[var])
    return _coerce_field_values(native)


def _provider_array(field: LoaderField, native: Any, target: Any = None) -> np.ndarray:
    """Lower a provider's native field to the flat sim-grid array the RHS reads.

    The raw ``field.var`` array is flattened unchanged (identity for a
    native==sim-grid fixture or a stub provider). ``target`` is a vestigial,
    ignored parameter retained only for backward call-compatibility — the loader
    target-grid / regrid machinery was removed in v0.8.0 (loader fields are
    injected raw).
    """
    return _extract_loader_var(native, field.var).reshape(-1)


def _loader_cadence_boundaries(
    discrete_fields: list[LoaderField], t0: float, t1: float
) -> list[float]:
    """Interior cadence-boundary times in the open interval ``(t0, t1)``.

    Each discrete loader refreshes every ``temporal.frequency`` seconds; the
    union of those tick times (relative to the integration start ``t0``) marks
    where the integration must pause, refresh the loader arrays, and restart so
    the forcing is piecewise-constant and the RHS stays pure within a segment
    (the terminal-event segmentation the campaign spike calls for). A discrete
    loader with no parseable frequency contributes no interior boundary (a
    single segment over the whole span)."""
    from .data_sources.time_resolution import (
        TimeResolutionError,
        parse_iso_duration,
    )

    boundaries: set[float] = set()
    for f in discrete_fields:
        temporal = f.data_source.temporal
        freq = getattr(temporal, "frequency", None) if temporal is not None else None
        if not freq:
            continue
        try:
            step = parse_iso_duration(freq).approximate_seconds()
        except TimeResolutionError:
            continue
        if step <= 0:
            continue
        k = 1
        while True:
            b = t0 + k * step
            if b >= t1:
                break
            boundaries.add(b)
            k += 1
    return sorted(boundaries)


def _delta_seconds(later: _dt.datetime, earlier: _dt.datetime) -> float:
    """Seconds between two datetimes, tolerant of mixed tz-awareness.

    The in-tree provider's anchors and epoch are both naive (from
    ``_coerce_datetime``); a real EarthSciIO provider may return tz-aware
    anchors. Normalise so the wall-clock difference is well defined either way.
    """
    if later.tzinfo is not None and earlier.tzinfo is None:
        later = later.replace(tzinfo=None)
    elif later.tzinfo is None and earlier.tzinfo is not None:
        earlier = earlier.replace(tzinfo=None)
    return (later - earlier).total_seconds()


def _provider_segment_boundaries(
    discrete_fields: list[LoaderField],
    providers: dict[str, Any],
    epochs: dict[str, _dt.datetime | None],
    t0: float,
    t1: float,
) -> list[float]:
    """Interior cadence boundaries (sim-clock) from providers' refresh_times.

    Each discrete provider's :meth:`Provider.refresh_times` gives absolute
    cadence anchors; subtracting the loader epoch maps them onto the simulation
    clock. A provider that supplies no times (unbounded, or an in-tree provider
    without a usable epoch/frequency) falls back to local frequency arithmetic
    (:func:`_loader_cadence_boundaries`) so the behaviour degrades gracefully.
    Only strictly-interior boundaries ``t0 < b < t1`` are returned; the seed at
    ``t0`` and the final time ``t1`` are added by the caller.
    """
    boundaries: set[float] = set()
    for f in discrete_fields:
        provider = providers.get(f.name)
        epoch = epochs.get(f.name)
        times: list[Any] = []
        if provider is not None:
            try:
                times = list(provider.refresh_times())
            except (AttributeError, TypeError):
                # Only duck-type shape mismatches (no refresh_times / not
                # iterable) fall back to local frequency arithmetic; a genuine
                # provider failure (I/O, cadence bug) propagates.
                times = []
        if times and epoch is not None:
            for anchor in times:
                b = _delta_seconds(anchor, epoch)
                if t0 < b < t1:
                    boundaries.add(float(b))
        else:
            for b in _loader_cadence_boundaries([f], t0, t1):
                if t0 < b < t1:
                    boundaries.add(float(b))
    return sorted(boundaries)


@dataclass
class SegmentedSeed:
    """Segment 0 of a cadence-segmented run, built at CONSTRUCTION.

    Holds everything a run needs to start without touching a provider again: the
    shared array registry with segment 0's data in it, the closure that advances
    that registry to a later boundary (which owns the provider objects, so
    carrying it carries them), the boundary list, the compiled right-hand side
    and the loader-invariant build products.

    ``consumed`` is set when a run has taken it. The driver MUTATES the registry
    in place as it crosses boundaries, so after one run it holds the LAST
    segment's data rather than segment 0's: a second run re-seeds from the
    providers exactly as an unseeded one does, which is correct rather than
    cheap. The common shape — build once, run once — pays for segment 0 once.
    A build that holds its own copy of the arrays (``compiler="jax"``) is not
    changed by a run, so its seed is never consumed.
    """

    loader_arrays: dict[str, np.ndarray]
    refresh_fn: Callable[[float], None]
    refreshable_inputs: frozenset[str]
    seg_ends: list[float]
    build: _NumpyRhsBuild
    static_cache: dict[str, Any]
    t0: float
    consumed: bool = False


def _build_segment(*args: Any, **kwargs: Any) -> Any:
    """Build a segment's right-hand side with the compiler in force."""
    policy = active_policy()
    return single_build("native" if policy is None else policy.compiler)(*args, **kwargs)


def _seed_first_segment(
    flat: FlattenedSystem,
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    t0: float,
    loader_arrays: dict[str, np.ndarray],
    refresh_fn: Callable[[float], None],
    seg_ends: list[float],
    static_cache: dict[str, Any] | None,
    refreshable_inputs: frozenset[str],
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
) -> SegmentedSeed:
    """Build the FIRST cadence segment, and keep it for the run.

    The segmented engines compile per segment, so construction otherwise has no
    build to exercise and the active compiler could refuse nothing — a document
    whose rules it cannot run would be accepted at construction and fail
    somewhere inside `solve`, which esm-libraries-spec §2.5.2 forbids of every
    build failure. This is segment 0 of the run, built exactly as the driver
    builds it: refresh the discrete forcing to ``t0``, compile, then exercise the
    right-hand side and the output-time observeds the way a one-shot build does.

    The whole seed is handed to the run, not just its cache: the providers have
    already been sampled for segment 0, and sampling them again on the first
    `solve` would make every construction cost an extra fetch — a network round
    trip for a real loader.
    """
    from .problem import exercise_every_evaluation

    if static_cache is None:
        static_cache = {}
    refresh_fn(t0)
    build = _build_segment(
        flat,
        parameters,
        initial_conditions,
        loader_arrays=loader_arrays,
        static_cache=static_cache,
        # A seed is a BUILD, not a run, so a document whose whole content is its
        # observed graph is built rather than refused for having nothing to
        # integrate — the same reading `esm_problem` gives a one-shot build.
        build_only=True,
        # Segment 0's initial state is the run's: its `ic` right-hand sides read
        # `t` and the data refreshed above at t0 (esm-spec §11.4.2).
        start_time=t0,
        refreshable_inputs=refreshable_inputs,
        const_array_boundaries=const_array_boundaries,
    )
    exercise_every_evaluation(flat, build, t0)
    return SegmentedSeed(
        loader_arrays=loader_arrays,
        refresh_fn=refresh_fn,
        refreshable_inputs=refreshable_inputs,
        seg_ends=list(seg_ends),
        build=build,
        static_cache=static_cache,
        t0=t0,
    )


def _run_cadence_segmented_solve(
    flat: FlattenedSystem,
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    method: str,
    rtol: float,
    atol: float,
    t0: float,
    seg_ends: list[float],
    loader_arrays: dict[str, np.ndarray],
    refresh_fn: Callable[[float], None],
    inspect: Any | None = None,
    maxiters: int | None = None,
    static_cache: dict[str, Any] | None = None,
    seed: SegmentedSeed | None = None,
    refreshable_inputs: frozenset[str] = frozenset(),
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
    output_times: np.ndarray | None = None,
) -> Solution:
    """The ONE discrete-cadence segmented solve — both the ``providers=`` seam
    (:func:`_simulate_with_discrete_providers`) and the ``loader_fields`` seam
    (:func:`_simulate_with_loaders`) route through this, so there is a single
    segmentation implementation rather than two parallel copies.

    ``loader_arrays`` is pre-seeded with the CONST loader fields; ``refresh_fn(when)``
    updates its DISCRETE entries to the cadence record covering the segment that
    starts at ``when`` seconds (idempotent at ``t0`` — a caller that already seeded
    the discrete fields simply re-seeds them). For each segment we call ``refresh_fn``
    and then REBUILD the RHS. Rebuilding is correct whether or not the NumPy build
    hoists a state-free, loader-derived regrid into build-once static geometry: a
    hoisted ``Era5Regrid.*_xy`` captures its loader input at build time, so a reused
    RHS with an in-place-mutated buffer would freeze it, whereas a rebuild always
    reflects the current segment's data (the Python analog of the Julia ``live_param``
    taint that defers the regrid off the const-setup partition). State is threaded
    across boundaries — continuous; only the forcing jumps. The build inspection, if
    given, is filled from the seed (t0) build."""
    # Spread the whole-run DENSE_OUTPUT_MIN_POINTS budget across the cadence
    # segments (so a multi-segment run doesn't multiply the per-segment grid), but
    # floor each segment at 11 nodes: a short segment still needs enough interior
    # samples for the fixture runners' linear interpolation to track the curve.
    per_seg_pts = max(11, (DENSE_OUTPUT_MIN_POINTS // len(seg_ends)) + 1)
    t_current = t0
    y_current: np.ndarray | None = None
    elem_names: list[str] = []
    t_chunks: list[np.ndarray] = []
    y_chunks: list[np.ndarray] = []
    observed_chunks: list[dict[str, np.ndarray]] = []
    nfev = njev = nlu = 0
    last_message = ""
    retcode = ReturnCode.Success
    # Persist the loader-INVARIANT build products (join-key bins + the const regrid
    # GEOMETRY A_ij/A_j/W_ij) across segment rebuilds: only the loader-VOLATILE
    # observeds (the regrid APPLY W·field) change per segment, so the expensive
    # const geometry is materialized once at the seed build and reused, not
    # re-clipped every hour. Seeded on the seg-0 build; read on every later build.
    #
    # A caller-owned cache arrives already populated: `esm_problem` builds this
    # document's first segment at CONSTRUCTION (so the compiler can refuse it
    # there, esm-libraries-spec §2.5.10) and hands the products forward, so the
    # const geometry is materialized once for the Problem rather than once per
    # `solve`.
    if static_cache is None:
        static_cache = {}
    for seg_idx, seg_end in enumerate(seg_ends):
        if seg_idx == 0 and seed is not None and not seed.consumed:
            # Segment 0 was built at construction, on this same registry and
            # these same providers — so take it rather than re-sampling and
            # re-compiling it. Taken ONCE: the loop mutates the registry in
            # place as it crosses boundaries, so a later run re-seeds from the
            # providers like any unseeded one.
            build = seed.build
            seed.consumed = isinstance(build, _NumpyRhsBuild)
        elif seg_idx and not isinstance(build, _NumpyRhsBuild):
            # The forcing is an argument of the compiled right-hand side.
            refresh_fn(t_current)
            build = build.with_forcing({name: loader_arrays[name] for name in refreshable_inputs})
        else:
            # Refresh the discrete forcing to the hour covering this segment
            # start, then REBUILD the RHS so a const-hoisted regrid picks up the
            # slice.
            refresh_fn(t_current)
            build = _build_segment(
                flat,
                parameters,
                initial_conditions,
                loader_arrays=loader_arrays,
                static_cache=static_cache,
                # Only segment 0's initial state is used, and it is the run's
                # start: there the data was just refreshed at t0, and `t` is t0
                # (esm-spec §11.4.2). A later segment continues from the state.
                start_time=t_current,
                refreshable_inputs=refreshable_inputs,
                const_array_boundaries=const_array_boundaries,
            )
        if seg_idx == 0:
            y_current = build.y0
            elem_names = build.elem_names
            if inspect is not None:
                _fill_build_inspection(inspect, flat, build, t0, loader_arrays=build.input_arrays)
        sol = solve_ivp(
            fun=_limit_iters(build.rhs_function, maxiters),
            t_span=(t_current, seg_end),
            y0=y_current,
            method=storing_states(method, build.narrow_states),
            rtol=rtol,
            atol=atol,
            dense_output=True,
        )
        nfev += int(sol.nfev)
        njev += int(sol.njev)
        nlu += int(sol.nlu)
        last_message = sol.message
        # Use the refreshed model's value at a shared seam. The state is
        # continuous, but observations of discrete inputs can jump there.
        last_segment = not sol.success or seg_idx + 1 == len(seg_ends)
        reached_end = seg_end if sol.success else float(sol.t[-1])
        if output_times is None:
            seg_t, seg_y = _densify_solution(
                sol, (t_current, seg_end), min_points=per_seg_pts, densify_partial=True
            )
            if not last_segment:
                seg_t = seg_t[:-1]
                seg_y = seg_y[:, :-1]
        else:
            before_end = output_times <= reached_end if last_segment else output_times < reached_end
            times = [output_times[(output_times >= t_current) & before_end]]
            # Keep the run endpoints for existing out-of-span saveat requests.
            if seg_idx == 0:
                times.append(np.asarray([t0]))
            if last_segment:
                times.append(np.asarray([reached_end]))
            seg_t = np.unique(np.concatenate(times))
            if sol.sol is None:
                keep = np.isin(sol.t, seg_t)
                seg_t, seg_y = sol.t[keep], sol.y[:, keep]
            else:
                seg_y = sol.sol(seg_t) if seg_t.size else sol.y[:, :0]
        seg_y = round_states(seg_y, build.narrow_states)
        if seg_t.size:
            t_chunks.append(seg_t)
            y_chunks.append(seg_y)
            observed_names, observed_rows = _observed_trajectory(flat, build, seg_t, seg_y)
            observed_chunks.append(dict(zip(observed_names, observed_rows)))
        if not sol.success:
            retcode = ReturnCode.Failure
            last_message = (
                f"Simulation failed in cadence segment [{t_current}, {seg_end}]: {sol.message}"
            )
            break
        t_current = seg_end
        y_current = sol.y[:, -1]

    # An observed may be unevaluable in one segment. Keep only rows available
    # over the whole trajectory, as in the nonsegmented output sampler.
    names = [name for name in observed_chunks[0] if all(name in chunk for chunk in observed_chunks)]
    y_out = np.concatenate(y_chunks, axis=1)
    if names:
        observed_rows = [
            np.concatenate([chunk[name] for chunk in observed_chunks]) for name in names
        ]
        y_out = np.vstack([y_out, *observed_rows])
    return Solution(
        t=np.concatenate(t_chunks),
        y=y_out,
        vars=[*elem_names, *names],
        retcode=retcode,
        message=last_message,
        nfev=nfev,
        njev=njev,
        nlu=nlu,
    )


def _simulate_with_loaders(
    flat: FlattenedSystem,
    tspan: tuple[float, float],
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    method: str,
    rtol: float = 1e-10,
    atol: float = 1e-12,
    loader_provider: LoaderProvider | None = None,
    provider_factory: Callable | None = None,
    maxiters: int | None = None,
    static_cache: dict[str, Any] | None = None,
    seed_only: bool = False,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
    seed: SegmentedSeed | None = None,
    output_times: np.ndarray | None = None,
) -> Solution | None:
    """Integrate a system whose RHS reads data-loader fields (RFC §4.3).

    ``seed_only`` stops after the FIRST SEGMENT'S BUILD and returns ``None``.
    That is the per-segment seed esm-libraries-spec §2.5.10 puts under the
    compiler: this engine has no construction-time build of its own — it
    rebuilds per cadence boundary — so without a seed here a compiler could not
    refuse the document at construction, which §2.5.2 requires of every build
    failure. The products land in ``static_cache``, which the real run reuses,
    so the seed is paid once per Problem rather than once per `solve`.

    Loader fields are external inputs, not equations: a coupling edge already
    substituted each loader's producer symbol (e.g. ``ERA5.pl.u``) into its
    consumer's equation at flatten time. Here we execute the loaders and bind
    their arrays into the NumPy RHS as read-only inputs, updated at each
    loader's cadence:

    * **const** (static loader, no ``temporal``): loaded once before
      integration; the value is fixed for the whole run.
    * **discrete** (temporal loader): loaded at the start, then refreshed at
      every cadence boundary via terminal-event-style segmentation — the
      integration is split at the boundaries, the loader arrays are reloaded
      between segments, and the solver restarts from the carried-over state.

    The RHS reads a single shared array registry that is mutated only between
    segments, so within any segment the forcing is constant and the derivative
    is a pure function of the state. With no loader fields this function is
    never reached (``simulate`` routes elsewhere).

    Two provider seams feed the registry:

    * ``loader_provider`` — a legacy per-call callable ``(LoaderField, t) ->
      ndarray`` (offline stubs / backward compatibility); cadence boundaries
      come from local frequency arithmetic.
    * otherwise the **provider-object** path (default): one
      :class:`~earthsci_ast.data_sources.provider.Provider` is built per
      loader field at setup (the in-tree :class:`LoadDataProvider` by default, or
      an injected ``provider_factory`` — e.g. a real EarthSciIO provider).
      CONST → ``materialize()`` once, DISCRETE → ``refresh(t)`` at the seed and
      each boundary, with boundaries taken from ``Provider.refresh_times()``.
      Native arrays are bound RAW (on their native grid); any native→sim regrid
      is an in-model coupling expression the RHS evaluates (the obsolete regrid
      seam was removed in v0.8.0), not a bind-time transform."""
    if seed is not None and not seed.consumed:
        # Construction already did this document's setup and built segment 0 on
        # these very providers. Re-running the setup would sample them again —
        # a second network round trip for a real loader — so the run starts from
        # the seed instead. `_run_cadence_segmented_solve` takes segment 0 from
        # it and drives the rest normally.
        try:
            return _run_cadence_segmented_solve(
                flat,
                parameters,
                initial_conditions,
                method,
                rtol,
                atol,
                seed.t0,
                seed.seg_ends,
                seed.loader_arrays,
                seed.refresh_fn,
                maxiters=maxiters,
                static_cache=seed.static_cache,
                seed=seed,
                refreshable_inputs=seed.refreshable_inputs,
                const_array_boundaries=const_array_boundaries,
                output_times=output_times,
            )
        except UnsupportedDimensionalityError:
            raise
        except CompilerRefusedRuleError:
            raise
        except Exception as e:
            return _failure_result(f"Simulation failed: {e}", retcode=_retcode_for_error(e))

    try:
        t0, t1 = float(tspan[0]), float(tspan[1])

        const_fields = [f for f in flat.loader_fields if f.cadence == "const"]
        discrete_fields = [f for f in flat.loader_fields if f.cadence != "const"]
        refreshable_inputs = frozenset(f.name for f in discrete_fields)

        # The shared registry the RHS reads each step. Mutated in place (never
        # rebound) so every per-step EvalContext sees the current segment's data.
        loader_arrays: dict[str, np.ndarray] = {}

        def _read(f: LoaderField, thunk: Callable[[], Any]) -> np.ndarray:
            # A field whose source cannot be read has no value: name the
            # parameter and its source rather than the transport error alone.
            try:
                return thunk()
            except MissingDataError:
                raise
            except Exception as e:
                raise MissingDataError(
                    f.name, flat.parameters.get(f.name), reason=f"{type(e).__name__}: {e}"
                ) from e

        if loader_provider is not None:
            # Legacy seam: a per-call callable, kept for offline stub tests and
            # backward compatibility. Invoked once per segment (never per RHS);
            # boundaries from local frequency arithmetic.
            def _seed_const() -> None:
                for f in const_fields:
                    loader_arrays[f.name] = _read(
                        f, lambda f=f: np.asarray(loader_provider(f, t0), dtype=float)
                    )

            def _refresh_discrete(when: float) -> None:
                for f in discrete_fields:
                    loader_arrays[f.name] = _read(
                        f, lambda f=f: np.asarray(loader_provider(f, when), dtype=float)
                    )

            seg_ends = [
                b for b in _loader_cadence_boundaries(discrete_fields, t0, t1) if t0 < b < t1
            ] + [t1]
        else:
            # Provider-object path (default): build one Provider per loader field
            # at setup (EarthSciIO Provider contract; in-tree default backed by
            # load_data), CONST → materialize() once, DISCRETE → refresh() at the
            # seed and each boundary. Native fields are bound RAW (on their native
            # grid); any native→sim regrid is an in-model coupling expression the
            # RHS evaluates (the obsolete regrid seam was removed in v0.8.0).
            from .data_sources.provider import build_default_provider

            # Both the in-tree default and an injected provider_factory honour the
            # public ``(field, window) -> Provider`` contract, so route directly.
            factory = provider_factory if provider_factory is not None else build_default_provider

            # Sim-clock 0 is the run domain's reference_time (shared by all
            # loaders); only when the domain carries no temporal anchor do we
            # fall back to each loader's own temporal.start (its availability
            # start), preserving behaviour for systems without a reference_time.
            sim_epoch = _sim_clock_epoch(flat)
            epochs = {
                f.name: (sim_epoch if sim_epoch is not None else _field_epoch(f))
                for f in flat.loader_fields
            }

            def _window(f: LoaderField):
                epoch = epochs[f.name]
                if epoch is None:
                    return None
                return (
                    epoch + _dt.timedelta(seconds=t0),
                    epoch + _dt.timedelta(seconds=t1),
                )

            providers = {f.name: factory(f, _window(f)) for f in flat.loader_fields}

            def _abs(f: LoaderField, when: float):
                epoch = epochs[f.name]
                if epoch is None:
                    return None
                return epoch + _dt.timedelta(seconds=when)

            def _seed_const() -> None:
                for f in const_fields:
                    loader_arrays[f.name] = _read(
                        f, lambda f=f: _provider_array(f, providers[f.name].materialize())
                    )

            def _refresh_discrete(when: float) -> None:
                for f in discrete_fields:
                    loader_arrays[f.name] = _read(
                        f,
                        lambda f=f: _provider_array(f, providers[f.name].refresh(_abs(f, when))),
                    )

            seg_ends = _provider_segment_boundaries(discrete_fields, providers, epochs, t0, t1) + [
                t1
            ]

        # CONST loaders: execute ONCE before integration. The DISCRETE loaders are
        # seeded per segment by the shared core (via `_refresh_discrete`, starting
        # at t0), so they are read once per segment and never double-seeded.
        _seed_const()

        if seed_only:
            return _seed_first_segment(
                flat,
                parameters,
                initial_conditions,
                t0,
                loader_arrays,
                _refresh_discrete,
                seg_ends,
                static_cache,
                refreshable_inputs,
                const_array_boundaries,
            )

        # One segmented driver for both loader seams: `_seed()` above already
        # materialized the CONST fields into `loader_arrays`; the shared core
        # re-seeds the DISCRETE fields per segment via `_refresh_discrete` and
        # rebuilds the RHS so a const-hoisted regrid tracks the current record.
        return _run_cadence_segmented_solve(
            flat,
            parameters,
            initial_conditions,
            method,
            rtol,
            atol,
            t0,
            seg_ends,
            loader_arrays,
            _refresh_discrete,
            maxiters=maxiters,
            static_cache=static_cache,
            refreshable_inputs=refreshable_inputs,
            const_array_boundaries=const_array_boundaries,
            output_times=output_times,
        )

    except UnsupportedDimensionalityError:
        raise
    except CompilerRefusedRuleError:
        # A compiler refusal is a BUILD failure, and esm-libraries-spec §2.5.2
        # makes a build failure raise rather than come back as a return code.
        raise
    except MissingDataError as e:
        # So is a field with no data at construction (the seed); during a run a
        # refresh that cannot be read is that run's failure.
        if seed_only:
            raise
        return _failure_result(f"Simulation failed: {e}", retcode=_retcode_for_error(e))
    except Exception as e:
        return _failure_result(f"Simulation failed: {e}", retcode=_retcode_for_error(e))


# --------------------------------------------------------------------------- #
# Cadence-aware ``providers=`` path (top-level ``data_sources`` injection seam).
#
# The plain ``providers=`` seam (``simulation.simulate``) materializes EVERY
# provider ONCE at t0 and integrates in a single shot — correct for a static
# loader (terrain, fuel), but a DISCRETE provider (hourly ERA5 met) then stays
# frozen at the ignition hour. The helpers below make that seam cadence-aware:
# CONST providers still materialize once, but a DISCRETE provider is re-sampled
# (its cadence record — the hour's ``valid_time`` slice) at every refresh
# boundary and the integration is segmented on those boundaries. This is the
# Python counterpart of the ESS-Julia ``simulate`` discrete-provider seam
# (``simulate.jl``): there a discrete provider is seeded into a LIVE
# ``param_arrays`` buffer and refreshed by the solver callback; here we rebuild
# the NumPy RHS per segment (see :func:`_simulate_with_discrete_providers`).
# --------------------------------------------------------------------------- #


def _provider_is_discrete(provider: Any) -> bool:
    """True if a ``providers=`` entry refreshes on a cadence (is DISCRETE).

    The definitive signal is a non-empty :meth:`Provider.refresh_times` (the
    EarthSciIO DISCRETE contract): a CONST provider (``is_const`` / no
    ``temporal``) returns ``[]``, and a plain callable / ``sample`` / bare stub
    exposes no ``refresh_times`` at all — so both stay on the materialize-once
    path and existing const runs are byte-for-byte unchanged.
    """
    if not (hasattr(provider, "refresh_times") and hasattr(provider, "refresh")):
        return False
    if getattr(provider, "is_const", False):
        return False
    try:
        return len(list(provider.refresh_times())) > 0
    except (AttributeError, TypeError):
        # Duck-type shape mismatch only (no refresh_times / non-iterable result) →
        # treat as const. A real refresh_times() failure must NOT be silently
        # reclassified as const, so it propagates.
        return False


def _provider_refresh_field(provider: Any, when: _dt.datetime) -> np.ndarray:
    """One DISCRETE provider's single data variable at absolute time ``when``.

    :meth:`Provider.refresh` snaps ``when`` to the loader cadence anchor and
    slices that record off the ``time_dim`` axis (the hour's ``valid_time`` for
    ERA5), so the returned native array is one lower rank than the multi-record
    file — e.g. ``[valid_time, pressure_level, lat, lon]`` → ``[pressure_level,
    lat, lon]``, matching the model's 3-D ``[era5_lev, era5_y, era5_x]`` field.
    One provider is bound per consumer variable, so a multi-variable dataset is a
    binding error (mirrors :func:`_provider_sample_field`).
    """
    nds = provider.refresh(when)
    if isinstance(nds, np.ndarray):
        # A provider that delivers its array itself (EsioDocumentProvider: its
        # declared select and unit conversion already applied).
        return np.asarray(nds, dtype=float)
    return _single_var_array(nds)


def _single_var_array(nds: Any) -> np.ndarray:
    """The single data variable of a provider sample as a float array (raising if
    the sample carries more than one — one provider is bound per consumer var)."""
    names = (
        nds.variable_names()
        if hasattr(nds, "variable_names")
        else list(getattr(nds, "variables", {}) or {})
    )
    if len(names) != 1:
        raise SimulationError(
            f"EarthSciIO provider yields {len(names)} data variables "
            f"{sorted(names)}; bind one provider per consumer variable "
            "(providers={'<ModelPath>.<param>': provider}) so each sample is a "
            "single field"
        )
    return np.asarray(nds[names[0]].data, dtype=float)


def _provider_epoch(provider: Any, t0: float) -> _dt.datetime | None:
    """Absolute instant of simulation-clock 0 for a DISCRETE provider.

    A provider that carries a ``time_origin`` (a document-built
    :class:`~earthsci_ast.data_sources.esio_provider.EsioDocumentProvider`) names
    that instant itself (esm-spec §2.2.7), so it is the epoch. Otherwise sim-clock
    ``t0`` is the run start; the runner anchors the provider ``window`` start at
    that instant (the ignition hour), so the epoch that maps a refresh anchor
    onto the sim clock is ``window[0] - t0``. Falls back to the first refresh
    anchor when the provider carries no window. Normalised to naive UTC so it
    compares cleanly with the (naive) cadence anchors.
    """
    origin = getattr(provider, "time_origin", None)
    if isinstance(origin, _dt.datetime):
        if origin.tzinfo is not None:
            origin = origin.astimezone(_dt.timezone.utc).replace(tzinfo=None)
        return origin
    win = getattr(provider, "window", None)
    anchor = win[0] if (win is not None and win[0] is not None) else None
    if anchor is None:
        try:
            times = list(provider.refresh_times())
        except (AttributeError, TypeError):
            # Duck-type shape mismatch only; a genuine refresh_times() failure
            # propagates rather than silently losing the epoch anchor.
            times = []
        anchor = times[0] if times else None
    if anchor is None:
        return None
    if getattr(anchor, "tzinfo", None) is not None:
        anchor = anchor.astimezone(_dt.timezone.utc).replace(tzinfo=None)
    return anchor - _dt.timedelta(seconds=float(t0))


def _simulate_with_discrete_providers(
    flat: FlattenedSystem,
    tspan: tuple[float, float],
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    method: str,
    rtol: float,
    atol: float,
    providers: dict[str, Any],
    inspect: Any | None = None,
    maxiters: int | None = None,
    static_cache: dict[str, Any] | None = None,
    seed_only: bool = False,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
    seed: SegmentedSeed | None = None,
    output_times: np.ndarray | None = None,
) -> Solution | None:
    """Cadence-aware ``providers=`` integration: segment on the DISCRETE
    providers' refresh boundaries so a time-varying loader changes in-sim.

    CONST providers (terrain, fuel) are sampled ONCE (``materialize``) and bound
    as fixed loader arrays; each DISCRETE provider (hourly ERA5 met) is seeded at
    ``t0`` and re-sampled — its cadence record, the hour's ``valid_time`` slice —
    at every refresh boundary. Boundaries are the union of the discrete
    providers' :meth:`Provider.refresh_times`, mapped onto the sim clock through
    the provider epoch (:func:`_provider_epoch`).

    Because the NumPy build HOISTS a state-free, loader-derived regrid into the
    build-once static geometry (``_time_varying_observeds`` keys only off state /
    ``t``, never off a loader array), mutating the loader buffer in place would
    NOT refresh a hoisted ``Era5Regrid.*_xy``. So the RHS is **rebuilt per
    segment** with the refreshed loader arrays — the const-hoisted regrid then
    reflects the current hour, and the fire behaviour stack (EMC / MidflameWind /
    Rothermel) it feeds varies over the run. This is the Python analog of the
    Julia ``live_param`` taint that defers the regrid off the const setup
    partition. The build inspection is filled from the seed (t0) build, so
    ``setup_arrays`` still exposes the ignition-hour geometry the const path did.

    With no discrete provider the caller never routes here (it takes the
    materialize-once path), so existing const runs are unaffected.
    """
    if seed is not None and not seed.consumed:
        # See the note on the loader entry point: construction built segment 0
        # on these providers, so the run takes it rather than re-sampling them.
        try:
            return _run_cadence_segmented_solve(
                flat,
                parameters,
                initial_conditions,
                method,
                rtol,
                atol,
                seed.t0,
                seed.seg_ends,
                seed.loader_arrays,
                seed.refresh_fn,
                inspect,
                maxiters=maxiters,
                static_cache=seed.static_cache,
                seed=seed,
                refreshable_inputs=seed.refreshable_inputs,
                const_array_boundaries=const_array_boundaries,
                output_times=output_times,
            )
        except UnsupportedDimensionalityError:
            raise
        except CompilerRefusedRuleError:
            raise
        except Exception as e:
            return _failure_result(f"Simulation failed: {e}", retcode=_retcode_for_error(e))

    try:
        t0, t1 = float(tspan[0]), float(tspan[1])

        discrete_names = [n for n, p in providers.items() if _provider_is_discrete(p)]
        refreshable_inputs = frozenset(discrete_names)
        const_names = [n for n in providers if n not in discrete_names]

        # Sim-clock ↔ datetime epoch. Prefer the run domain's reference_time
        # (shared by all loaders); else derive it per discrete provider from its
        # run window (the runner anchors the window start at the ignition hour =
        # the instant of sim-clock t0).
        sim_epoch = _sim_clock_epoch(flat)
        epochs: dict[str, _dt.datetime | None] = {
            n: (sim_epoch if sim_epoch is not None else _provider_epoch(providers[n], t0))
            for n in discrete_names
        }

        # Interior segment boundaries: the union of the discrete providers'
        # refresh anchors (hourly for ERA5) mapped onto the sim clock; only
        # strictly-interior (t0, t1) anchors split the integration.
        boundaries: set[float] = set()
        for n in discrete_names:
            epoch = epochs[n]
            if epoch is None:
                continue
            try:
                anchors = list(providers[n].refresh_times())
            except (AttributeError, TypeError):
                # Duck-type shape mismatch only; a genuine refresh_times() failure
                # propagates rather than silently dropping this provider's
                # segment boundaries.
                anchors = []
            for anchor in anchors:
                b = _delta_seconds(anchor, epoch)
                if t0 < b < t1:
                    boundaries.add(float(b))
        seg_ends = sorted(boundaries) + [t1]

        # Shared loader-array registry. CONST providers: materialized ONCE.
        # DISCRETE providers: seeded / refreshed by _refresh_discrete per segment.
        loader_arrays: dict[str, np.ndarray] = {}
        for n in const_names:
            loader_arrays[n] = np.asarray(_provider_sample_field(providers[n], t0), dtype=float)

        def _refresh_discrete(when_seconds: float) -> None:
            for n in discrete_names:
                epoch = epochs[n]
                if epoch is None:
                    # No epoch anchor → treat as const (materialize once at t0).
                    loader_arrays[n] = np.asarray(
                        _provider_sample_field(providers[n], t0), dtype=float
                    )
                else:
                    # A linear-interpolation loader returns the TWO bracketing
                    # records (size-2 leading time axis); it binds RAW to the
                    # consumer's 2-record loader field through this same path — the
                    # model derives its own interpolation weight from the fixed
                    # cadence (ERA5 t_interp_ref / dt_interp), so no timestamp
                    # injection is needed here.
                    abs_time = epoch + _dt.timedelta(seconds=float(when_seconds))
                    loader_arrays[n] = _provider_refresh_field(providers[n], abs_time)

        if seed_only:
            return _seed_first_segment(
                flat,
                parameters,
                initial_conditions,
                t0,
                loader_arrays,
                _refresh_discrete,
                seg_ends,
                static_cache,
                refreshable_inputs,
                const_array_boundaries,
            )

        return _run_cadence_segmented_solve(
            flat,
            parameters,
            initial_conditions,
            method,
            rtol,
            atol,
            t0,
            seg_ends,
            loader_arrays,
            _refresh_discrete,
            inspect,
            maxiters=maxiters,
            static_cache=static_cache,
            refreshable_inputs=refreshable_inputs,
            const_array_boundaries=const_array_boundaries,
            output_times=output_times,
        )

    except UnsupportedDimensionalityError:
        raise
    except CompilerRefusedRuleError:
        # See the note on the loader driver: a refusal is a BUILD failure.
        raise
    except Exception as e:
        return _failure_result(f"Simulation failed: {e}", retcode=_retcode_for_error(e))
