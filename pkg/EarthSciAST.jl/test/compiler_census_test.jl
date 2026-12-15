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

@testset "census repairs an interrupted shard write" begin
    mktempdir() do dir
        log = joinpath(dir, "census.jsonl.shard1")
        worker = joinpath(dir, "worker.jl")
        marker(i) = _jline(Dict("at" => floor(Int, time()), "index" => i, "marker" => "start", "path" => "doc$i.esm"))
        result(i) = _jline(Dict("index" => i, "status" => "ok", "tiers" => Dict("α\"{" => 1)))
        writes = (marker(1) * "\n" * result(1), marker(2) * "\n" * chop(result(2)))
        write(
            worker, """
            _, _, log, from, _ = ARGS
            open(log, "a") do io
                print(io, $(repr(writes))[parse(Int, from)])
            end
            exit(1)
            """
        )
        run_shard(joinpath(dir, "manifest.txt"), log, 1, 2, 180, worker, dir)

        records = filter(ln -> !occursin("\"marker\":\"start\"", ln), readlines(log))
        @test records == [
            result(1),
            _jline(
                Dict{String, Any}(
                    "index" => 2, "path" => "doc2.esm", "status" => "crashed", "ok" => false,
                    "error_type" => "worker died (likely OOM)", "n_interp_at_rhs" => 0,
                    "percell_build" => 0, "build_seconds" => 180.0
                )
            ),
        ]
    end
end
