using Test
include("run_bench.jl")

@testset "comparison requires a usable metric" begin
    mktemp() do path, io
        write(io, """{"fixtures":{"other":{"build_s":1}}}""")
        close(io)
        results = Dict("proxy27" => Dict("build_s" => 1))
        @test_throws "comparison unavailable" compare_results(results, path)
        results["other"] = Dict("build_s" => 1)
        @test isempty(compare_results(results, path))
    end
end
