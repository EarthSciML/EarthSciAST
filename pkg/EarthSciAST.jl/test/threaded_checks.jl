# Test files whose checks need more than one Julia thread, and the one child
# process that runs them.
#
# The suite's own process has one thread. A file with threaded checks includes
# this file and splits in two:
#
#     if in_threaded_child()
#         # the threaded checks
#     else
#         # everything else, then
#         threaded_checks(@__FILE__)
#     end
#
# Standalone, `threaded_checks` runs the file again in a child process with
# `THREADED_CHECK_THREADS` threads. Under runtests.jl it defers: the runner runs
# every deferred file in ONE such child at the end, because a child compiles
# everything it touches from scratch.
using Test

const THREADED_CHECK_THREADS = 4

in_threaded_child() = get(ENV, "ESM_THREADED_CHILD", "") == "1"

"""
    include_in_fresh_module(path; deferred = nothing)

Include a test file in a module of its own, so a helper one file defines cannot
shadow another's. `module … end` gives it its own `include` and `eval`, which
`Module()` would not. `deferred` collects the paths `threaded_checks` is given.
"""
function include_in_fresh_module(path::String; deferred::Union{Nothing, Vector{String}} = nothing)
    name = Symbol("Test_", replace(splitext(basename(path))[1], r"[^A-Za-z0-9_]" => "_"))
    m = Core.eval(Main, Expr(:module, true, name, Expr(:block)))
    deferred === nothing || Core.eval(m, :(const DEFERRED_THREADED_CHECKS = $deferred))
    return Base.include(m, path)
end

function threaded_checks(path::String)
    in_threaded_child() && error("$(basename(path)) asks for a threaded child from inside it")
    if isdefined(@__MODULE__, :DEFERRED_THREADED_CHECKS)
        push!(getfield(@__MODULE__, :DEFERRED_THREADED_CHECKS), path)
    else
        run_threaded_child([path])
    end
    return nothing
end

# The child starts from the caller's environment without its `ESS_*` tuning, so
# each file sets the tuning its checks need.
function run_threaded_child(paths::Vector{String})
    env = filter(kv -> !startswith(first(kv), "ESS_"), Dict(ENV))
    env["ESM_THREADED_CHILD"] = "1"
    env["JULIA_PROJECT"] = Base.active_project()
    script = joinpath(@__DIR__, "threaded_checks.jl")
    cmd = `$(Base.julia_cmd()) --startup-file=no -t $THREADED_CHECK_THREADS $script $paths`
    proc = run(pipeline(ignorestatus(setenv(cmd, env)); stdout = stdout, stderr = stderr))
    @test success(proc)
    return nothing
end

if @__MODULE__() === Main && abspath(PROGRAM_FILE) == @__FILE__
    @testset verbose = true "threaded checks (child, $(Threads.nthreads()) threads)" begin
        @test Threads.nthreads() == THREADED_CHECK_THREADS
        for path in ARGS
            @testset "$(basename(path))" begin
                include_in_fresh_module(path)
            end
        end
    end
end
