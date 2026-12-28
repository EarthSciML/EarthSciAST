# ===========================================================================
# inline_analyses — running a component's inline analyses (esm-spec §6.7).
#
# An analysis is a run (or a Cartesian family of runs, its sweep) of the
# component that carries it, and plots derived from the runs. Each run is an
# inline test with no assertions, sampled on the analysis time grid: it is
# built and integrated by the inline-test engine (`_engine_setup`, so its
# overrides, discretization imports and data sources are applied exactly as a
# test's are), and every plotted value is read from the run by the test
# runner's own readers (`_evaluate_assertion`, `_sample_field`).
#
# The integrator is EarthSciIntegrator (`EarthSciIntegratorAlg`, extension
# `EarthSciASTEarthSciIntegratorExt`); the runs of one analysis share its plans
# through `_RunPlans`.
#
# What a run produces is fixed by esm-spec §6.7 (rulings R1–R14 of the
# analyses execution-semantics RFC) and by the result contract the `esm` CLI
# writes as JSON; the result types below hold its fields in its order, and
# `write_analysis_json` writes them.
# ===========================================================================

# ---------------------------------------------------------------------------
# Result values
# ---------------------------------------------------------------------------

"""
    AnalysisRun

One run of an analysis, in sweep order (esm-spec §6.7, R9a). `index` is its
0-based grid index over the sweep dimensions (empty without a sweep),
`parameters` its swept values by sweep parameter (empty without a sweep),
`status` `"success"` or `"failed"`, and `error` why a failed run failed.
"""
struct AnalysisRun
    index::Vector{Int}
    parameters::OrderedDict{String, Float64}
    status::String
    error::Union{Nothing, String}
end

"""
    AnalysisSweepDimension

One sweep dimension: the parameter as written and its values, in authored
order or as the `range` generates them (esm-spec §6.7, R9b).
"""
struct AnalysisSweepDimension
    parameter::String
    values::Vector{Float64}
end

"""
    AnalysisSweep

The sweep of an analysis: its dimensions, in declaration order.
"""
struct AnalysisSweep
    dimensions::Vector{AnalysisSweepDimension}
end

"""
    AnalysisSeries

One series of a `line` or `scatter` plot: the declared series `name` and
`variable`, the sweep values it was drawn at (`parameters`), and its points.
A value a failed run would have supplied is `NaN` (JSON `null`).
"""
struct AnalysisSeries
    name::String
    variable::String
    parameters::OrderedDict{String, Float64}
    x::Vector{Float64}
    y::Vector{Float64}
end

"""
    AnalysisLinePlot

The data of a `line` or `scatter` plot (`type`): its `series`.
"""
struct AnalysisLinePlot
    id::String
    type::String
    error::Nothing
    series::Vector{AnalysisSeries}
end

"""
    AnalysisAxis

A heatmap axis: the swept parameter it names and its sweep values.
"""
struct AnalysisAxis
    variable::String
    values::Vector{Float64}
end

"""
    AnalysisPlotValue

The color channel of a heatmap as it was evaluated: the variable, and either
the time reduction (`"final"` when the plot names neither, esm-spec §6.7, R5)
or the time it was sampled at.
"""
struct AnalysisPlotValue
    variable::String
    reduce::Union{Nothing, String}
    at_time::Union{Nothing, Float64}
end

"""
    AnalysisHeatmap

The data of a `heatmap` plot: `z[j][i]` is the value at the `j`-th `y` value
and the `i`-th `x` value.
"""
struct AnalysisHeatmap
    id::String
    type::String
    error::Nothing
    x::AnalysisAxis
    y::AnalysisAxis
    value::AnalysisPlotValue
    z::Vector{Vector{Float64}}
end

"""
    AnalysisFieldSlice

One run's slice of a `field_slice` plot: the run's sweep values, the cell
centers of the plotted dimension (`x`) and the field along it (`y`).
"""
struct AnalysisFieldSlice
    parameters::OrderedDict{String, Float64}
    x::Vector{Float64}
    y::Vector{Float64}
end

"""
    AnalysisFieldSlicePlot

The data of a `field_slice` plot: its time, its pinned coordinates snapped to
cell centers (esm-spec §6.7, R12), and one slice per run.
"""
struct AnalysisFieldSlicePlot
    id::String
    type::String
    error::Nothing
    at_time::Float64
    pinned_coords::OrderedDict{String, Float64}
    slices::Vector{AnalysisFieldSlice}
end

"""
    AnalysisFieldSnapshot

One run's snapshot of a `field_snapshot` plot: the run's sweep values, the cell
centers of the two plotted dimensions, and `z[j][i]` at the `j`-th `y` and the
`i`-th `x` center.
"""
struct AnalysisFieldSnapshot
    parameters::OrderedDict{String, Float64}
    x::Vector{Float64}
    y::Vector{Float64}
    z::Vector{Vector{Float64}}
end

"""
    AnalysisFieldSnapshotPlot

The data of a `field_snapshot` plot: as [`AnalysisFieldSlicePlot`](@ref), with
one snapshot per run.
"""
struct AnalysisFieldSnapshotPlot
    id::String
    type::String
    error::Nothing
    at_time::Float64
    pinned_coords::OrderedDict{String, Float64}
    snapshots::Vector{AnalysisFieldSnapshot}
end

"""
    AnalysisPlotError

A plot that has no data, and why: its variable does not resolve, or esm-spec
§6.7 refuses it (a heatmap without a matching sweep, R7/R8; a pinned
coordinate outside its dimension, R12; a time outside the time span, R4).
"""
struct AnalysisPlotError
    id::String
    type::String
    error::String
end

"""
    AnalysisResult

The result of one inline analysis (esm-spec §6.7), returned by
[`run_inline_analyses`](@ref):

- `component`, `analysis` — the component's name and the analysis `id`;
- `times` — the time grid, 101 uniform points over `time_span` (R1);
- `sweep` — an [`AnalysisSweep`](@ref), or `nothing` without a sweep;
- `runs` — one [`AnalysisRun`](@ref) per sweep point (R9a), one without a sweep;
- `failures` — the 0-based positions in `runs` of the runs that failed (R14);
- `plots` — one entry per plot, in authored order: an
  [`AnalysisLinePlot`](@ref), [`AnalysisHeatmap`](@ref),
  [`AnalysisFieldSlicePlot`](@ref), [`AnalysisFieldSnapshotPlot`](@ref), or an
  [`AnalysisPlotError`](@ref) for a plot with no data;
- `error` — `nothing`, or why the whole analysis has no result (its run could
  not be built or planned, a key does not resolve, or its one run failed); the
  other fields are then empty.

Indices (`AnalysisRun.index`, `failures`) are 0-based, as in the JSON
[`write_analysis_json`](@ref) writes. A number a failed run would have supplied
is `NaN`, which that JSON writes as `null`.
"""
struct AnalysisResult
    component::String
    analysis::String
    times::Vector{Float64}
    sweep::Union{Nothing, AnalysisSweep}
    runs::Vector{AnalysisRun}
    failures::Vector{Int}
    plots::Vector{Any}
    error::Union{Nothing, String}
end

_analysis_error(component, id, msg) =
    AnalysisResult(component, id, Float64[], nothing, AnalysisRun[], Int[], Any[], String(msg))

# ---------------------------------------------------------------------------
# JSON
# ---------------------------------------------------------------------------

const _AnalysisRecord = Union{
    AnalysisRun, AnalysisSweepDimension, AnalysisSweep, AnalysisSeries, AnalysisLinePlot,
    AnalysisAxis, AnalysisPlotValue, AnalysisHeatmap, AnalysisFieldSlice, AnalysisFieldSlicePlot,
    AnalysisFieldSnapshot, AnalysisFieldSnapshotPlot, AnalysisPlotError,
}

# The JSON form of a result value: an object per record, its fields in
# declaration order; a number that is not finite (a hole) as `null`.
_analysis_json(x::Union{Nothing, Bool, Integer, AbstractString}) = x
_analysis_json(x::AbstractFloat) = isfinite(x) ? Float64(x) : nothing
_analysis_json(x::AbstractVector) = Any[_analysis_json(v) for v in x]
_analysis_json(x::AbstractDict) = OrderedDict{String, Any}(String(k) => _analysis_json(v) for (k, v) in x)
_analysis_json(x::_AnalysisRecord) =
    OrderedDict{String, Any}(String(f) => _analysis_json(getfield(x, f)) for f in fieldnames(typeof(x)))
function _analysis_json(r::AnalysisResult)
    r.error === nothing || return OrderedDict{String, Any}(
        "component" => r.component, "analysis" => r.analysis, "error" => r.error
    )
    return OrderedDict{String, Any}(
        String(f) => _analysis_json(getfield(r, f)) for f in fieldnames(AnalysisResult) if f !== :error
    )
end

"""
    write_analysis_json(io::IO, results)
    write_analysis_json(path::AbstractString, results)

Write the results of [`run_inline_analyses`](@ref) as the JSON array the `esm`
CLI writes (esm-spec §6.7): one object per analysis, with the fields of
[`AnalysisResult`](@ref) in that order, and `{"component", "analysis",
"error"}` for an analysis that errors as a whole. A number a failed run would
have supplied is `null`.
"""
write_analysis_json(io::IO, results::AbstractVector) =
    (JSON3.write(io, Any[_analysis_json(r) for r in results]); nothing)
write_analysis_json(path::AbstractString, results::AbstractVector) =
    open(io -> write_analysis_json(io, results), path, "w")

# ---------------------------------------------------------------------------
# The analysis as authored
# ---------------------------------------------------------------------------

# An analysis's run configuration, read from the document (`Model.analyses`
# is kept as written). `sweep` holds each dimension's parameter and values.
struct _Analysis
    id::String
    time_span::TimeSpan
    parameters::Dict{String, Any}
    initial_state::Dict{String, Any}
    sweep::Vector{AnalysisSweepDimension}
    plots::Vector{Any}
    imports::Vector{Any}
end

_analysis_number(x, what) = x isa Real && !(x isa Bool) ? Float64(x) :
    throw(InlineTestError("$what must be a number, got $(repr(x))"))

function _read_analysis(raw)
    a = _to_native_json(raw)
    a isa AbstractDict || throw(InlineTestError("an analysis must be an object"))
    span = get(a, "time_span", nothing)
    span isa AbstractDict || throw(InlineTestError("analysis has no time_span"))
    ts = TimeSpan(
        _analysis_number(get(span, "start", nothing), "time_span.start"),
        _analysis_number(get(span, "end", nothing), "time_span.end")
    )
    ts.stop > ts.start || throw(InlineTestError("time_span.end must be after time_span.start"))
    parameters = Dict{String, Any}(String(k) => v for (k, v) in something(get(a, "parameters", nothing), Dict()))
    initial_state = Dict{String, Any}()
    ic = get(a, "initial_state", nothing)
    if ic isa AbstractDict
        kind = get(ic, "type", nothing)
        values = kind isa AbstractString && haskey(ic, "values") ? ic["values"] : ic
        kind == "expression" && throw(
            InlineTestError("an `initial_state` of type \"expression\" is not supported by this runner; declare the field with an `ic` equation (esm-spec §11.4)")
        )
        for (k, v) in values
            initial_state[String(k)] = v
        end
    end
    sweep = AnalysisSweepDimension[]
    ps = get(a, "parameter_sweep", nothing)
    if ps isa AbstractDict
        for d in get(ps, "dimensions", Any[])
            push!(sweep, AnalysisSweepDimension(String(d["parameter"]), _sweep_values(d)))
        end
    end
    imports = Any[]
    for key in ("expression_template_imports", "operator_imports")
        append!(imports, something(get(a, key, nothing), Any[]))
    end
    return _Analysis(
        String(get(a, "id", "")), ts, parameters, initial_state, sweep,
        Any[p for p in something(get(a, "plots", nothing), Any[])], imports
    )
end

# A sweep dimension's values (esm-spec §6.7, R9b): `values` in authored order,
# or `range` with both endpoints, `v_i = start + i·(stop − start)/(count − 1)`
# (linear) or `exp(log(start) + i·(log(stop) − log(start))/(count − 1))` (log).
function _sweep_values(d::AbstractDict)
    haskey(d, "values") && return Float64[_analysis_number(v, "a sweep value") for v in d["values"]]
    r = get(d, "range", nothing)
    r isa AbstractDict || throw(InlineTestError("sweep dimension $(get(d, "parameter", "")) has neither values nor range"))
    start = _analysis_number(get(r, "start", nothing), "range.start")
    stop = _analysis_number(get(r, "stop", nothing), "range.stop")
    count = get(r, "count", nothing)
    (count isa Integer && count >= 2) || throw(InlineTestError("range.count must be an integer of at least 2"))
    n = count - 1
    scale = get(r, "scale", "linear")
    scale == "linear" && return Float64[start + i * (stop - start) / n for i in 0:n]
    scale == "log" || throw(InlineTestError("range.scale must be \"linear\" or \"log\", got $(repr(scale))"))
    (start > 0 && stop > 0) || throw(InlineTestError("a log range needs a positive start and stop"))
    lo, hi = log(start), log(stop)
    return Float64[exp(lo + i * (hi - lo) / n) for i in 0:n]
end

# The analysis time grid (esm-spec §6.7, R1): 101 uniform points over the
# time span, `start + i·(end − start)/100`, the last one `end` itself.
_analysis_times(ts::TimeSpan) = Float64[i == 100 ? ts.stop : ts.start + i * (ts.stop - ts.start) / 100 for i in 0:100]

# The sweep's grid indices in run order (esm-spec §6.7, R9a): row-major over
# the dimensions, the last fastest; 0-based. One empty index without a sweep.
function _sweep_points(sweep::Vector{AnalysisSweepDimension})
    sizes = Int[length(d.values) for d in sweep]
    points = Vector{Int}[]
    for n in 0:(prod(sizes; init = 1) - 1)
        idx = zeros(Int, length(sizes))
        for k in length(sizes):-1:1
            idx[k] = n % sizes[k]
            n ÷= sizes[k]
        end
        push!(points, idx)
    end
    return points
end

# ---------------------------------------------------------------------------
# Reductions over the time grid (esm-spec §6.7, R2–R4)
# ---------------------------------------------------------------------------

# The trapezoid integral of `u` over `times`.
function _trapezoid(times::AbstractVector{Float64}, u::AbstractVector{Float64})
    s = 0.0
    for i in 1:(length(times) - 1)
        s += (times[i + 1] - times[i]) * (u[i] + u[i + 1]) / 2
    end
    return s
end

function _reduce_trajectory(kind::AbstractString, times, u)
    kind == "final" && return u[end]
    kind == "max" && return maximum(u)
    kind == "min" && return minimum(u)
    kind == "integral" && return _trapezoid(times, u)
    kind == "mean" && return _trapezoid(times, u) / (times[end] - times[1])
    throw(InlineTestError("unknown reduce \"$kind\" (expected max, min, mean, integral or final)"))
end

# The bracketing grid samples of time `t` and the weight of the later one:
# `u(t) = (1 − w)·u[i] + w·u[i + 1]` (R4). A time outside the grid is an error.
function _time_bracket(times::AbstractVector{Float64}, t::Real, what)
    (times[1] <= t <= times[end]) ||
        throw(InlineTestError("$what $t lies outside the time span [$(times[1]), $(times[end])]"))
    i = searchsortedlast(times, t)
    i == length(times) && return i, i, 0.0
    return i, i + 1, (t - times[i]) / (times[i + 1] - times[i])
end

_lerp(a, b, w) = w == 0 ? a : a + w * (b - a)

# ---------------------------------------------------------------------------
# Runs
# ---------------------------------------------------------------------------

# Plans shared by the runs of one analysis (esm-spec §6.7, ruling 6 of its
# design: runs whose plan inputs agree share one plan). The integrator keeps
# its plans in `entries` and registers in `cleanup` what removes them.
struct _RunPlans
    entries::Dict{Any, Any}
    cleanup::Vector{Any}
    loaded::Base.RefValue{Any}
end
_RunPlans() = _RunPlans(Dict{Any, Any}(), Any[], Ref{Any}(nothing))

function _close!(plans::_RunPlans)
    for f in Iterators.reverse(plans.cleanup)
        try
            f()
        catch err
            err isa InterruptException && rethrow()
        end
    end
    empty!(plans.cleanup)
    empty!(plans.entries)
    plans.loaded[] = nothing
    return nothing
end

struct _AnalysisPlotContext
    engine::SimulateTestEngine
    analysis::_Analysis
    times::Vector{Float64}
    parameter_names::NameTable
    renames::Dict{String, String}
    swept::Vector{String}
end

function _run_analysis(e::SimulateTestEngine, a::_Analysis, plans::_RunPlans)
    times = _analysis_times(a.time_span)
    prep = if isempty(a.sweep)
        nothing
    elseif isempty(a.imports)
        e.prep
    else
        test = InlineTest(a.id, a.time_span, Assertion[]; expression_template_imports = a.imports)
        target = _resolve_test_target(e.file, e.input, e.mname, test, e.resolved_base)
        target isa _EngineFailure && throw(InlineTestError(target.message))
        _prepare_tests_document(target)
    end
    prep isa _EngineFailure && throw(InlineTestError(prep.message))
    names = NameTable(prep === nothing ? () : keys(prep.flat.parameters))
    renames = prep === nothing ? Dict{String, String}() : Dict{String, String}(prep.flat.metadata.merged_variable_renames)
    lookup(k) = _component_override_key(names, renames, e.mname, k)
    swept = String[]
    for d in a.sweep
        hit = lookup(d.parameter)
        hit.how === :ambiguous && throw(InlineTestError(_override_ambiguous_message("sweep", d.parameter, hit.candidates)))
        hit.name === nothing && throw(InlineTestError("sweep dimension '$(d.parameter)' names no parameter"))
        hit.name in swept && throw(InlineTestError("two sweep dimensions name the parameter $(hit.name)"))
        isempty(d.values) && throw(InlineTestError("sweep dimension '$(d.parameter)' has no values"))
        push!(swept, hit.name)
    end
    ctx = _AnalysisPlotContext(e, a, times, names, renames, swept)
    baseline = Dict{String, Any}(k => v for (k, v) in a.parameters if !(lookup(k).name in swept))
    runs = AnalysisRun[]
    plots = Any[]
    for (r, idx) in enumerate(_sweep_points(a.sweep))
        overrides = copy(baseline)
        point = OrderedDict{String, Float64}()
        for (k, d) in enumerate(a.sweep)
            point[d.parameter] = overrides[swept[k]] = d.values[idx[k] + 1]
        end
        t = InlineTest(
            a.id, a.time_span, Assertion[];
            initial_conditions = a.initial_state, parameter_overrides = overrides,
            expression_template_imports = a.imports
        )
        h = _engine_setup(e, t; times, analysis = true, plans)
        failure = _sample_failure(h.sim)
        failure !== nothing && isempty(a.sweep) && throw(InlineTestError(failure.message))
        run = AnalysisRun(
            idx, point, failure === nothing ? "success" : "failed",
            failure === nothing ? nothing : failure.message
        )
        push!(runs, run)
        if r == 1
            append!(plots, (_setup_plot(ctx, h, p) for p in a.plots))
        end
        cache = Dict{String, Vector{Float64}}()
        for (j, plot) in enumerate(plots)
            plot isa AnalysisPlotError && continue
            try
                plot.add(run, failure === nothing ? h : nothing, cache)
            catch err
                _is_resource_error(err) && rethrow()
                plots[j] = AnalysisPlotError(plot.id, plot.type, sprint(showerror, err))
            end
        end
    end
    return times, runs, Any[p isa AnalysisPlotError ? p : p.finish() for p in plots]
end

function _analysis_value(ctx::_AnalysisPlotContext, h, variable::AbstractString, t::Float64)
    h === nothing && return NaN
    owner, local_name = _asserted_instance(
        h.eval_file, h.problem, _resolve_asserted_name(h.eval_file, ctx.engine.mname, variable)...
    )
    qualified = string(owner, ".", local_name)
    name = get(h.merged_renames, qualified, qualified)
    if haskey(h.insp.params, name)
        if h.sim.parameters_changed && t > first(h.sim.t)
            throw(InlineTestError("cannot read parameter '$variable' after a scheduled map changed run parameters"))
        end
        return h.insp.params[name]
    end
    return _engine_actual(ctx.engine, h, Assertion(String(variable), t, 0.0))
end

function _trajectory(ctx::_AnalysisPlotContext, h, cache, variable::AbstractString)
    return get!(cache, String(variable)) do
        Float64[_analysis_value(ctx, h, variable, t) for t in ctx.times]
    end
end

# The field of `variable` at time `t`, interpolated between its bracketing
# grid samples, as `(values, cells)`.
function _field_at(ctx::_AnalysisPlotContext, h, variable::AbstractString, t::Float64)
    e = ctx.engine
    i, j, w = _time_bracket(ctx.times, t, "at_time")
    owner, loc = _asserted_instance(
        h.eval_file, h.problem, _resolve_asserted_name(h.eval_file, e.mname, String(variable))...
    )
    sample(ti) = _with_compiler_plan(_problem_plan(h.problem)) do
        _sample_field(
            h.sim, _grid_sample(h.sim, ctx.times[ti]), h.problem, h.insp, h.eval_file, e.mname,
            owner, loc, h.var_map, variable; ctx = h.ctx, forcing_time = h.forcing_time
        )
    end
    lo, cells = sample(i)
    w == 0 && return lo, cells
    hi, _ = sample(j)
    return Float64[_lerp(a, b, w) for (a, b) in zip(lo, hi)], cells
end

# The saved sample of `sim` at grid time `t`.
function _grid_sample(sim, t::Float64)
    ti = argmin(abs.(sim.t .- t))
    abs(sim.t[ti] - t) <= _SAVED_TIME_RTOL * max(1.0, abs(t)) ||
        throw(InlineTestError("no saved state at t=$t (nearest $(sim.t[ti]))"))
    return ti
end

# ---------------------------------------------------------------------------
# Plots
# ---------------------------------------------------------------------------

function _setup_plot(ctx::_AnalysisPlotContext, h, plot)
    p = _to_native_json(plot)
    id = String(get(p, "id", ""))
    type = String(get(p, "type", ""))
    try
        add, finish = if type in ("line", "scatter")
            _line_plot(ctx, p, id, type)
        elseif type == "heatmap"
            _heatmap(ctx, p, id)
        elseif type in ("field_slice", "field_snapshot")
            _field_plot(ctx, h, p, id, type)
        else
            throw(InlineTestError("unknown plot type \"$type\""))
        end
        return (; id, type, add, finish)
    catch err
        _is_resource_error(err) && rethrow()
        return AnalysisPlotError(id, type, sprint(showerror, err))
    end
end

_axis_variable(axis, what) = axis isa AbstractDict && get(axis, "variable", nothing) isa AbstractString ?
    String(axis["variable"]) : throw(InlineTestError("plot $what names no variable"))

function _swept_dimension(ctx::_AnalysisPlotContext, variable::AbstractString)
    isempty(ctx.swept) && return nothing
    hit = _component_override_key(ctx.parameter_names, ctx.renames, ctx.engine.mname, variable)
    return findfirst(==(hit.name), ctx.swept)
end

# A line or scatter plot's declared series (esm-spec §6.7.4): `series`, else
# the `y` array, else `y`; a `y` entry is named by its label, else its variable.
function _declared_series(p)
    series = get(p, "series", nothing)
    if series isa AbstractVector && !isempty(series)
        return Tuple{String, String}[(String(s["name"]), String(s["variable"])) for s in series]
    end
    ys = get(p, "y", nothing)
    ys = ys isa AbstractVector ? ys : Any[ys]
    return Tuple{String, String}[
        (String(something(get(y, "label", nothing), _axis_variable(y, "y"))), _axis_variable(y, "y")) for y in ys
    ]
end

function _line_plot(ctx::_AnalysisPlotContext, p, id, type)
    xvar = _axis_variable(get(p, "x", nothing), "x")
    declared = _declared_series(p)
    a = ctx.analysis
    k = _swept_dimension(ctx, xvar)
    if k !== nothing
        # Use the remaining dimensions' mixed-radix index to find the
        # output series for each run, and read only the final sample.
        others = [j for j in eachindex(a.sweep) if j != k]
        dims = a.sweep[others]
        combos = _sweep_points(dims)
        ncombos = length(combos)
        out = AnalysisSeries[]
        for (name, var) in declared, combo in combos
            params = OrderedDict{String, Float64}(
                d.parameter => d.values[c + 1] for (d, c) in zip(dims, combo)
            )
            xs = a.sweep[k].values
            push!(out, AnalysisSeries(name, var, params, copy(xs), fill(NaN, length(xs))))
        end
        function add_swept(run, h, cache)
            combo = 0
            for j in others
                combo = combo * length(a.sweep[j].values) + run.index[j]
            end
            for (j, (_, var)) in enumerate(declared)
                series = out[(j - 1) * ncombos + combo + 1]
                series.y[run.index[k] + 1] = _analysis_value(ctx, h, var, last(ctx.times))
            end
            return
        end
        return add_swept, () -> AnalysisLinePlot(id, type, nothing, out)
    end
    data = [AnalysisSeries[] for _ in declared]
    time_axis = xvar == _indep_var(ctx.engine.file)
    function add_series(run, h, cache)
        xs = h !== nothing && time_axis ? ctx.times : _trajectory(ctx, h, cache, xvar)
        for ((name, var), out) in zip(declared, data)
            ys = _trajectory(ctx, h, cache, var)
            push!(out, AnalysisSeries(name, var, copy(run.parameters), copy(xs), copy(ys)))
        end
        return
    end
    return add_series, () -> AnalysisLinePlot(id, type, nothing, reduce(vcat, data; init = AnalysisSeries[]))
end

function _heatmap(ctx::_AnalysisPlotContext, p, id)
    a = ctx.analysis
    xvar = _axis_variable(get(p, "x", nothing), "x")
    yvar = _axis_variable(get(p, "y", nothing), "y")
    isempty(a.sweep) && throw(InlineTestError("a heatmap needs a parameter sweep (esm-spec §6.7.4)"))
    i = _swept_dimension(ctx, xvar)
    j = _swept_dimension(ctx, yvar)
    (i === nothing || j === nothing) && throw(
        InlineTestError("a heatmap's x and y must name swept parameters; $(i === nothing ? xvar : yvar) is not swept")
    )
    (i != j && length(a.sweep) == 2) || throw(
        InlineTestError("a heatmap needs a sweep over exactly its two axes, $xvar and $yvar")
    )
    value = get(p, "value", nothing)
    value isa AbstractDict || throw(InlineTestError("a heatmap needs a value"))
    var = _axis_variable(value, "value")
    at = get(value, "at_time", nothing)
    times = ctx.times
    bracket = if at !== nothing
        at = _analysis_number(at, "value.at_time")
        _time_bracket(times, at, "value.at_time")
    else
        nothing
    end
    spec = AnalysisPlotValue(var, at === nothing ? String(something(get(value, "reduce", nothing), "final")) : nothing, at)
    spec.reduce === nothing || spec.reduce in ("max", "min", "mean", "integral", "final") ||
        throw(InlineTestError("unknown reduce \"$(spec.reduce)\" (expected max, min, mean, integral or final)"))
    z = [fill(NaN, length(a.sweep[i].values)) for _ in a.sweep[j].values]
    function add_heatmap(run, h, cache)
        h === nothing && return
        z[run.index[j] + 1][run.index[i] + 1] = if spec.reduce == "final"
            _analysis_value(ctx, h, var, last(times))
        elseif bracket === nothing
            _reduce_trajectory(spec.reduce, times, _trajectory(ctx, h, cache, var))
        else
            lo, hi, w = bracket
            first_value = _analysis_value(ctx, h, var, times[lo])
            w == 0 ? first_value : _lerp(first_value, _analysis_value(ctx, h, var, times[hi]), w)
        end
        return
    end
    return add_heatmap, () -> AnalysisHeatmap(
            id, "heatmap", nothing, AnalysisAxis(xvar, copy(a.sweep[i].values)),
            AnalysisAxis(yvar, copy(a.sweep[j].values)), spec, z
        )
end

# Effective shape, including axes inferred by the observed evaluator's build.
function _field_shape(h::_SimulateHandle, mname::AbstractString, variable::AbstractString)
    owner, loc = _asserted_instance(
        h.eval_file, h.problem, _resolve_asserted_name(h.eval_file, mname, variable)...
    )
    comp = _component_at(h.eval_file, owner)
    v = comp isa Model ? get(comp.variables, loc, nothing) : nothing
    shape = v === nothing ? String[] : _observed_shape(comp, v, h.ctx, owner, loc)
    isempty(shape) && throw(InlineTestError("'$variable' is not a variable with a spatial shape"))
    return shape
end

# The cell centers of dimension `dim` (esm-spec §6.7.4) and the half-widths of
# its two end cells: the `values` of the `coordinates` entry (esm-spec §2.1)
# named after the dimension, else the 1-based cell positions. An end cell's
# half-width is half the gap to its neighbour, or 0.5 for a single cell.
function _cell_centers(file::EsmFile, dim::AbstractString)
    iset = file.index_sets === nothing ? nothing : get(file.index_sets, dim, nothing)
    (iset !== nothing && iset.kind == "interval" && iset.size isa Integer) ||
        throw(InlineTestError("dimension '$dim' is not an interval index set with a size"))
    n = Int(iset.size)
    entry = get(something(file.coordinates, Dict{String, Any}()), String(dim), nothing)
    declared = entry isa AbstractDict ? get(entry, "values", nothing) : nothing
    declared === nothing && return Float64.(1:n), (0.5, 0.5)
    values = Float64[_analysis_number(v, "a coordinate value") for v in declared]
    length(values) == n ||
        throw(InlineTestError("coordinates $dim has $(length(values)) values for $n cells"))
    n == 1 && return values, (0.5, 0.5)
    return values, (abs(values[2] - values[1]) / 2, abs(values[n] - values[n - 1]) / 2)
end

# The cell whose center is nearest coordinate `c` (exact ties toward the lower
# index), and that center (R12). A coordinate outside the extent of the cells
# is an error.
function _snap((centers, half), c::Float64, dim)
    first_c, last_c = centers[1], centers[end]
    lo, hi = first_c <= last_c ? (first_c - half[1], last_c + half[2]) :
        (last_c - half[2], first_c + half[1])
    lo <= c <= hi || throw(InlineTestError("pinned coordinate $c of '$dim' is outside the extent [$lo, $hi]"))
    best = 1
    for i in 2:length(centers)
        abs(centers[i] - c) < abs(centers[best] - c) && (best = i)
    end
    return best, centers[best]
end

function _field_plot(ctx::_AnalysisPlotContext, h, p, id, type)
    snapshot = type == "field_snapshot"
    at = get(p, "at_time", nothing)
    at === nothing && throw(InlineTestError("a $type plot needs at_time"))
    at = _analysis_number(at, "at_time")
    _time_bracket(ctx.times, at, "at_time")
    xdim = _axis_variable(get(p, "x", nothing), "x")
    var, plotted = if snapshot
        _axis_variable(get(p, "value", nothing), "value"), [xdim, _axis_variable(get(p, "y", nothing), "y")]
    else
        _axis_variable(get(p, "y", nothing), "y"), [xdim]
    end
    shape = _field_shape(h, ctx.engine.mname, var)
    for d in plotted
        d in shape || throw(InlineTestError("'$d' is not a dimension of '$var' ($(join(shape, ", ")))"))
    end
    allunique(plotted) || throw(InlineTestError("a field_snapshot needs two different dimensions"))
    pins = Dict{String, Float64}(
        String(k) => _analysis_number(v, "pinned_coords.$k") for (k, v) in something(get(p, "pinned_coords", nothing), Dict())
    )
    for k in keys(pins)
        (k in shape && !(k in plotted)) ||
            throw(InlineTestError("pinned_coords names '$k', which is not an unplotted dimension of '$var'"))
    end
    pinned = OrderedDict{String, Float64}()
    cell = zeros(Int, length(shape))
    for (n, d) in enumerate(shape)
        d in plotted && continue
        haskey(pins, d) || throw(InlineTestError("dimension '$d' of '$var' must be pinned in pinned_coords"))
        cell[n], pinned[d] = _snap(_cell_centers(h.eval_file, d), pins[d], d)
    end
    plotted_axes = [findfirst(==(d), shape) for d in plotted]
    centers = [first(_cell_centers(h.eval_file, d)) for d in plotted]
    function grid(handle)
        out = fill(NaN, Tuple(length.(centers)))
        handle === nothing && return out
        values, cells = _field_at(ctx, handle, var, at)
        at_cell = Dict(zip(cells, values))
        for I in CartesianIndices(out)
            for (m, ax) in enumerate(plotted_axes)
                cell[ax] = I[m]
            end
            out[I] = get(at_cell, cell, NaN)
        end
        return out
    end
    if snapshot
        snaps = AnalysisFieldSnapshot[]
        add = function (run, handle, cache)
            g = grid(handle)
            return push!(snaps, AnalysisFieldSnapshot(copy(run.parameters), centers[1], centers[2], [g[:, j] for j in axes(g, 2)]))
        end
        return add, () -> AnalysisFieldSnapshotPlot(id, type, nothing, at, pinned, snaps)
    end
    slices = AnalysisFieldSlice[]
    add = (run, handle, cache) -> push!(slices, AnalysisFieldSlice(copy(run.parameters), centers[1], grid(handle)))
    return add, () -> AnalysisFieldSlicePlot(id, type, nothing, at, pinned, slices)
end

# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------

# The document's components that carry analyses, models first and then
# reaction systems, each in the document's own key order.
function _analysis_components(file::EsmFile, model_name)
    out = Tuple{String, Any}[]
    for container in (file.models, file.reaction_systems)
        container === nothing && continue
        for (name, component) in container
            model_name !== nothing && String(name) != String(model_name) && continue
            isempty(component.analyses) || push!(out, (String(name), component))
        end
    end
    return out
end

"""
    run_inline_analyses(inputs; model_name=nothing, analysis=nothing,
                        alg=EarthSciIntegratorAlg(), reltol=nothing,
                        abstol=nothing, base_dir=nothing, compiler=:native)
        -> Vector{AnalysisResult}

Run the inline analyses (esm-spec §6.7) of the selected components of `inputs`
on EarthSciIntegrator, and return one [`AnalysisResult`](@ref) per analysis:
components in document order (models, then reaction systems), analyses in
array order. [`write_analysis_json`](@ref) writes them as the `esm` CLI does.
EarthSciIntegrator must be loaded (`using EarthSciIntegrator`); it is the only
integrator analyses run on.

`inputs` is a path to a `.esm` file, a loaded [`EsmFile`](@ref), a directory
(walked recursively for `*.esm`), or an iterable of those. `model_name` selects
one component and `analysis` one analysis `id`.

Each analysis run is planned and integrated as an inline test with the
analysis's `parameters`, `initial_state` (keyed and resolved as a test's
overrides, esm-spec §6.6.2) and `operator_imports`, as
[`EarthSciIntegratorAlg`](@ref) describes: the document's `solver.external` run
configuration if it names one, else the planner's automatic one, at `reltol` /
`abstol` when given, else the document's `solver` tolerances, else the
planner's own (esm-spec §2.2.2). Its
trajectories are sampled on 101 uniform times over `time_span`, both ends
included; observed variables are evaluated from the integrator's states. A
model with no states is run the same way. Runs whose plan inputs agree share
one plan; a parameter the plan does not read from its parameter vector is
written into a temporary copy of the document, so a sweep over it plans each
point.

Under a `parameter_sweep` the runs are its Cartesian points, the last
dimension varying fastest, and a swept value overrides the same parameter in
`parameters`. A run that fails under a sweep leaves a hole (`NaN`) and is listed
in `failures`; without a sweep it is an error for the analysis, as is a run
that cannot be built or planned and a key that does not resolve. One
analysis's error does not stop the others.

Plots:
- `line` / `scatter` against `t` or a model variable: one series per declared
  series and run. Against a swept parameter: one series per declared series and
  combination of the other dimensions, each point a sweep value and the
  series variable at `time_span.end`.
- `heatmap`: needs a sweep over exactly its `x` and `y`; `value` is reduced per
  run (`max`, `min`, `final` over the samples, `mean` and `integral` by the
  trapezoid rule, `final` by default) or interpolated linearly at `at_time`.
- `field_slice` / `field_snapshot`: the field at `at_time`, interpolated
  linearly between samples, along the plotted dimensions, at cell centers.
  A dimension's cell centers are the `values` of the `coordinates` entry
  (esm-spec §2.1) named after it, else its 1-based cell positions.
  `pinned_coords` are snapped to the nearest center, ties toward the lower
  index; one outside the extent of the cells is an error.
A plot that cannot be drawn is an [`AnalysisPlotError`](@ref); the other plots
still run.
"""
function run_inline_analyses(
        inputs; model_name::Union{Nothing, AbstractString} = nothing,
        analysis::Union{Nothing, AbstractString} = nothing,
        alg = EarthSciIntegratorAlg(),
        reltol::Union{Nothing, Real} = nothing, abstol::Union{Nothing, Real} = nothing,
        base_dir::Union{Nothing, AbstractString} = nothing, compiler::Symbol = :native
    )
    alg isa EarthSciIntegratorAlg || throw(
        ArgumentError("run_inline_analyses runs on EarthSciIntegrator only: pass alg = EarthSciIntegratorAlg()")
    )
    Base.get_extension(@__MODULE__, :EarthSciASTEarthSciIntegratorExt) === nothing && throw(
        SimulateError(
            "run_inline_analyses needs the EarthSciIntegrator extension; add " *
                "`using EarthSciIntegrator` so EarthSciASTEarthSciIntegratorExt is active",
            ERROR_CODES.EXTENSION_UNAVAILABLE
        )
    )
    results = AnalysisResult[]
    for document in _expand_inputs(inputs)
        file = document isa AbstractString ? load_path(String(document)) : document
        components = _analysis_components(file, model_name)
        isempty(components) && continue
        resolved_base = base_dir !== nothing ? String(base_dir) :
            (document isa AbstractString ? dirname(abspath(String(document))) : pwd())
        # esm-spec §2.2.2: the keyword, else the document's `solver` block,
        # else (`nothing`) the planner's own tolerances.
        run_reltol, run_abstol = _analysis_tolerance(reltol, file.solver, :reltol),
            _analysis_tolerance(abstol, file.solver, :abstol)
        prep = _prepare_tests_document(file)
        provider_cache = Base.get_extension(@__MODULE__, :EarthSciASTEarthSciIOExt) === nothing ||
            file.data_sources === nothing ? nothing : mktempdir()
        try
            for (mname, component) in components
                engine = SimulateTestEngine(
                    file, document, mname, resolved_base, alg, run_reltol, run_abstol,
                    Dict{String, Any}(), Dict{String, Any}(), compiler, prep, provider_cache,
                    nothing
                )
                for raw in component.analyses
                    id = String(get(_to_native_json(raw), "id", ""))
                    analysis === nothing || id == analysis || continue
                    push!(results, _analysis_result(engine, mname, id, raw))
                end
            end
        finally
            provider_cache === nothing || rm(provider_cache; recursive = true, force = true)
        end
    end
    return results
end

function _analysis_tolerance(given, solver, field::Symbol)
    given !== nothing && return Float64(given)
    doc = solver === nothing ? nothing : getfield(solver, field)
    return doc === nothing ? nothing : Float64(doc)
end

function _analysis_result(engine::SimulateTestEngine, mname, id, raw)
    plans = _RunPlans()
    try
        a = _read_analysis(raw)
        times, runs, plots = _run_analysis(engine, a, plans)
        sweep = isempty(a.sweep) ? nothing : AnalysisSweep(copy(a.sweep))
        failures = Int[r - 1 for (r, run) in enumerate(runs) if run.status == "failed"]
        return AnalysisResult(mname, id, times, sweep, runs, failures, plots, nothing)
    catch err
        _is_resource_error(err) && rethrow()
        return _analysis_error(mname, id, sprint(showerror, err))
    finally
        _close!(plans)
    end
end
