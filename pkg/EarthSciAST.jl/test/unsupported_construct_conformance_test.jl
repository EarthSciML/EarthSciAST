# Cross-language conformance for the three constructs the tree-walk evaluator does
# not run: a continuous event, a discrete event and an implicit equation
# (EarthSciML/EarthSciAST#264, #356).
#
# Drives the shared manifest at `tests/conformance/unsupported_construct/`. The
# tree-walk evaluator serves both `simulate` and `run_inline_tests`, on scalar and
# array documents alike. It must not drop an event silently and report the
# model's value as if no event existed. Every refusal case must fail with
# `unsupported_construct` naming the construct and the evaluator; the control must
# still run. The ModelingToolkit export runs all three constructs and is not
# covered.
#
# `flatten` keeps a REACTION SYSTEM's events, so the refusal also fires for a
# reaction-system document; the two `..._on_a_reaction_system` cases pin that.

using Test
using EarthSciAST
using JSON3
using OrdinaryDiffEqTsit5   # the inline-test surface needs an ODE algorithm

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const _UC_DIR = joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "unsupported_construct")

@assert isfile(joinpath(_UC_DIR, "manifest.json")) "manifest not found in $(_UC_DIR)"
const _UC_MANIFEST = JSON3.read(read(joinpath(_UC_DIR, "manifest.json"), String))

@testset "conformance: unsupported_construct (esm-spec §9.6.6)" begin
    @test _UC_MANIFEST.code == EarthSciAST.ERROR_CODES.UNSUPPORTED_CONSTRUCT
    @test "unsupported_construct" in EarthSciAST.error_code_names()
    @test any(c -> c.expect == "run", _UC_MANIFEST.cases)
    @test any(c -> c.expect == "refuse", _UC_MANIFEST.cases)

    for case in _UC_MANIFEST.cases
        path = joinpath(_UC_DIR, String(case.path))
        @testset "$(case.id)" begin
            if case.expect == "refuse"
                construct = String(case.construct)
                evaluator = String(case.evaluators.julia)
                @test !isempty(evaluator)
                # The build itself refuses, with the registered code.
                err = try
                    EarthSciAST.Internal.build(path)
                    nothing
                catch e
                    e
                end
                @test err isa EarthSciAST.TreeWalkError
                @test err !== nothing && err.code == "unsupported_construct"
                @test err !== nothing && startswith(err.detail, construct)
                @test err !== nothing && occursin(evaluator, err.detail)

                # And an inline test reports the refusal, not a number.
                results = run_inline_tests(path; alg = Tsit5())
                @test !isempty(results)
                for r in results
                    @test r.passed == false
                    @test r.actual === nothing
                    # The refusal as `showerror` renders it:
                    # `TreeWalkError [unsupported_construct]: <construct> …`.
                    @test occursin("[unsupported_construct]: $(construct)", r.message)
                    @test occursin(evaluator, r.message)
                end
            else
                results = run_inline_tests(path; alg = Tsit5())
                @test !isempty(results)
                @test all(r -> r.passed, results)
            end
        end
    end
end
