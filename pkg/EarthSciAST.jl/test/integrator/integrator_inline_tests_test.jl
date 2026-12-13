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
