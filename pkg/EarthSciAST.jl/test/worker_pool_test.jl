using Test

@testset "worker pool" begin
    mktempdir() do root
        # Exercise the real scripts with a minimal test target, so the synthetic
        # workers need only the standard library.
        write(
            joinpath(root, "Project.toml"), """
            [extras]
            Test = "8dfed614-e22c-5e08-85e1-65c5234f0b40"
            [targets]
            test = ["Test"]
            """
        )
        dir = mkdir(joinpath(root, "test"))
        for file in ("worker_pool.jl", "threaded_checks.jl", "test_times.jl", "slow_files.txt")
            cp(joinpath(@__DIR__, file), joinpath(dir, file))
        end
        for (file, body) in (
                "pass.jl" => "@test true",
                "next.jl" => "@test true",
                "fail.jl" => "@test false",
                "stop.jl" => "exit(7)",
                "late.jl" => "atexit(() -> exit(8))\n@test true",
            )
            write(
                joinpath(dir, file), """
                using Test
                open(@__FILE__() * ".log", "a") do io
                    println(io, "ran")
                end
                $body
                """
            )
        end
        driver = joinpath(dir, "driver.jl")
        write(
            driver, raw"""
            include("worker_pool.jl")
            jobs = [(; group = :contract, file, class = :contract) for file in ARGS[2:end]]
            times = TestTimes.FileTime[]
            pool = run_in_workers(jobs, parse(Int, ARGS[1]), times)
            @testset "parent" begin
                for job in jobs
                    report_file(pool, job.file)
                end
                report_rest(pool)
            end
            """
        )
        function check_failure(n, files...)
            cmd = `$(Base.julia_cmd()) --startup-file=no --project=$root --compile=min -O0 $driver $n $files`
            output = IOBuffer()
            process = run(
                pipeline(
                    ignorestatus(addenv(cmd, "ESM_TEST_TIMES" => ""));
                    stdout = output, stderr = output
                )
            )
            @test !success(process)
            return String(take!(output))
        end

        mixed = check_failure(2, "pass.jl", "fail.jl", "next.jl")
        @test occursin("Test Failed", mixed)
        for file in ("pass.jl", "fail.jl", "next.jl")
            @test readlines(joinpath(dir, file * ".log")) == ["ran"]
        end

        late = check_failure(1, "late.jl")
        @test occursin("shutdown (exit code 8)", late)

        stopped = check_failure(1, "stop.jl", "pass.jl")
        @test occursin("died (exit code 7) while running stop.jl", stopped)
        @test !occursin("died during", stopped)
        @test occursin("every worker died before these files ran: pass.jl", stopped)
        @test readlines(joinpath(dir, "pass.jl.log")) == ["ran"]

        # Stop the worker before its first readiness mark, with no pending
        # files that could independently fail the parent.
        worker = joinpath(dir, "worker_pool.jl")
        write(worker, "abspath(PROGRAM_FILE) == @__FILE__() && exit(9)\n", read(worker, String))
        startup = check_failure(1)
        @test occursin("startup (exit code 9)", startup)
    end
end
