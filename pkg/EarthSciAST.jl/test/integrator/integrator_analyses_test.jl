# run_inline_analyses (esm-spec §6.7) on EarthSciIntegrator: sweeps, the time
# grid and its reductions, plot data for all five plot types, holes, and
# re-planning. Every model is exponential decay, x' = -k x, whose samples,
# trapezoid integrals and interpolants have closed forms.
#
# Every fixture is generated here and written to a temporary directory, since
# EarthSciIntegrator reads the model from a file.

using Test
using EarthSciAST
import JSON3
import EarthSciIntegrator

const _AN_TOL = (reltol = 1.0e-10, abstol = 1.0e-12)

_an_var(type, default; units = "1") =
    Dict{String, Any}("type" => type, "units" => units, "default" => default)
_an_D(x) = Dict{String, Any}("op" => "D", "args" => Any[x], "wrt" => "t")
_an_op(op, args...) = Dict{String, Any}("op" => op, "args" => Any[args...])
_an_span(stop) = Dict{String, Any}("start" => 0.0, "end" => stop)

# x' = -k x with x(0) = 1, and the observed y = c x.
function _an_decay_doc(analyses; rate = "k")
    return Dict{String, Any}(
        "esm" => EarthSciAST.SCHEMA_VERSION,
        "metadata" => Dict{String, Any}("name" => "analyses_decay"),
        "models" => Dict{String, Any}(
            "Decay" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "x" => _an_var("unknown", 1.0),
                    "k" => _an_var("parameter", 1.0; units = "1/s"),
                    "c" => _an_var("parameter", 2.0),
                    "y" => Dict{String, Any}("type" => "unknown", "units" => "1"),
                ),
                "equations" => Any[
                    Dict{String, Any}("lhs" => _an_D("x"), "rhs" => _an_op("-", _an_op("*", rate, "x"))),
                    Dict{String, Any}("lhs" => "y", "rhs" => _an_op("*", "c", "x")),
                ],
                "analyses" => Any[analyses...],
            )
        ),
    )
end

function _an_write(dir, name, doc)
    path = joinpath(dir, name)
    write(path, JSON3.write(doc))
    return path
end

_an_grid(T) = [i == 100 ? T : i * T / 100 for i in 0:100]
_an_exact(k, T; x0 = 1.0) = x0 .* exp.(-k .* _an_grid(T))
_an_trapezoid(t, u) = sum((t[i + 1] - t[i]) * (u[i] + u[i + 1]) / 2 for i in 1:(length(t) - 1))
function _an_interp(t, u, s)
    i = searchsortedlast(t, s)
    w = (s - t[i]) / (t[i + 1] - t[i])
    return u[i] + w * (u[i + 1] - u[i])
end

_an_plot(r, id) = only(filter(p -> p.id == id, r.plots))
_an_result(results, id) = only(filter(r -> r.analysis == id, results))

@testset "run_inline_analyses on EarthSciIntegrator" begin
    dir = mktempdir()

    @testset "a single run: the grid, line and scatter plots, and per-plot errors" begin
        T = 2.0
        analysis = Dict{String, Any}(
            "id" => "single",
            "time_span" => _an_span(T),
            "initial_state" => Dict("x" => 3.0),
            "parameters" => Dict("k" => 0.5),
            "plots" => Any[
                Dict(
                    "id" => "both", "type" => "line", "x" => Dict("variable" => "t"),
                    "y" => Any[Dict("variable" => "x"), Dict("variable" => "y", "label" => "observed")]
                ),
                Dict(
                    "id" => "phase", "type" => "scatter", "x" => Dict("variable" => "x"),
                    "y" => Dict("variable" => "y")
                ),
                Dict(
                    "id" => "missing", "type" => "line", "x" => Dict("variable" => "t"),
                    "y" => Dict("variable" => "nope")
                ),
                Dict(
                    "id" => "lonely", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "x")
                ),
            ],
        )
        path = _an_write(dir, "single.esm", _an_decay_doc([analysis]))
        r = only(run_inline_analyses(path; _AN_TOL...))
        @test r.error === nothing
        @test (r.component, r.analysis) == ("Decay", "single")
        @test r.times == _an_grid(T)
        @test r.sweep === nothing
        @test only(r.runs).index == Int[]
        @test isempty(only(r.runs).parameters)
        @test only(r.runs).status == "success"
        @test isempty(r.failures)
        x = _an_exact(0.5, T; x0 = 3.0)
        both = _an_plot(r, "both")
        @test [(s.name, s.variable) for s in both.series] == [("x", "x"), ("observed", "y")]
        @test both.series[1].x == r.times
        @test both.series[1].y ≈ x rtol = 1.0e-7
        @test both.series[2].y ≈ 2 .* x rtol = 1.0e-7
        phase = _an_plot(r, "phase")
        @test only(phase.series).x ≈ x rtol = 1.0e-7
        @test only(phase.series).y ≈ 2 .* x rtol = 1.0e-7
        @test occursin("nope", _an_plot(r, "missing").error)
        @test occursin("sweep", _an_plot(r, "lonely").error)
        # The derived copies and plan directories are gone.
        @test readdir(dir) == ["single.esm"]
    end

    @testset "exact overrides and scalar parameter series" begin
        analysis = Dict{String, Any}(
            "id" => "exact", "time_span" => _an_span(1.0),
            "parameters" => Dict("k" => 1.0, "Decay.k" => 2.0),
            "plots" => Any[
                Dict("id" => "k", "type" => "line", "x" => Dict("variable" => "t"), "y" => Dict("variable" => "k")),
                Dict("id" => "x", "type" => "line", "x" => Dict("variable" => "k"), "y" => Dict("variable" => "x")),
            ],
        )
        path = _an_write(dir, "exact.esm", _an_decay_doc([analysis]))
        r = only(run_inline_analyses(path; _AN_TOL...))
        @test r.error === nothing
        @test only(_an_plot(r, "k").series).y == fill(2.0, 101)
        @test only(_an_plot(r, "x").series).x == fill(2.0, 101)
        @test last(only(_an_plot(r, "x").series).y) ≈ exp(-2.0) rtol = 1.0e-7
    end

    @testset "sweep dimensions must resolve to distinct parameters" begin
        for duplicate in ("k", "Decay.k")
            analysis = Dict{String, Any}(
                "id" => "duplicate", "time_span" => _an_span(1.0),
                "parameter_sweep" => Dict(
                    "type" => "cartesian", "dimensions" => [
                        Dict("parameter" => "k", "values" => [1.0, 2.0]),
                        Dict("parameter" => duplicate, "values" => [3.0, 4.0]),
                    ]
                ),
            )
            path = _an_write(dir, "duplicate.esm", _an_decay_doc([analysis]))
            result = only(run_inline_analyses(path; _AN_TOL...))
            @test occursin("two sweep dimensions name the parameter Decay.k", result.error)
            @test isempty(result.runs)
        end
    end

    @testset "external schedules use the resolved analysis tolerances" begin
        analysis = Dict{String, Any}(
            "id" => "external", "time_span" => _an_span(100.0),
            "plots" => Any[
                Dict("id" => "x", "type" => "line", "x" => Dict("variable" => "t"), "y" => Dict("variable" => "x")),
            ],
        )
        doc = _an_decay_doc([analysis])
        # Inlining this component in the staged model requires a version bump.
        doc["esm"] = "2.1.0"
        doc["models"]["Decay"]["variables"]["x"]["lb"] = 0.0
        doc["models"]["Decay"]["variables"]["k"]["default"] = 0.5
        _an_write(dir, "component.esm", doc)
        inputs = mkdir(joinpath(dir, "inputs"))
        configs = mkdir(joinpath(dir, "configs"))
        doc["esm"] = "2.0.0"
        doc["models"] = Dict("Decay" => Dict("ref" => "../component.esm"))
        doc["solver"] = Dict("external" => "../configs/analysis.run.json", "reltol" => 0.5, "abstol" => 0.5)
        path = _an_write(inputs, "external.esm", doc)
        _an_write(
            configs, "analysis.run.json", Dict(
                "esm_integrator" => string(EarthSciIntegrator.SPEC_VERSION), "model" => "../inputs/external.esm",
                "operators" => Dict("decay" => Dict("select" => Dict("components" => "Decay"))),
                "step" => Dict("dt" => 100),
                "schedule" => Dict("leaf" => "decay", "alg" => "Tsit5", "control" => Dict("reltol" => 0.5, "abstol" => 0.5))
            )
        )
        r = try
            Sys.isunix() && foreach(folder -> chmod(folder, 0o555), (inputs, configs))
            only(run_inline_analyses(path; _AN_TOL...))
        finally
            Sys.isunix() && foreach(folder -> chmod(folder, 0o755), (inputs, configs))
        end
        @test r.error === nothing
        @test only(_an_plot(r, "x").series).y[13] ≈ exp(-6.0) atol = 1.0e-8
    end

    @testset "a heatmap at the start reads parameters before a scheduled map changes them" begin
        analysis = Dict{String, Any}(
            "id" => "mapped", "time_span" => _an_span(1.0),
            "parameter_sweep" => Dict(
                "type" => "cartesian", "dimensions" => [
                    Dict("parameter" => "k", "values" => [0.5, 1.0]),
                    Dict("parameter" => "c", "values" => [2.0, 3.0]),
                ]
            ),
            "plots" => [
                Dict(
                    "id" => id, "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "k", "at_time" => at)
                ) for (id, at) in (("initial", 0.0), ("between", 0.005))
            ],
        )
        doc = _an_decay_doc([analysis])
        doc["solver"] = Dict("external" => "parameter-map.run.json")
        model = doc["models"]["Decay"]
        model["variables"]["y"]["units"] = "1/s"
        model["equations"][2]["rhs"] = _an_op("*", "c", "k", "x")
        path = _an_write(dir, "parameter-map.esm", doc)
        _an_write(
            dir, "parameter-map.run.json", Dict(
                "esm_integrator" => string(EarthSciIntegrator.SPEC_VERSION), "model" => "parameter-map.esm",
                "operators" => Dict(
                    "decay" => Dict("select" => Dict("components" => "Decay")),
                    "change" => Dict("map" => Dict("Decay.k" => "Decay.y"))
                ),
                "step" => Dict("dt" => 0.01),
                "schedule" => Dict(
                    "sequence" => [
                        Dict("leaf" => "decay", "alg" => "ForwardEuler", "dt" => "step"),
                        Dict("map" => "change"),
                    ]
                )
            )
        )
        r = only(run_inline_analyses(path))
        @test r.error === nothing
        @test _an_plot(r, "initial").z == [[0.5, 1.0], [0.5, 1.0]]
        @test occursin("scheduled map changed run parameters", _an_plot(r, "between").error)
    end

    @testset "a 1-D sweep: one series per run, and x = the swept parameter" begin
        T = 1.0
        ks = [0.5, 1.0, 2.0]
        analysis = Dict{String, Any}(
            "id" => "sweep1",
            "time_span" => _an_span(T),
            # The sweep overrides the baseline (R10), here in another spelling (R11).
            "parameters" => Dict("Decay.k" => 7.0),
            "parameter_sweep" => Dict(
                "type" => "cartesian", "dimensions" => Any[Dict("parameter" => "k", "values" => ks)]
            ),
            "plots" => Any[
                Dict(
                    "id" => "traj", "type" => "line", "x" => Dict("variable" => "t"),
                    "y" => Dict("variable" => "x")
                ),
                Dict(
                    "id" => "final", "type" => "line", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "x")
                ),
            ],
        )
        path = _an_write(dir, "sweep1.esm", _an_decay_doc([analysis]))
        r = only(run_inline_analyses(path; _AN_TOL...))
        @test r.error === nothing
        @test only(r.sweep.dimensions).parameter == "k"
        @test only(r.sweep.dimensions).values == ks
        @test [run.index for run in r.runs] == [[0], [1], [2]]
        @test [run.parameters["k"] for run in r.runs] == ks
        traj = _an_plot(r, "traj")
        @test length(traj.series) == 3
        for (s, k) in zip(traj.series, ks)
            @test s.parameters["k"] == k
            @test s.y ≈ _an_exact(k, T) rtol = 1.0e-7
        end
        final = only(_an_plot(r, "final").series)
        @test isempty(final.parameters)
        @test final.x == ks
        @test final.y ≈ exp.(-ks .* T) rtol = 1.0e-7
    end

    @testset "a 2-D sweep, heatmaps and their reductions" begin
        T = 1.5
        ks = [0.5, 1.5]
        cs = [exp(log(1.0) + i * (log(4.0) - log(1.0)) / 2) for i in 0:2]
        analysis = Dict{String, Any}(
            "id" => "sweep2",
            "time_span" => _an_span(T),
            "parameter_sweep" => Dict(
                "type" => "cartesian",
                "dimensions" => Any[
                    Dict("parameter" => "k", "range" => Dict("start" => 0.5, "stop" => 1.5, "count" => 2)),
                    Dict("parameter" => "c", "range" => Dict("start" => 1.0, "stop" => 4.0, "count" => 3, "scale" => "log")),
                ],
            ),
            "plots" => Any[
                Dict(
                    "id" => "mean", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "y", "reduce" => "mean")
                ),
                Dict(
                    "id" => "integral", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "x", "reduce" => "integral")
                ),
                Dict(
                    "id" => "at", "type" => "heatmap", "x" => Dict("variable" => "c"),
                    "y" => Dict("variable" => "k"), "value" => Dict("variable" => "x", "at_time" => 0.123)
                ),
                Dict(
                    "id" => "default", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "y")
                ),
                Dict(
                    "id" => "extremes", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "x", "reduce" => "max")
                ),
                Dict(
                    "id" => "low", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "x", "reduce" => "min")
                ),
                Dict(
                    "id" => "notswept", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "x"), "value" => Dict("variable" => "x")
                ),
                Dict(
                    "id" => "late", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "x", "at_time" => 9.0)
                ),
                Dict(
                    "id" => "parameter", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "Decay.c")
                ),
                Dict(
                    "id" => "per_c", "type" => "line", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "y")
                ),
            ],
        )
        path = _an_write(dir, "sweep2.esm", _an_decay_doc([analysis]))
        r = only(run_inline_analyses(path; _AN_TOL...))
        @test r.error === nothing
        @test [d.values for d in r.sweep.dimensions] == [ks, cs]
        # Row-major, the last dimension fastest (R9a).
        @test [run.index for run in r.runs] == [[0, 0], [0, 1], [0, 2], [1, 0], [1, 1], [1, 2]]
        @test [(run.parameters["k"], run.parameters["c"]) for run in r.runs] ==
            [(k, c) for k in ks for c in cs]
        t = _an_grid(T)
        mean = _an_plot(r, "mean")
        @test (mean.x.variable, mean.y.variable) == ("k", "c")
        @test (mean.x.values, mean.y.values) == (ks, cs)
        @test (mean.value.reduce, mean.value.at_time) == ("mean", nothing)
        for (j, c) in enumerate(cs), (i, k) in enumerate(ks)
            x = _an_exact(k, T)
            @test mean.z[j][i] ≈ c * _an_trapezoid(t, x) / T rtol = 1.0e-7
            @test _an_plot(r, "integral").z[j][i] ≈ _an_trapezoid(t, x) rtol = 1.0e-7
            @test _an_plot(r, "at").z[i][j] ≈ _an_interp(t, x, 0.123) rtol = 1.0e-7
            @test _an_plot(r, "default").z[j][i] ≈ c * x[end] rtol = 1.0e-7
            @test _an_plot(r, "extremes").z[j][i] == 1.0
            @test _an_plot(r, "low").z[j][i] ≈ x[end] rtol = 1.0e-7
        end
        @test _an_plot(r, "parameter").z == [fill(c, length(ks)) for c in cs]
        @test _an_plot(r, "default").value.reduce == "final"
        @test _an_plot(r, "at").value == EarthSciAST.AnalysisPlotValue("x", nothing, 0.123)
        @test occursin("not swept", _an_plot(r, "notswept").error)
        @test occursin("outside the time span", _an_plot(r, "late").error)
        per_c = _an_plot(r, "per_c")
        @test [s.parameters["c"] for s in per_c.series] == cs
        for (s, c) in zip(per_c.series, cs)
            @test s.x == ks
            @test s.y ≈ c .* exp.(-ks .* T) rtol = 1.0e-7
        end
    end

    @testset "a failing sweep point is a hole; a failing single run is an error" begin
        T = 1.0
        sweep = Dict{String, Any}(
            "id" => "holes",
            "time_span" => _an_span(T),
            "parameter_sweep" => Dict(
                "type" => "cartesian",
                "dimensions" => Any[
                    Dict("parameter" => "k", "values" => [1.0, -1.0]),
                    Dict("parameter" => "c", "values" => [1.0, 2.0]),
                ],
            ),
            "plots" => Any[
                Dict(
                    "id" => "traj", "type" => "line", "x" => Dict("variable" => "t"),
                    "y" => Dict("variable" => "x")
                ),
                Dict(
                    "id" => "map", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "y")
                ),
            ],
        )
        single = Dict{String, Any}(
            "id" => "broken", "time_span" => _an_span(T), "parameters" => Dict("k" => -1.0),
            "plots" => Any[],
        )
        unknown = Dict{String, Any}(
            "id" => "misspelt", "time_span" => _an_span(T),
            "parameter_sweep" => Dict(
                "type" => "cartesian", "dimensions" => Any[Dict("parameter" => "kk", "values" => [1.0, 2.0])]
            ),
        )
        # sqrt(k) of a negative k is no number, so that run cannot integrate.
        doc = _an_decay_doc([sweep, single, unknown]; rate = _an_op("sqrt", "k"))
        path = _an_write(dir, "holes.esm", doc)
        results = run_inline_analyses(path; _AN_TOL...)
        @test [r.analysis for r in results] == ["holes", "broken", "misspelt"]
        r = _an_result(results, "holes")
        @test r.error === nothing
        @test [run.status for run in r.runs] == ["success", "success", "failed", "failed"]
        @test r.failures == [2, 3]
        @test all(run -> run.error !== nothing, r.runs[3:4])
        traj = _an_plot(r, "traj")
        @test all(isnan, traj.series[3].y) && all(isnan, traj.series[3].x)
        @test traj.series[1].y ≈ _an_exact(1.0, T) rtol = 1.0e-7
        hm = _an_plot(r, "map")
        @test hm.z[1][2] === NaN && hm.z[2][2] === NaN
        @test hm.z[2][1] ≈ 2 * exp(-T) rtol = 1.0e-7
        @test _an_result(results, "broken").error !== nothing
        @test occursin("kk", _an_result(results, "misspelt").error)
        json = sprint(write_analysis_json, results)
        parsed = JSON3.read(json)
        @test parsed[1].plots[2].z[1][2] === nothing
        @test parsed[1].plots[1].series[3].y[1] === nothing
        @test collect(keys(parsed[2])) == [:component, :analysis, :error]
    end

    @testset "a swept parameter built into the plan gets one plan per point" begin
        # ic(x) ~ x0: `x0` is read when the problem is built (a structural
        # parameter), so each sweep point is planned from its own copy of
        # the document with its value written in; `k` is read from the run's
        # parameter vector, so its points share one plan.
        T = 1.0
        x0s = [1.0, 2.5, 4.0]
        analysis = Dict{String, Any}(
            "id" => "start",
            "time_span" => _an_span(T),
            "parameter_sweep" => Dict(
                "type" => "cartesian",
                "dimensions" => Any[
                    Dict("parameter" => "x0", "values" => x0s), Dict("parameter" => "k", "values" => [0.5, 2.0]),
                ],
            ),
            "plots" => Any[
                Dict(
                    "id" => "final", "type" => "scatter", "x" => Dict("variable" => "x0"),
                    "y" => Dict("variable" => "x")
                ),
            ],
        )
        doc = _an_decay_doc([analysis])
        model = doc["models"]["Decay"]
        model["variables"]["x0"] = _an_var("parameter", 1.0)
        push!(model["equations"], Dict{String, Any}("lhs" => _an_op("ic", "x"), "rhs" => "x0"))
        path = _an_write(dir, "start.esm", doc)
        classes = EarthSciAST.parameter_classes(esm_problem(path, (0.0, 1.0)))
        @test classes["Decay.x0"] === :structural
        @test classes["Decay.k"] === :numeric
        r = only(run_inline_analyses(path; _AN_TOL...))
        @test r.error === nothing
        series = _an_plot(r, "final").series
        @test [s.parameters["k"] for s in series] == [0.5, 2.0]
        for (s, k) in zip(series, [0.5, 2.0])
            @test s.x == x0s
            @test s.y ≈ x0s .* exp(-k * T) rtol = 1.0e-7
        end
        @test !any(startswith("."), readdir(dir))
    end

    @testset "field plots of a PDE field" begin
        # du/dt = -k u over cells x (5) and z (2), u(0) = u0.
        T = 1.0
        u0 = [1.0 2.0; 3.0 4.0; 5.0 6.0; 7.0 8.0; 9.0 10.0]
        xc = [0.1, 0.3, 0.5, 0.7, 0.9]
        analysis = Dict{String, Any}(
            "id" => "fields",
            "time_span" => _an_span(T),
            "parameter_sweep" => Dict(
                "type" => "cartesian", "dimensions" => Any[Dict("parameter" => "k", "values" => [1.0, 2.0])]
            ),
            "plots" => Any[
                Dict(
                    "id" => "line1d", "type" => "field_slice", "x" => Dict("variable" => "x"),
                    "y" => Dict("variable" => "v"), "at_time" => 0.123
                ),
                Dict(
                    "id" => "pinned", "type" => "field_slice", "x" => Dict("variable" => "x"),
                    "y" => Dict("variable" => "u"), "at_time" => 0.5, "pinned_coords" => Dict("z" => 1.5)
                ),
                Dict(
                    "id" => "snap", "type" => "field_snapshot", "x" => Dict("variable" => "x"),
                    "y" => Dict("variable" => "z"), "value" => Dict("variable" => "u"), "at_time" => T
                ),
                Dict(
                    "id" => "unpinned", "type" => "field_slice", "x" => Dict("variable" => "x"),
                    "y" => Dict("variable" => "u"), "at_time" => 0.5
                ),
                Dict(
                    "id" => "outside", "type" => "field_slice", "x" => Dict("variable" => "x"),
                    "y" => Dict("variable" => "u"), "at_time" => 0.5, "pinned_coords" => Dict("z" => 2.6)
                ),
            ],
        )
        doc = Dict{String, Any}(
            "esm" => EarthSciAST.SCHEMA_VERSION,
            "metadata" => Dict{String, Any}("name" => "analyses_fields"),
            "index_sets" => Dict(
                "x" => Dict("kind" => "interval", "size" => 5), "z" => Dict("kind" => "interval", "size" => 2)
            ),
            # x has coordinates; z has none, so its centers are its cell
            # positions 1 and 2.
            "coordinates" => Dict("x" => Dict("values" => xc)),
            "models" => Dict{String, Any}(
                "Field" => Dict{String, Any}(
                    "variables" => Dict{String, Any}(
                        "u" => Dict{String, Any}(
                            "type" => "unknown", "units" => "1", "shape" => Any["x", "z"],
                            "default" => [u0[i, :] for i in 1:5]
                        ),
                        "v" => Dict{String, Any}(
                            "type" => "unknown", "units" => "1", "shape" => Any["x"], "default" => u0[:, 1]
                        ),
                        "k" => _an_var("parameter", 1.0; units = "1/s"),
                    ),
                    "equations" => Any[
                        Dict{String, Any}("lhs" => _an_D("u"), "rhs" => _an_op("*", -1, "k", "u")),
                        Dict{String, Any}("lhs" => _an_D("v"), "rhs" => _an_op("*", -1, "k", "v")),
                    ],
                    "analyses" => Any[analysis],
                )
            ),
        )
        field = doc["models"]["Field"]
        field["variables"]["v_inferred"] = Dict("type" => "unknown", "units" => "1")
        push!(field["equations"], Dict("lhs" => "v_inferred", "rhs" => _an_op("*", 2, "v")))
        inferred = deepcopy(analysis["plots"][1])
        inferred["id"] = "inferred"
        inferred["y"] = Dict("variable" => "v_inferred")
        push!(analysis["plots"], inferred)
        path = _an_write(dir, "fields.esm", doc)
        r = only(run_inline_analyses(path; _AN_TOL...))
        @test r.error === nothing
        t = _an_grid(T)
        decay(k, s) = _an_interp(t, exp.(-k .* t), s)
        line1d = _an_plot(r, "line1d")
        @test line1d.at_time == 0.123
        @test isempty(line1d.pinned_coords)
        @test length(line1d.slices) == 2
        for (s, k) in zip(line1d.slices, [1.0, 2.0])
            @test s.parameters["k"] == k
            @test s.x == xc
            @test s.y ≈ u0[:, 1] .* decay(k, 0.123) rtol = 1.0e-7
        end
        inferred_plot = _an_plot(r, "inferred")
        @test inferred_plot.slices[1].x == xc
        @test inferred_plot.slices[1].y ≈ 2 .* line1d.slices[1].y
        pinned = _an_plot(r, "pinned")
        # z = 1.5 is half-way between the two centers: the lower one wins.
        @test pinned.pinned_coords == Dict("z" => 1.0)
        @test pinned.slices[2].y ≈ u0[:, 1] .* decay(2.0, 0.5) rtol = 1.0e-7
        snap = _an_plot(r, "snap")
        @test (snap.snapshots[1].x, snap.snapshots[1].y) == (xc, [1.0, 2.0])
        @test length(snap.snapshots[1].z) == 2
        for j in 1:2
            @test snap.snapshots[1].z[j] ≈ u0[:, j] .* exp(-T) rtol = 1.0e-7
        end
        @test occursin("must be pinned", _an_plot(r, "unpinned").error)
        @test occursin("outside the extent", _an_plot(r, "outside").error)

        # A single cell spans 0.5 either side of its center, whether the
        # center is its position or a coordinate value.
        one = EarthSciAST.load_string(
            JSON3.write(
                Dict(
                    "esm" => EarthSciAST.SCHEMA_VERSION, "metadata" => Dict("name" => "c"),
                    "index_sets" => Dict(
                        "p" => Dict("kind" => "interval", "size" => 1),
                        "z" => Dict("kind" => "interval", "size" => 1)
                    ),
                    "coordinates" => Dict("z" => Dict("values" => [10.0])),
                    "models" => Dict(
                        "M" => Dict(
                            "variables" => Dict("c" => _an_var("parameter", 1.0)), "equations" => Any[]
                        )
                    ),
                )
            )
        )
        p = EarthSciAST._cell_centers(one, "p")
        @test EarthSciAST._snap(p, 0.5, "p") == (1, 1.0)
        @test EarthSciAST._snap(p, 1.5, "p") == (1, 1.0)
        @test_throws EarthSciAST.InlineTestError EarthSciAST._snap(p, 1.6, "p")
        z = EarthSciAST._cell_centers(one, "z")
        @test EarthSciAST._snap(z, 9.6, "z") == (1, 10.0)
        @test_throws EarthSciAST.InlineTestError EarthSciAST._snap(z, 10.6, "z")
    end

    @testset "a model with no states goes through the integrator" begin
        doc = Dict{String, Any}(
            "esm" => EarthSciAST.SCHEMA_VERSION,
            "metadata" => Dict{String, Any}("name" => "analyses_static"),
            "models" => Dict{String, Any}(
                "S" => Dict{String, Any}(
                    "variables" => Dict{String, Any}(
                        "a" => _an_var("parameter", 3.0),
                        "b" => Dict{String, Any}("type" => "unknown", "units" => "s"),
                    ),
                    "equations" => Any[Dict{String, Any}("lhs" => "b", "rhs" => _an_op("*", "a", "t"))],
                    "analyses" => Any[
                        Dict{String, Any}(
                            "id" => "ramp",
                            "time_span" => _an_span(2.0),
                            "parameter_sweep" => Dict(
                                "type" => "cartesian",
                                "dimensions" => Any[Dict("parameter" => "a", "values" => [1.0, 5.0])]
                            ),
                            "plots" => Any[
                                Dict(
                                    "id" => "b", "type" => "line", "x" => Dict("variable" => "t"),
                                    "y" => Dict("variable" => "b")
                                ),
                                Dict(
                                    "id" => "end", "type" => "line", "x" => Dict("variable" => "a"),
                                    "y" => Dict("variable" => "b")
                                ),
                            ],
                        ),
                    ],
                )
            ),
        )
        path = _an_write(dir, "static.esm", doc)
        r = only(run_inline_analyses(path))
        @test r.error === nothing
        b = _an_plot(r, "b")
        @test b.series[2].y ≈ 5.0 .* r.times
        @test only(_an_plot(r, "end").series).y ≈ [2.0, 10.0]
    end

    @testset "the JSON field order" begin
        analysis = Dict{String, Any}(
            "id" => "order",
            "time_span" => _an_span(1.0),
            "parameter_sweep" => Dict(
                "type" => "cartesian",
                "dimensions" => Any[
                    Dict("parameter" => "k", "values" => [1.0, 2.0]), Dict("parameter" => "c", "values" => [1.0]),
                ],
            ),
            "plots" => Any[
                Dict("id" => "l", "type" => "line", "x" => Dict("variable" => "t"), "y" => Dict("variable" => "x")),
                Dict(
                    "id" => "h", "type" => "heatmap", "x" => Dict("variable" => "k"),
                    "y" => Dict("variable" => "c"), "value" => Dict("variable" => "x")
                ),
                Dict("id" => "bad", "type" => "line", "x" => Dict("variable" => "t"), "y" => Dict("variable" => "q")),
            ],
        )
        path = _an_write(dir, "order.esm", _an_decay_doc([analysis]))
        results = run_inline_analyses(path)
        out = joinpath(dir, "order.json")
        write_analysis_json(out, results)
        parsed = JSON3.read(read(out, String))
        rm(out)
        r = only(parsed)
        @test collect(keys(r)) == [:component, :analysis, :times, :sweep, :runs, :failures, :plots]
        @test collect(keys(r.sweep)) == [:dimensions]
        @test collect(keys(r.sweep.dimensions[1])) == [:parameter, :values]
        @test collect(keys(r.runs[1])) == [:index, :parameters, :status, :error]
        @test collect(keys(r.runs[2].parameters)) == [:k, :c]
        @test r.runs[2].index == [1, 0]
        @test r.runs[1].error === nothing
        @test collect(keys(r.plots[1])) == [:id, :type, :error, :series]
        @test collect(keys(r.plots[1].series[1])) == [:name, :variable, :parameters, :x, :y]
        @test collect(keys(r.plots[2])) == [:id, :type, :error, :x, :y, :value, :z]
        @test collect(keys(r.plots[2].x)) == [:variable, :values]
        @test collect(keys(r.plots[2].value)) == [:variable, :reduce, :at_time]
        @test collect(keys(r.plots[3])) == [:id, :type, :error]
        @test length(r.times) == 101
        @test isempty(r.failures)
    end

    @testset "selecting one analysis" begin
        a1 = Dict{String, Any}("id" => "one", "time_span" => _an_span(1.0))
        a2 = Dict{String, Any}("id" => "two", "time_span" => _an_span(1.0))
        path = _an_write(dir, "select.esm", _an_decay_doc([a1, a2]))
        @test [r.analysis for r in run_inline_analyses(path)] == ["one", "two"]
        @test only(run_inline_analyses(path; analysis = "two")).analysis == "two"
        @test isempty(run_inline_analyses(path; model_name = "Other"))
        @test_throws ArgumentError run_inline_analyses(path; alg = :tsit5)
    end
end
