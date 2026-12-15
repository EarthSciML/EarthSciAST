using Test

include("../scripts/compiler_census.jl")

@testset "census progress on a resumed shard" begin
    mktempdir() do dir
        log = joinpath(dir, "census.jsonl.shard1")
        write(
            log,
            "{\"at\":1,\"index\":1,\"marker\":\"start\",\"path\":\"retry.esm\"}\n" *
                "{\"index\":1,\"status\":\"timeout\"}\n"
        )
        offset = filesize(log)
        @test _worker_progress(log, offset) === nothing

        open(log, "a") do io
            println(io, "{\"at\":2,\"index\":1,\"marker\":\"start\",\"path\":\"retry.esm\"}")
        end
        @test _worker_progress(log, offset) == (; index = 1, path = "retry.esm", at = 2.0, done = false)

        open(log, "a") do io
            print(io, "{\"index\":1,\"status\":\"ok\"}")
            flush(io)
            @test !_worker_progress(log, offset).done
            println(io)
        end
        @test _worker_progress(log, offset).done
    end
end
