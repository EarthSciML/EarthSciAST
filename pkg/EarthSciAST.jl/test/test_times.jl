# What each test file costs: `runtests.jl` times every file through this module
# and reports it in up to three places.
#
#   * `ENV["ESM_TEST_TIMES"]`: a tab-separated table, one row per file, written
#     as the files finish, so a run that fails or is killed leaves its rows;
#   * `ENV["GITHUB_STEP_SUMMARY"]`: a Markdown summary, appended;
#   * the log: only the comparison with `slow_files.txt` (see `ceiling_report`).
#
# Compile time counts every thread's compilation, so it can exceed the wall time.
module TestTimes

using Test

# The wall time, in seconds, a file may take without being on the list.
const CEILING_SECONDS = 20
const SLOW_FILES = joinpath(@__DIR__, "slow_files.txt")
const SLOWEST_SHOWN = 25

struct FileTime
    group::Symbol
    file::String
    class::Symbol
    wall::Float64        # seconds, like the three below
    compile::Float64
    recompile::Float64   # the part of `compile` spent on invalidated methods
    gc::Float64
    counts::NTuple{4, Int}   # passed, failed, errored, broken
end

const COLUMNS = (
    "group", "file", "class", "wall_s", "compile_s", "recompile_s", "gc_s",
    "passed", "failed", "errored", "broken",
)

_seconds(x) = string(round(x; digits = 1))

# Only wall time spans the child process. The parent's counters and its
# process-success assertion say nothing about the checks inside the child.
_in_process(t::FileTime) = t.group !== :threaded

function _metrics(t::FileTime, counts)
    _in_process(t) || return ntuple(_ -> "N/A", 3 + length(counts))
    return (_seconds(t.compile), _seconds(t.recompile), _seconds(t.gc), counts...)
end

_row(t::FileTime) = join(
    (t.group, t.file, t.class, _seconds(t.wall), _metrics(t, t.counts)...), '\t'
)

"""
    start() -> Vector{FileTime}

Turn on compile timing, write the table's header if a table is asked for, and
return the empty record `record!` appends to.
"""
function start()
    Base.cumulative_compile_timing(true)
    path = get(ENV, "ESM_TEST_TIMES", "")
    isempty(path) || write(path, join(COLUMNS, '\t') * "\n")
    return FileTime[]
end

# Passed, failed, errored and broken, nested test sets included. Julia 1.10
# returns a tuple, later versions a struct.
function _counts(ts)
    c = Test.get_test_counts(ts)
    c isa Tuple && return (c[1] + c[5], c[2] + c[6], c[3] + c[7], c[4] + c[8])
    return (
        c.passes + c.cumulative_passes, c.fails + c.cumulative_fails,
        c.errors + c.cumulative_errors, c.broken + c.cumulative_broken,
    )
end

"""
    measure(run, group, file, class) -> (testset, FileTime)

Call `run()`, which returns the file's finished test set, and measure its cost.
"""
function measure(run, group::Symbol, file::String, class::Symbol)
    compile0 = Base.cumulative_compile_time_ns()
    gc0 = Base.gc_num()
    t0 = time_ns()
    ts = run()
    wall = (time_ns() - t0) / 1.0e9
    compile, recompile = (Base.cumulative_compile_time_ns() .- compile0) ./ 1.0e9
    gc = Base.GC_Diff(Base.gc_num(), gc0).total_time / 1.0e9
    return ts, FileTime(group, file, class, wall, compile, recompile, gc, _counts(ts))
end

"The cost of the threaded child, of which only the wall time is known."
threaded_time(wall, passed::Bool) =
    FileTime(:threaded, "threaded_checks.jl", :private, wall, 0, 0, 0, (passed, !passed, 0, 0))

"Add a file's cost to the record, and to the table if one is asked for."
function record!(times::Vector{FileTime}, t::FileTime)
    push!(times, t)
    path = get(ENV, "ESM_TEST_TIMES", "")
    isempty(path) || open(io -> println(io, _row(t)), path, "a")
    return times
end

"`measure` and `record!` in one."
function timed!(run, times::Vector{FileTime}, group::Symbol, file::String, class::Symbol)
    ts, t = measure(run, group, file, class)
    record!(times, t)
    return ts
end

"The files allowed over the ceiling, one per line; `#` starts a comment."
slow_files() = filter!(!isempty, [String(strip(first(split(l, '#')))) for l in eachline(SLOW_FILES)])

"""
    ceiling_report(times, allowed) -> Vector{String}

One line per disagreement between the run and the list: a file over the ceiling
that is not listed, and a listed file that came in under it. Informative only.
"""
function ceiling_report(times::Vector{FileTime}, allowed)
    lines = String[]
    for t in sort(times; by = t -> -t.wall)
        over, listed = t.wall > CEILING_SECONDS, t.file in allowed
        over && !listed &&
            push!(lines, "$(t.file) took $(_seconds(t.wall)) s and is not in $(basename(SLOW_FILES))")
        !over && listed &&
            push!(lines, "$(t.file) took $(_seconds(t.wall)) s and can leave $(basename(SLOW_FILES))")
    end
    return lines
end

function _summary(io::IO, times::Vector{FileTime}, ceiling)
    measured = filter(_in_process, times)
    wall = sum(t -> t.wall, times; init = 0.0)
    measured_wall, compile, gc = (
        sum(getfield.(measured, f); init = 0.0) for f in (:wall, :compile, :gc)
    )
    println(io, "### Julia test times (Julia $VERSION)\n")
    println(
        io, length(times), " files, ", round(wall / 60; digits = 1), " min cumulative process time, ",
        round(Int, 100 * compile / max(measured_wall, eps())), "% compiling, ",
        round(Int, 100 * gc / max(measured_wall, eps())), "% collecting garbage.\n"
    )
    length(measured) == length(times) ||
        println(io, "Percentages exclude threaded child checks (wall time only).\n")
    println(io, "| File | Group | Class | Wall (s) | Compile (s) | Recompile (s) | GC (s) | Tests |")
    println(io, "|---|---|---|---:|---:|---:|---:|---:|")
    for t in first(sort(times; by = t -> -t.wall), SLOWEST_SHOWN)
        println(
            io, "| `", t.file, "` | ",
            join((t.group, t.class, _seconds(t.wall), _metrics(t, (sum(t.counts),))...), " | "),
            " |"
        )
    end
    isempty(ceiling) || println(io, "\n**Ceiling of $CEILING_SECONDS s per file** (report only)\n")
    foreach(l -> println(io, "- ", l), ceiling)
    return println(io)
end

"""
    report(times; full)

Write the step summary, and compare the run with the list of slow files. The
list describes a `full` run (every group, every class) on Julia 1.11 or later,
so any other run is not compared.
"""
function report(times::Vector{FileTime}; full::Bool)
    ceiling = full && VERSION >= v"1.11" ? ceiling_report(times, slow_files()) : String[]
    isempty(ceiling) || println("\nCeiling of $CEILING_SECONDS s per test file (report only):")
    foreach(l -> println("  ", l), ceiling)
    path = get(ENV, "GITHUB_STEP_SUMMARY", "")
    isempty(path) || open(io -> _summary(io, times, ceiling), path, "a")
    return nothing
end

end # module TestTimes
