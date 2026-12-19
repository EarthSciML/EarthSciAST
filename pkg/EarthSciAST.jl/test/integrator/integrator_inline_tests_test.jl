# run_inline_tests on EarthSciIntegrator (EarthSciASTEarthSciIntegratorExt):
# `alg = EarthSciIntegratorAlg()` plans and runs each test with states to
# integrate on EarthSciIntegrator, sampled at the assertion times, and the
# runner evaluates every assertion from those states.
#
# Every fixture is generated here and written to a temporary directory, since
# EarthSciIntegrator reads the model from a file.

using Test
using EarthSciAST
import JSON3
import EarthSciIntegrator
import OrdinaryDiffEqTsit5
import SciMLBase

const _IT_ALG = EarthSciIntegratorAlg()

# Keep the inline test's problem, but let the real planner read a separate
# fixture so its state layout can omit a cell.
struct _ITPlanSource
    path::String
end

function EarthSciAST._integrate_test(alg::_ITPlanSource, r::EarthSciAST._InlineTestSolve)
    request = EarthSciAST._InlineTestSolve(
        r.problem, r.saveat, r.reltol, r.abstol, r.file, alg.path,
        r.model_name, r.test, r.parameter_overrides, r.initial_conditions, r.base_path, r.plans
    )
    return EarthSciAST._integrate_test(_IT_ALG, request)
end

_it_var(type, default; units = "1") =
    Dict{String, Any}("type" => type, "units" => units, "default" => default)
_it_D(x) = Dict{String, Any}("op" => "D", "args" => Any[x], "wrt" => "t")
_it_op(op, args...) = Dict{String, Any}("op" => op, "args" => Any[args...])
_it_assert(var, time, expected) =
    Dict{String, Any}("variable" => var, "time" => time, "expected" => expected)

# dx/dt = -k x, x(0) = x0, with the observed y = 2 x: x(t) = x0 exp(-k t).
# z is a state no equation changes (dz/dt = 0), which EarthSciIntegrator's
# plan does not hold; it keeps its initial value.
function _it_decay_doc(tests; solver = nothing)
    doc = Dict{String, Any}(
        "esm" => EarthSciAST.SCHEMA_VERSION,
        "metadata" => Dict{String, Any}("name" => "integrator_decay"),
        "models" => Dict{String, Any}(
            "Decay" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "x" => _it_var("unknown", 1.0),
                    "k" => _it_var("parameter", 1.0; units = "1/s"),
                    "y" => Dict{String, Any}("type" => "unknown", "units" => "1"),
                    "z" => _it_var("unknown", 7.0),
                ),
                "equations" => Any[
                    Dict{String, Any}("lhs" => _it_D("x"), "rhs" => _it_op("-", _it_op("*", "k", "x"))),
                    Dict{String, Any}("lhs" => _it_D("z"), "rhs" => 0),
                    Dict{String, Any}("lhs" => "y", "rhs" => _it_op("*", 2, "x")),
                ],
                "tolerance" => Dict{String, Any}("rel" => 1.0e-6),
                "tests" => Any[tests...],
            )
        ),
    )
    solver === nothing || (doc["solver"] = solver)
    return doc
end

function _it_write(dir, name, doc)
    path = joinpath(dir, name)
    write(path, JSON3.write(doc))
    return path
end

_it_rows(results, id) = filter(r -> r.test_id == id, results)

@testset "run_inline_tests on EarthSciIntegrator" begin
    dir = mktempdir()
    tests = Any[
        Dict{String, Any}(
            "id" => "default",
            "time_span" => Dict("start" => 0.0, "end" => 2.0),
            "assertions" => Any[
                _it_assert("x", 1.0, exp(-1.0)),
                _it_assert("x", 2.0, exp(-2.0)),
                _it_assert("y", 1.0, 2 * exp(-1.0)),
                _it_assert("z", 2.0, 7.0),
            ],
        ),
        Dict{String, Any}(
            "id" => "overrides",
            "time_span" => Dict("start" => 0.0, "end" => 0.5),
            "parameter_overrides" => Dict("k" => 2.0),
            "initial_conditions" => Dict("x" => 3.0),
            "assertions" => Any[_it_assert("x", 0.5, 3 * exp(-1.0)), _it_assert("y", 0.5, 6 * exp(-1.0))],
        ),
        Dict{String, Any}(
            "id" => "wrong",
            "time_span" => Dict("start" => 0.0, "end" => 1.0),
            "assertions" => Any[_it_assert("x", 1.0, 0.5)],
        ),
        Dict{String, Any}(
            "id" => "zero_span",
            "time_span" => Dict("start" => 0.0, "end" => 0.0),
            "initial_conditions" => Dict("x" => 4.0),
            "assertions" => Any[_it_assert("x", 0.0, 4.0)],
        ),
    ]
    path = _it_write(dir, "decay.esm", _it_decay_doc(tests))

    @testset "states and observeds at the assertion times" begin
        results = run_inline_tests(path; alg = _IT_ALG, reltol = 1.0e-10, abstol = 1.0e-12)
        @test length(results) == 8
        for id in ("default", "overrides", "zero_span")
            rows = _it_rows(results, id)
            @test !isempty(rows)
            @test all(r -> r.status == PASS, rows)
        end
        # The per-test overrides reach the integrator's run, not just the
        # problem the observeds are read from.
        ov = _it_rows(results, "overrides")
        @test ov[1].actual ≈ 3 * exp(-1.0) rtol = 1.0e-7
        # A wrong expectation fails on the integrator's own number.
        wrong = only(_it_rows(results, "wrong"))
        @test wrong.status == FAIL
        @test wrong.actual ≈ exp(-1.0) rtol = 1.0e-7
    end

    @testset "agrees with the SciML path" begin
        ours = run_inline_tests(path; alg = _IT_ALG, reltol = 1.0e-10, abstol = 1.0e-12)
        sciml = run_inline_tests(path; alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-10, abstol = 1.0e-12)
        @test [r.status for r in ours] == [r.status for r in sciml]
        for (a, b) in zip(ours, sciml)
            @test a.actual ≈ b.actual rtol = 1.0e-7
        end
    end

    @testset "InlineTestOptions selects it per document" begin
        results = run_inline_tests(
            path; alg = OrdinaryDiffEqTsit5.Tsit5(),
            options_for = _ -> InlineTestOptions(alg = _IT_ALG)
        )
        @test only(_it_rows(results, "wrong")).actual ≈ exp(-1.0) rtol = 1.0e-5
        @test count(r -> r.status == PASS, results) == 7
    end

    @testset "an in-memory document" begin
        file = EarthSciAST.load_path(path)
        results = run_inline_tests(file; alg = _IT_ALG)
        @test count(r -> r.status == PASS, results) == 7
        # The temporary copy went in a directory of its own, not beside a source.
        @test sort(readdir(dir)) == ["decay.esm"]
    end

    @testset "caller seeds reach the run" begin
        seeded = Any[
            Dict{String, Any}(
                "id" => "seeded",
                "time_span" => Dict("start" => 0.0, "end" => 1.0),
                "assertions" => Any[_it_assert("x", 1.0, 5 * exp(-3.0))],
            ),
        ]
        p = _it_write(dir, "seeded.esm", _it_decay_doc(seeded))
        results = run_inline_tests(
            p; alg = _IT_ALG,
            options_for = _ -> InlineTestOptions(
                parameter_overrides = Dict("k" => 3.0), initial_conditions = Dict("x" => 5.0)
            )
        )
        @test only(results).status == PASS
        rm(p)
    end

    @testset "a document with no operator to advance" begin
        doc = _it_decay_doc(
            Any[
                Dict{String, Any}(
                    "id" => "held",
                    "time_span" => Dict("start" => 0.0, "end" => 2.0),
                    "assertions" => Any[_it_assert("z", 2.0, 7.0)],
                ),
            ]
        )
        m = doc["models"]["Decay"]
        m["equations"] = Any[Dict{String, Any}("lhs" => _it_D("z"), "rhs" => 0)]
        for v in ("x", "y", "k")
            delete!(m["variables"], v)
        end
        p = _it_write(dir, "held.esm", doc)
        result = only(run_inline_tests(p; alg = _IT_ALG))
        @test result.status == PASS
        @test result.actual == 7.0
        rm(p)
    end

    @testset "an unknown with no default, started by the test" begin
        tests_nd = Any[
            Dict{String, Any}(
                "id" => "no_default",
                "time_span" => Dict("start" => 0.0, "end" => 1.0),
                "initial_conditions" => Dict("x" => 2.0),
                "assertions" => Any[_it_assert("x", 1.0, 2 * exp(-1.0))],
            ),
        ]
        doc = _it_decay_doc(tests_nd)
        delete!(doc["models"]["Decay"]["variables"]["x"], "default")
        p = _it_write(dir, "no_default.esm", doc)
        result = only(run_inline_tests(p; alg = _IT_ALG))
        @test result.status == PASS
        @test result.actual ≈ 2 * exp(-1.0) rtol = 1.0e-5
        rm(p)
        @test !any(startswith(".esm-integrator-test"), readdir(dir))
    end

    @testset "a parameter with no default, supplied by the test" begin
        test = Dict{String, Any}(
            "id" => "unbound_k",
            "time_span" => Dict("start" => 0.0, "end" => 1.0),
            "parameter_overrides" => Dict("k" => 2.0),
            "assertions" => Any[_it_assert("x", 1.0, exp(-2.0))],
        )
        doc = _it_decay_doc([test])
        delete!(doc["models"]["Decay"]["variables"]["k"], "default")
        p = _it_write(dir, "unbound_parameter.esm", doc)
        @test only(run_inline_tests(p; alg = _IT_ALG)).status == PASS
        rm(p)
    end

    @testset "default plan refreshes discrete data" begin
        mktempdir() do data_dir
            nc = EarthSciIntegrator.EarthSciIO.NCDatasets
            data_path = joinpath(data_dir, "forcing.nc")
            nc.NCDataset(data_path, "c") do ds
                nc.defDim(ds, "time", 2)
                clock = nc.defVar(ds, "time", Float64, ("time",))
                clock.attrib["units"] = "seconds since 2016-01-01 00:00:00"
                clock[:] = [0.0, 1.0]
                rate = nc.defVar(ds, "k", Float64, ("time",))
                rate.attrib["units"] = "s-1"
                rate[:] = [1.0, 2.0]
            end
            test = Dict{String, Any}(
                "id" => "refresh",
                "time_span" => Dict("start" => 0.0, "end" => 1.5),
                "assertions" => [_it_assert("x", 1.5, exp(-2.0))],
            )
            doc = _it_decay_doc([test])
            start = "2016-01-01T00:00:00Z"
            doc["domain"] = Dict("temporal" => Dict("reference_time" => start))
            doc["data_sources"] = Dict(
                "Rate" => Dict(
                    "kind" => "grid", "source" => Dict("url_template" => "file://$data_path"),
                    "temporal" => Dict(
                        "start" => start, "frequency" => "PT1S", "file_period" => "PT2S",
                        "records_per_file" => 2, "time_variable" => "time"
                    ),
                    "metadata" => Dict("esio_format" => "netcdf"),
                ),
            )
            k = doc["models"]["Decay"]["variables"]["k"]
            k["shape"] = []
            k["update"] = Dict(
                "kind" => "data", "source" => "Rate", "from" => Dict("file_variable" => "k")
            )
            p = _it_write(data_dir, "forcing.esm", doc)
            @test only(run_inline_tests(p; alg = _IT_ALG, reltol = 1.0e-9, abstol = 1.0e-11)).status == PASS
        end
    end

    @testset "a zero starting derivative does not prove a state is constant" begin
        test = Dict{String, Any}(
            "id" => "time_dependent_rhs",
            "time_span" => Dict("start" => 0.0, "end" => 1.0),
            "assertions" => Any[_it_assert("u[2]", 1.0, 0.5)],
        )
        doc = _it_decay_doc([test])
        doc["index_sets"] = Dict("cell" => Dict("kind" => "interval", "size" => 2))
        model = doc["models"]["Decay"]
        model["variables"]["u"] = Dict("type" => "unknown", "default" => 0.0, "shape" => ["cell"])
        faq(expr) = Dict(
            "op" => "faq", "args" => [], "output_idx" => ["i"],
            "ranges" => Dict("i" => Dict("from" => "cell")), "expr" => expr
        )
        push!(model["equations"], Dict("lhs" => faq(_it_D(_it_op("index", "u", "i"))), "rhs" => faq("t")))
        p = _it_write(dir, "time_dependent_rhs.esm", doc)
        @test only(run_inline_tests(p; alg = _IT_ALG)).status == PASS

        prob = esm_problem(p, (0.0, 1.0))
        ext = Base.get_extension(EarthSciAST, :EarthSciASTEarthSciIntegratorExt)

        # A plan can omit u from both its layout and its writes.
        pp = (;
            layout = (; names = ["Decay.x"]),
            plan = Dict("operators" => Dict("decay" => Dict("writes" => ["Decay.x"]))),
        )
        dofs = ext._state_dofs(prob, pp)
        @test_throws r"Decay\.u\[[12]\], which has an equation that may change it" ext._check_unwritten_states(prob, pp, dofs)

        # A plan can hold both cells of u without advancing either one.
        pp = (;
            layout = (; names = ["Decay.x", "Decay.u[1]", "Decay.u[2]"]),
            plan = Dict("operators" => Dict("decay" => Dict("writes" => ["Decay.x"]))),
        )
        dofs = ext._state_dofs(prob, pp)
        @test_throws r"Decay\.u\[[12]\], which has an equation that may change it" ext._check_unwritten_states(prob, pp, dofs)

        # An operator can declare a write to u while the layout omits one cell.
        pp = (;
            layout = (; names = ["Decay.x", "Decay.u[1]"]),
            plan = Dict("operators" => Dict("rhs" => Dict("writes" => ["Decay.x", "Decay.u"]))),
        )
        dofs = ext._state_dofs(prob, pp)
        @test_throws EarthSciAST.SimulateError(
            "EarthSciIntegratorAlg: nothing in EarthSciIntegrator's plan advances the state " *
                "Decay.u[2], which has an equation that may change it",
            EarthSciAST.ERROR_CODES.INVALID_ARGUMENT,
        ) ext._check_unwritten_states(prob, pp, dofs)

        # The one-cell plan still writes Decay.u, but has no slot for Decay.u[2].
        doc["index_sets"]["cell"]["size"] = 1
        empty!(model["tests"])
        plan_source = _it_write(dir, "one_cell.esm", doc)
        result = only(run_inline_tests(p; alg = _ITPlanSource(plan_source)))
        @test result.status == ERROR
        @test occursin("Decay.u[2], which has an equation that may change it", result.message)
        rm(plan_source)
        rm(p)
    end

    @testset "coupled default plan solves an implicit equation" begin
        # x' = k*z, x(0) = 0 and x+z=1. At one second, z=e^-1 and
        # the observed sum, computed from both sampled states, is still 1.
        test = Dict{String, Any}(
            "id" => "coupled_decay",
            "time_span" => Dict("start" => 0.0, "end" => 1.0),
            "initial_conditions" => Dict("z" => 0.75),
            "assertions" => [
                _it_assert("x", 1.0, 1.0 - exp(-1.0)),
                _it_assert("z", 1.0, exp(-1.0)),
                _it_assert("y", 1.0, 1.0),
            ],
        )
        doc = _it_decay_doc([test])
        model = doc["models"]["Decay"]
        model["variables"]["x"]["default"] = 0.0
        model["variables"]["z"]["default"] = 1.0
        sum_xz = _it_op("+", "x", "z")
        model["equations"] = [
            Dict("lhs" => _it_D("x"), "rhs" => _it_op("*", "k", "z")),
            Dict("lhs" => sum_xz, "rhs" => 1.0),
            Dict("lhs" => "y", "rhs" => sum_xz),
        ]
        p = _it_write(dir, "coupled.esm", doc)
        results = run_inline_tests(p; alg = _IT_ALG, reltol = 1.0e-9, abstol = 1.0e-11)
        @test [r.status for r in results] == [PASS, PASS, PASS]
        rm(p)
    end

    @testset "in-memory discretization imports resolve against the test base directory" begin
        base = mktempdir(dir)
        _it_write(
            base, "relative_operator.esm", Dict(
                "esm" => EarthSciAST.SCHEMA_VERSION,
                "metadata" => Dict("name" => "relative_operator"),
                "operators" => Dict("identity_value" => Dict("params" => ["v"], "body" => "v")),
            )
        )
        test = Dict{String, Any}(
            "id" => "relative_import",
            "time_span" => Dict("start" => 0.0, "end" => 1.0),
            "operator_imports" => [Dict("ref" => "relative_operator.esm")],
            "assertions" => [_it_assert("x", 1.0, exp(-1.0))],
        )
        p = _it_write(dir, "relative_import.esm", _it_decay_doc([test]))
        file = EarthSciAST.load_path(p)
        @test only(run_inline_tests(file; alg = _IT_ALG, base_dir = base)).status == PASS
        @test readdir(base) == ["relative_operator.esm"]
        rm(p)
    end

    @testset "solver.external names the run configuration" begin
        ext_dir = mktempdir()
        tests_ext = Any[
            Dict{String, Any}(
                "id" => "external",
                "time_span" => Dict("start" => 0.0, "end" => 1.0),
                "parameter_overrides" => Dict("k" => 0.5),
                "assertions" => Any[_it_assert("x", 1.0, exp(-0.5))],
            ),
        ]
        doc = _it_decay_doc(tests_ext; solver = Dict{String, Any}("external" => "decay.run.json"))
        p = _it_write(ext_dir, "decay.esm", doc)
        # Its own interval (0 to 10 s) is replaced by the test's.
        _it_write(
            ext_dir, "decay.run.json", Dict{String, Any}(
                "esm_integrator" => string(EarthSciIntegrator.SPEC_VERSION),
                "model" => "decay.esm", "schedule" => "auto",
                "time" => Dict("start" => 0.0, "end" => 10.0),
                "step" => Dict("dt" => 0.01),
            )
        )
        results = run_inline_tests(p; alg = _IT_ALG)
        @test only(results).status == PASS
        @test only(results).actual ≈ exp(-0.5) rtol = 1.0e-5
        # A document with no path is copied, and so is the run configuration,
        # so that the two still name each other.
        loaded = only(run_inline_tests(EarthSciAST.load_path(p); alg = _IT_ALG))
        @test loaded.status == PASS
        @test loaded.actual ≈ exp(-0.5) rtol = 1.0e-5
        @test sort(readdir(ext_dir)) == ["decay.esm", "decay.run.json"]
    end

    @testset "external model identity and isolated off-grid samples" begin
        mktempdir() do ext_dir
            test = Dict{String, Any}(
                "id" => "off_grid",
                "time_span" => Dict("start" => 0.0, "end" => 1.0),
                "assertions" => [
                    _it_assert("x", 0.25, exp(-0.25)), _it_assert("x", 1.0, exp(-1.0)),
                ],
            )
            doc = _it_decay_doc([test]; solver = Dict("external" => "decay.run.json"))
            p = _it_write(ext_dir, "decay.esm", doc)
            config = Dict{String, Any}(
                "esm_integrator" => string(EarthSciIntegrator.SPEC_VERSION),
                "model" => "other.esm",
                "schedule" => Dict(
                    "sequence" => [
                        Dict(
                            "leaf" => "default_pointwise", "alg" => "auto",
                            "control" => Dict("reltol" => 1.0e-9, "abstol" => 1.0e-11)
                        ),
                    ],
                ),
                "step" => Dict("dt" => 0.3, "hit" => ["output"]),
                "output" => Dict(
                    "stream_only" => true, "saveat" => 0.3,
                    "sinks" => [Dict("format" => "zarr", "path" => joinpath(ext_dir, "results.zarr"))],
                ),
            )
            other = _it_decay_doc([test])
            other["models"]["Decay"]["variables"]["k"]["default"] = 2.0
            _it_write(ext_dir, "other.esm", other)
            _it_write(ext_dir, "decay.run.json", config)
            mismatch = run_inline_tests(p; alg = _IT_ALG)
            @test all(r -> r.status == ERROR && occursin("names a different model", r.message), mismatch)
            config["model"] = "decay.esm"
            _it_write(ext_dir, "decay.run.json", config)
            for input in (p, EarthSciAST.load_path(p))
                results = run_inline_tests(input; alg = _IT_ALG)
                @test [r.status for r in results] == [PASS, PASS]
            end
            @test readdir(ext_dir) == ["decay.esm", "decay.run.json", "other.esm"]
        end
    end

    @testset "an array state" begin
        # du_i/dt = -c_i u_i, u_i(0) = 1, c = (1, 2, 3, 4): u_i(t) = exp(-c_i t).
        arr = Dict{String, Any}(
            "esm" => EarthSciAST.SCHEMA_VERSION,
            "metadata" => Dict{String, Any}("name" => "integrator_array_decay"),
            "index_sets" => Dict{String, Any}("x" => Dict("kind" => "interval", "size" => 4)),
            "models" => Dict{String, Any}(
                "M" => Dict{String, Any}(
                    "variables" => Dict{String, Any}(
                        "u" => Dict{String, Any}(
                            "type" => "unknown", "units" => "1", "shape" => Any["x"], "default" => 1.0
                        ),
                        "c" => Dict{String, Any}(
                            "type" => "parameter", "units" => "1/s", "shape" => Any["x"],
                            "default" => Float64[1, 2, 3, 4]
                        ),
                    ),
                    "equations" => Any[
                        Dict{String, Any}("lhs" => _it_D("u"), "rhs" => _it_op("*", -1, "c", "u")),
                    ],
                    "tests" => Any[
                        Dict{String, Any}(
                            "id" => "cells",
                            "time_span" => Dict("start" => 0.0, "end" => 1.0),
                            "assertions" => Any[
                                _it_assert("u[2]", 1.0, exp(-2.0)),
                                Dict{String, Any}(
                                    "variable" => "u", "time" => 1.0, "coords" => Dict("x" => 4),
                                    "expected" => exp(-4.0)
                                ),
                                Dict{String, Any}(
                                    "variable" => "u", "time" => 0.5, "reduce" => "max",
                                    "expected" => exp(-0.5)
                                ),
                            ],
                        ),
                        # Inline array data as an override: written into a
                        # temporary copy of the document, since the run's
                        # parameter vector holds scalars.
                        Dict{String, Any}(
                            "id" => "array_override",
                            "time_span" => Dict("start" => 0.0, "end" => 1.0),
                            "parameter_overrides" => Dict("c" => Float64[4, 3, 2, 1]),
                            "assertions" => Any[_it_assert("u[1]", 1.0, exp(-4.0)), _it_assert("u[4]", 1.0, exp(-1.0))],
                        ),
                    ],
                )
            ),
        )
        p = _it_write(dir, "array.esm", arr)
        ours = run_inline_tests(p; alg = _IT_ALG, reltol = 1.0e-10, abstol = 1.0e-12)
        sciml = run_inline_tests(p; alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-10, abstol = 1.0e-12)
        @test length(ours) == 5
        @test all(r -> r.status == PASS, ours)
        @test all(r -> r.status == PASS, sciml)
        @test [r.actual for r in ours] ≈ [r.actual for r in sciml] rtol = 1.0e-7
        rm(p)
    end

    @testset "nothing to integrate keeps the static path" begin
        static = Dict{String, Any}(
            "esm" => EarthSciAST.SCHEMA_VERSION,
            "metadata" => Dict{String, Any}("name" => "integrator_static"),
            "models" => Dict{String, Any}(
                "S" => Dict{String, Any}(
                    "variables" => Dict{String, Any}(
                        "a" => _it_var("parameter", 3.0),
                        "b" => Dict{String, Any}("type" => "unknown", "units" => "1"),
                    ),
                    "equations" => Any[Dict{String, Any}("lhs" => "b", "rhs" => _it_op("*", "a", "t"))],
                    "tests" => Any[
                        Dict{String, Any}(
                            "id" => "static",
                            "time_span" => Dict("start" => 0.0, "end" => 2.0),
                            "parameter_overrides" => Dict("a" => 5.0),
                            "assertions" => Any[_it_assert("b", 2.0, 10.0)],
                        ),
                    ],
                )
            ),
        )
        p = _it_write(dir, "static.esm", static)
        @test only(run_inline_tests(p; alg = _IT_ALG)).status == PASS
        rm(p)
    end
end

@testset "parameter-writing map cannot silently pass an observed assertion" begin
    mktempdir() do dir
        test = Dict{String, Any}(
            "id" => "mapped_rate",
            "time_span" => Dict("start" => 0.0, "end" => 0.5),
            # After the first step x = 0.75 and the map sets k = 0.75, so
            # rate = 0.5625. The stated value would pass with stale k.
            "assertions" => [_it_assert("x", 0.25, 0.75), _it_assert("rate", 0.25, 0.75)],
        )
        doc = Dict{String, Any}(
            "esm" => EarthSciAST.SCHEMA_VERSION,
            "metadata" => Dict("name" => "integrator_parameter_map"),
            "solver" => Dict("external" => "map.run.json"),
            "models" => Dict(
                "Box" => Dict(
                    "variables" => Dict(
                        "x" => _it_var("unknown", 1.0),
                        "k" => _it_var("parameter", 1.0; units = "1/s"),
                        "rate" => Dict("type" => "unknown", "units" => "1/s"),
                    ),
                    "equations" => [
                        Dict("lhs" => _it_D("x"), "rhs" => _it_op("-", "rate")),
                        Dict("lhs" => "rate", "rhs" => _it_op("*", "k", "x")),
                    ],
                    "tests" => [test],
                ),
            ),
        )
        rc = Dict(
            "esm_integrator" => string(EarthSciIntegrator.SPEC_VERSION),
            "model" => "map.esm",
            "operators" => Dict(
                "decay" => Dict("select" => Dict("components" => "Box")),
                "lag" => Dict("map" => Dict("Box.k" => "Box.rate")),
            ),
            "step" => Dict("dt" => 0.25),
            "schedule" => Dict(
                "sequence" => [
                    Dict("leaf" => "decay", "alg" => "ForwardEuler", "dt" => "step"),
                    Dict("map" => "lag"),
                ],
            ),
        )
        path = _it_write(dir, "map.esm", doc)
        _it_write(dir, "map.run.json", rc)
        state, result = run_inline_tests(path; alg = _IT_ALG)
        @test state.status == PASS
        @test result.status == ERROR
        @test occursin("parameter", result.message)
    end
end

@testset "a scalar join-key override reaches the integrator's build" begin
    mktempdir() do dir
        fixture = joinpath(
            @__DIR__, "..", "..", "..", "..", "tests", "conformance",
            "native_model_shapes", "fixtures", "join_on_parameter_key_dynamic.esm",
        )
        doc = EarthSciAST._to_native_json(JSON3.read(read(fixture, String)))
        doc["esm"] = EarthSciAST.SCHEMA_VERSION
        model = doc["models"]["JoinOnParameterKey"]
        model["variables"]["val"]["units"] = "1/s"
        model["variables"]["wsum"]["units"] = "1/s"
        model["variables"]["baseline_rate"] = _it_var("parameter", 1.0; units = "1/s")
        # Make the computed join-key column an explicit dependency too. The
        # integrator's derived document may otherwise omit its definition.
        model["equations"][end] = Dict(
            "lhs" => _it_D("acc"),
            "rhs" => _it_op("+", "wsum", _it_op("*", "baseline_rate", _it_op("-", "want", "run_year"))),
        )
        for test in model["tests"]
            filter!(assertion -> assertion["variable"] == "acc", test["assertions"])
            # want - run_year is 0 for the first cell and 1 for the second.
            test["assertions"][2]["expected"] += 1.0
        end
        path = _it_write(dir, "joined.esm", doc)
        @test EarthSciAST.parameter_classes(esm_problem(path, (0.0, 1.0)))["JoinOnParameterKey.run_year"] === :structural
        rows = run_inline_tests(path; alg = _IT_ALG)
        @test length(rows) == 4
        @test all(row -> row.status == PASS, rows)
        @test [row.actual for row in rows] ≈ [10.0, 5.0, 1.0, 11.0]
    end
end
