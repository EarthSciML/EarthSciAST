# A gather at a subscript known only at run time reads the nearest integer,
# halves away from zero (Rust's `f64::round`), and a non-finite subscript lies
# outside the array, where a state gather reads its zero ghost
# (tests/conformance/runtime_gather_rounding/). Every run-time subscript reads
# through `_runtime_sub`, which these tests pin directly, including the
# negative halves no gather can tell apart.

using Test
using JSON3
using EarthSciAST
import OrdinaryDiffEqTsit5

include("testutils.jl")  # conformance_manifest

@testset "_runtime_sub: halves away from zero, non-finite saturated" begin
    R = EarthSciAST._runtime_sub
    @test R(0.5) == 1
    @test R(1.5) == 2
    @test R(2.5) == 3
    @test R(-0.5) == -1
    @test R(-1.5) == -2
    @test R(-2.5) == -3
    @test R(0.49999999999999994) == 0
    @test R(1.4999999999999998) == 1
    @test R(3.0) == 3
    @test R(-3.0) == -3
    @test R(Inf) == typemax(Int)
    @test R(-Inf) == typemin(Int)
    @test R(NaN) == 0
    @test R(1.0e19) == typemax(Int)
    @test R(-1.0e19) == typemin(Int)
    @test R(Float32(2.5)) == 3
    @test (@allocated R(2.5)) == 0
end

@testset "Conformance: runtime_gather_rounding" begin
    dir, manifest = conformance_manifest("runtime_gather_rounding"; bindings = ("julia", "rust"))
    @test String(manifest.reference_binding) == "julia"
    for fixture in manifest.fixtures
        golden = JSON3.read(read(joinpath(dir, String(fixture.golden)), String))
        for compiler in (:interpreter, :native)
            @testset "$(fixture.id) / $compiler" begin
                results = run_inline_tests(
                    joinpath(dir, String(fixture.path));
                    model_name = String(fixture.model), alg = OrdinaryDiffEqTsit5.Tsit5(),
                    reltol = 1.0e-12, abstol = 1.0e-14, compiler
                )
                @test length(results) == length(golden.assertions)
                by_idx = Dict(r.assertion_idx => r for r in results)
                for g in golden.assertions
                    r = by_idx[Int(g.assertion_idx)]
                    @test r.passed
                    @test r.variable == String(g.variable)
                    @test r.actual == Float64(g.actual)
                end
            end
        end
    end
end
