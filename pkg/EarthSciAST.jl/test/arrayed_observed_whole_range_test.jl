# An arrayed observed is evaluated over its whole range (esm-spec §4.3.3).
#
# A read in an arrayed observed's definition happens at every element of its
# range, whether or not a consumer reads the element: a guard in a consumer
# protects only the reads in its own expression. The native compiler buffers
# every arrayed observed; the interpreter, which splices them into their
# readers, also fills each one over its whole range into a buffer nothing
# reads, so both raise the same fault, and the interpreter's values stay the
# substituted ones.
using Test
using JSON3
using EarthSciAST
const ESM_AOW = EarthSciAST
import OrdinaryDiffEqTsit5

const _AOW_DIR = joinpath(
    pkgdir(ESM_AOW), "..", "..", "tests", "conformance", "const_array_gather_bounds", "fixtures"
)

# `y` of the guard-in-definition case at its initial state, from its
# definition: the table read where the guard admits it, 0 elsewhere.
const _AOW_Y_DEFINITION = [20.0, 30.0, 40.0, 0.0]

function _aow_du(path, compiler)
    b = ESM_AOW.Internal.build(path; compiler)
    du = similar(b.u0)
    b.f!(du, b.u0, b.p, 0.0)
    return b, du
end

@testset "an arrayed observed faults over its whole range" begin
    for compiler in (:native, :interpreter)
        @testset "$compiler" begin
            for name in ("guard_in_consumer_data", "guard_in_consumer_shifted")
                path = joinpath(_AOW_DIR, "$name.esm")
                err = try
                    _aow_du(path, compiler)
                    nothing
                catch e
                    e
                end
                @test err isa ESM_AOW.TreeWalkError
                @test err !== nothing && err.code == "E_TREEWALK_CONSTARRAY_OOB"
                # The same through the inline-test runner.
                r = only(
                    ESM_AOW.run_inline_tests(
                        path; model_name = "M", compiler,
                        alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-12, abstol = 1.0e-14
                    )
                )
                @test r.status == ESM_AOW.ERROR
                @test occursin("E_TREEWALK_CONSTARRAY_OOB", r.message)
            end
            # The guard written in the observed's own definition protects it.
            path = joinpath(_AOW_DIR, "guard_in_definition_data.esm")
            r = only(
                ESM_AOW.run_inline_tests(
                    path; model_name = "M", compiler,
                    alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-12, abstol = 1.0e-14
                )
            )
            @test r.status == ESM_AOW.PASS
        end
    end

    @testset "observed output follows the same rule" begin
        for compiler in (:native, :interpreter)
            for name in ("guard_in_consumer_data", "guard_in_consumer_shifted")
                err = try
                    prob = ESM_AOW.esm_problem(joinpath(_AOW_DIR, "$name.esm"), (0.0, 1.0); compiler)
                    ESM_AOW.observed_field(prob, "y")
                    nothing
                catch e
                    e
                end
                @test err isa ESM_AOW.TreeWalkError
                @test err !== nothing && err.code == "E_TREEWALK_CONSTARRAY_OOB"
            end
            prob = ESM_AOW.esm_problem(joinpath(_AOW_DIR, "guard_in_definition_data.esm"), (0.0, 1.0); compiler)
            @test ESM_AOW.observed_field(prob, "y") == _AOW_Y_DEFINITION
        end
    end

    @testset "the interpreter's fill is read by nothing" begin
        path = joinpath(_AOW_DIR, "guard_in_definition_data.esm")
        native, du_native = _aow_du(path, :native)
        interp, du_interp = _aow_du(path, :interpreter)
        # The interpreter fills what the native compiler buffers, and no
        # reader gathers those buffers, so its values are the substituted ones.
        @test native.report.stats.n_mat_array_obs >= 1
        @test interp.report.stats.n_mat_array_obs == 0
        @test interp.report.stats.n_fill_only_array_obs == native.report.stats.n_mat_array_obs
        @test du_interp == [20.0, 30.0, 40.0, 0.0]
        @test reinterpret(UInt64, du_interp) == reinterpret(UInt64, du_native)
    end
end
