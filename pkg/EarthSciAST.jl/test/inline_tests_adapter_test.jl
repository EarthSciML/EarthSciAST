using Test
using JSON3

include("../scripts/inline_tests_adapter.jl")

@testset "Inline adapter reports each decay problem at its initial state" begin
    path = joinpath(
        @__DIR__, "../../../tests/conformance/analytic_trajectories/manifest.json"
    )
    manifest = JSON3.read(read(path, String))
    fixture = only(filter(f -> f.id == "decay", manifest.fixtures))
    for compiler in ("interpreter", "native")
        builds = run_fixture(manifest, fixture, path, compiler)["builds"]
        @test length(builds) == 2
        by_id = Dict(row["test_id"] => row for row in builds)
        for rate in (0.1, 0.5)
            row = by_id["k_$rate"]
            @test row["rhs"] == Dict("Decay.A" => -rate, "Decay.B" => rate)
            if compiler == "native"
                @test row["allocated_bytes"] === 0
                @test row["lowering"]["rules"] ==
                    ["equation Decay.A: scalar_codegen", "equation Decay.B: scalar_codegen"]
                @test row["lowering"]["parameters"] == Dict("numeric" => ["Decay.k"])
            else
                @test !haskey(row, "allocated_bytes")
                @test !haskey(row, "lowering")
            end
        end
    end
end
