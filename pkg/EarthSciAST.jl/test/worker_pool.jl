# The suite spread over worker processes: what `ESM_TEST_WORKERS=N` turns on in
# runtests.jl, through `run_in_workers`.
#
# A worker is this file run as a script. It loads the test target, then runs the
# files the runner names on its standard input. It is given one file at a time,
# so the workers share the files out by being free, without stored timings. After
# each file it saves a `FileResult` and prints `FINISHED`; the runner reads the
# worker's output up to that mark and prints it in one piece. Output that ends
# without the mark means the worker died in that file.
#
# The threaded child (threaded_checks.jl) runs beside the workers.
import Pkg
using Serialization
using Test

include("test_times.jl")
include("threaded_checks.jl")

const FINISHED = "\x1e ready for the next file \x1e\n"

struct FileResult
    testset::Test.AbstractTestSet
    time::TestTimes.FileTime
    deferred::Vector{String}   # the paths the file gave `threaded_checks`
    peak_memory::Int           # of the worker so far, in bytes
end

"What `run_in_workers` leaves for `report_file` and `report_rest`."
struct PoolResults
    files::Dict{String, Union{FileResult, String}}   # a string says why there is no result
    worker_errors::Vector{String}
    not_run::Vector{String}     # no worker was left to run these
    threaded::Vector{String}    # the paths the threaded child ran
    threaded_passed::Bool
end

# Every package of the test target is loaded before the first file runs. A
# package loaded part-way through invalidates code the earlier files compiled,
# and the later files compile it again.
function import_test_target()
    for name in Pkg.TOML.parsefile(joinpath(dirname(@__DIR__), "Project.toml"))["targets"]["test"]
        Core.eval(Main, :(import $(Symbol(name))))
    end
    return nothing
end

# ── the worker ──────────────────────────────────────────────────────────────

# Runs inside a test set of its own, which keeps a failing file from throwing,
# and leaves through `exit` because the runner reports the results.
function serve_files(results_dir::String)
    jobs = stdin
    redirect_stdin(devnull)   # a test's child process must not read the job list
    Base.cumulative_compile_timing(true)
    @testset "worker" begin
        print(FINISHED)
        while !eof(jobs)
            group, file, class = split(readline(jobs), '\t')
            deferred = String[]
            testset, time = TestTimes.measure(Symbol(group), String(file), Symbol(class)) do
                run_file(String(file), deferred)
            end
            serialize(
                joinpath(results_dir, file), FileResult(testset, time, deferred, Sys.maxrss())
            )
            flush(stderr)
            print(FINISHED)
        end
        exit(0)
    end
    return nothing
end

"Run one file of the suite in a test set named after it, and return the test set."
function run_file(file::String, deferred::Vector{String})
    return @testset "$file" begin
        include_in_fresh_module(joinpath(@__DIR__, file); deferred)
    end
end

# ── the runner ──────────────────────────────────────────────────────────────

# A child's output, standard error included, on one pipe the runner reads.
function _start(cmd::Cmd; stdin = devnull)
    output = Pipe()
    process = run(pipeline(ignorestatus(cmd); stdin, stdout = output, stderr = output); wait = false)
    close(output.in)
    return process, output
end

_ending(p::Base.Process) = p.termsignal == 0 ? "exit code $(p.exitcode)" : "signal $(p.termsignal)"

# One write, so that no other output lands inside the block.
function _print_block(title, output)
    print(string("── ", title, "\n", output, isempty(output) || endswith(output, '\n') ? "" : "\n"))
    return flush(stdout)
end

function _worker_cmd(results_dir::String)
    interactive = Threads.nthreads(:interactive)
    threads = string(Threads.nthreads(:default), interactive > 0 ? ",$interactive" : "")
    return child_cmd(joinpath(@__DIR__, "worker_pool.jl"), [results_dir]; threads)
end

# The worker's output up to `FINISHED`, and whether the mark came.
function _read_block(output)
    text = readuntil(output, FINISHED; keep = true)
    return chopsuffix(text, FINISHED), endswith(text, FINISHED)
end

# Start a worker and give it files from `queue` until there are none, or it dies.
function _drive_worker!(files, worker_errors, times, queue, id::Int, results_dir::String)
    start = time()
    jobs = Pipe()
    process, output = _start(_worker_cmd(results_dir); stdin = jobs)
    close(jobs.out)
    text, alive = _read_block(output)
    _print_block("worker $id: starting", text)
    started = alive
    loaded = time()
    count, peak_memory = 0, 0
    while alive && !isempty(queue)
        job = popfirst!(queue)
        try
            println(jobs, join(job, '\t'))
        catch e
            e isa Base.IOError || rethrow()   # it died between files: the read below sees the end
        end
        text, alive = _read_block(output)
        _print_block("worker $id: $(job.file)", text)
        if alive
            result = deserialize(joinpath(results_dir, job.file))::FileResult
            TestTimes.record!(times, result.time)
            files[job.file] = result
            count, peak_memory = count + 1, result.peak_memory
        else
            wait(process)
            files[job.file] = "worker $id died ($(_ending(process))) while running $(job.file)"
            println(files[job.file])
        end
    end
    close(jobs)
    tail = read(output, String)
    isempty(tail) || _print_block("worker $id: shutdown", tail)
    wait(process)
    # A missing completion mark after startup was already charged to a file.
    if !started || (alive && !success(process))
        phase = started ? "shutdown" : "startup"
        push!(worker_errors, "worker $id died during $phase ($(_ending(process)))")
    end
    println(
        "── worker $id: loaded in $(round(Int, loaded - start)) s, ran $count files in ",
        "$(round(Int, time() - loaded)) s, peak memory $(round(peak_memory / 2^30; digits = 1)) GiB"
    )
    return nothing
end

# Run the threaded child on `paths` and return whether it passed.
function _drive_threaded_child(times, paths::Vector{String})
    isempty(paths) && return true
    start = time()
    process, output = _start(threaded_child_cmd(paths))
    text = read(output, String)
    wait(process)
    passed = success(process)
    TestTimes.record!(times, TestTimes.threaded_time(time() - start, passed))
    _print_block("threaded_checks.jl ($(_ending(process)))", text)
    return passed
end

# The files that call `threaded_checks`, found in their text because the child
# starts before any of them has run.
_has_threaded_checks(path::String) = occursin("threaded_checks(@__FILE__)", read(path, String))

"""
    run_in_workers(jobs, n, times) -> PoolResults

Run every file of `jobs`, a list of `(; group, file, class)`, on `n` worker
processes and record what each cost in `times`. The files of slow_files.txt go
first, so that no worker is left with a long one at the end.
"""
function run_in_workers(jobs::Vector, n::Int, times::Vector{TestTimes.FileTime})
    Pkg.precompile()   # here, once, if the environment needs it: not in every worker
    slow = TestTimes.slow_files()
    queue = sort(jobs; by = job -> !(job.file in slow))
    files = Dict{String, Union{FileResult, String}}()
    worker_errors = String[]
    threaded = filter!(_has_threaded_checks, [joinpath(@__DIR__, job.file) for job in jobs])
    passed = mktempdir() do results_dir
        child = @async _drive_threaded_child(times, threaded)
        @sync for id in 1:n
            @async _drive_worker!(files, worker_errors, times, queue, id, results_dir)
        end
        fetch(child)
    end
    for (file, result) in files
        result isa FileResult && !issubset(result.deferred, threaded) || continue
        files[file] = "$file must spell its call `threaded_checks(@__FILE__)`: its threaded checks did not run"
    end
    return PoolResults(files, worker_errors, [job.file for job in queue], threaded, passed)
end

"Put the results of `file` in the current test set, or an error if there are none."
function report_file(pool::PoolResults, file::String)
    result = get(pool.files, file, nothing)
    result isa FileResult && return Test.record(Test.get_testset(), result.testset)
    result === nothing && return nothing   # `report_rest` names it
    return @testset "$file" begin
        error(result)
    end
end

"Report failures outside individual files."
function report_rest(pool::PoolResults)
    for message in pool.worker_errors
        @testset "worker process" begin
            error(message)
        end
    end
    isempty(pool.not_run) || @testset "files that did not run" begin
        error("every worker died before these files ran: $(join(pool.not_run, ", "))")
    end
    isempty(pool.threaded) || @testset "$(threaded_title(pool.threaded))" begin
        @test pool.threaded_passed
    end
    return nothing
end

if @__MODULE__() === Main && abspath(PROGRAM_FILE) == @__FILE__
    import_test_target()
    serve_files(only(ARGS))
end
