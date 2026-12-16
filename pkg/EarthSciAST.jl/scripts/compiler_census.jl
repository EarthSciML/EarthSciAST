#!/usr/bin/env julia
#
# compiler_census.jl — which tier does every equation of every corpus document
# land on, and does any kernel still walk the tree per cell at RHS-call time?
#
# The `native` compiler refuses a document whose RHS still runs
# `_run_acc_kernel!` (the per-cell interpreter), so the census separates two
# things a cascade tally alone conflates:
#
#   * per-cell BUILD  — `:percell_loop` / `:percell_acc` / `:percell_disabled`.
#     The faq equation declined every whole-array tier and was scalarized one
#     output cell at a time. That is a BUILD-time fact; the resulting access
#     kernels are then offered to the codegen tier.
#   * codegen decline — `codegen_decline_<reason>`. The
#     RuntimeGeneratedFunction emission declined that kernel. THESE are the
#     kernels in `_KernelSection.kernels`, the ones `_run_acc_kernel!` walks
#     per cell on every RHS call, under every element type. This count is the
#     census's headline.
#
# Every build names its compiler: `--compiler native` (the default) or
# `--compiler interpreter`, carried to the worker processes as the
# `CENSUS_COMPILER` environment variable. The native-coverage ledger
# (tests/conformance/native_coverage/) is read off one sweep under each.
#
# Usage
# -----
#   # one document, one JSON object on stdout (prefixed `##CENSUS##`)
#   CENSUS_COMPILER=native julia --project=pkg/EarthSciAST.jl/scripts/compiler_agreement_env \
#         pkg/EarthSciAST.jl/scripts/compiler_census.jl --one path/to/doc.esm
#
#   # a whole corpus: a manifest of .esm paths, one per line, JSON lines out
#   julia --project=pkg/EarthSciAST.jl/scripts/compiler_agreement_env \
#         pkg/EarthSciAST.jl/scripts/compiler_census.jl \
#         --manifest manifest.txt --out census.jsonl --compiler native \
#         --jobs 4 --timeout 180 [--project <env>]
#
# `--project` is the environment the workers run in (default: the one the
# driver was started with). It needs EarthSciAST and the SciML packages
# `esm_problem` builds with, which `scripts/compiler_agreement_env` carries.
#
# After a successful `esm_problem` build the census also calls `f!` twice on
# `u0`, so a missing evaluation rule that only fires at call time shows up as
# `rhs_ok = false` rather than as a clean build.
#
# The driver shards the manifest across `--jobs` WORKER processes. A worker
# loads EarthSciAST once and then builds documents one at a time, so the
# package load cost is paid `--jobs` times rather than once per document. The
# driver watches each worker's output file and SIGKILLs a worker whose current
# document has run past `--timeout` seconds, or that dies on its own (an
# out-of-memory build kills the process, it does not throw): the offending
# document is recorded with `status = "timeout"` / `"crashed"` and the worker
# is restarted at the next index. One pathological document therefore costs one
# worker restart, not the run.
#
# `--resume` keeps whatever is already in the output file and skips those paths.

using Dates
using Logging

# ─────────────────────────────────────────────────────────────────────────────
# Minimal JSON writer. The census must not depend on a JSON package being in
# the environment the build under test uses.
# ─────────────────────────────────────────────────────────────────────────────
_jesc(s) = sprint() do io
    for c in s
        c == '"' ? print(io, "\\\"") :
            c == '\\' ? print(io, "\\\\") :
            c == '\n' ? print(io, "\\n") :
            c == '\r' ? print(io, "\\r") :
            c == '\t' ? print(io, "\\t") :
            c < ' ' ? print(io, "\\u", lpad(string(UInt16(c), base = 16), 4, '0')) :
            print(io, c)
    end
end

_jval(x::AbstractString) = "\"" * _jesc(String(x)) * "\""
_jval(x::Symbol) = _jval(String(x))
_jval(x::Bool) = x ? "true" : "false"
_jval(x::Integer) = string(x)
_jval(x::AbstractFloat) = isfinite(x) ? string(round(x; digits = 4)) : "null"
_jval(::Nothing) = "null"
_jval(x::AbstractVector) = "[" * join((_jval(v) for v in x), ",") * "]"
_jval(x::AbstractDict) = "{" *
    join(("$(_jval(String(k))):$(_jval(v))" for (k, v) in sort!(collect(x); by = first)), ",") *
    "}"

_jline(d::AbstractDict) = _jval(d)

# ─────────────────────────────────────────────────────────────────────────────
# One document.
# ─────────────────────────────────────────────────────────────────────────────

# Load the package under test and hand back the module. `using` is only legal at
# top level, so it goes through `@eval Main`; the binding it creates is newer
# than this function's world age, which is what `invokelatest` steps over.
function _load_esm()
    @eval Main using EarthSciAST
    return Base.invokelatest(getfield, Main, :EarthSciAST)
end

# The keys that mean "an equation was scalarized per output cell at BUILD".
const PERCELL_BUILD_KEYS = ("percell_loop", "percell_acc", "percell_disabled")

"""
    _census_one(M, path) -> Dict

Build `path` through `M` (the loaded `EarthSciAST` module) and report what the
cascade did. Never throws: every failure is a record. Whatever the build writes
to stderr is captured — including the `@info` the affine fallback logs, which is
why a fresh `ConsoleLogger` is installed over the same file.
"""
_census_compiler() = Symbol(get(ENV, "CENSUS_COMPILER", "native"))

function _census_one(M, path::AbstractString)
    CENSUS_COMPILER = _census_compiler()
    rec = Dict{String, Any}("path" => String(path), "compiler" => String(CENSUS_COMPILER))
    err1_code = nothing; err1_msg = nothing; err1_type = nothing
    rhs_ok = nothing; rhs_err = nothing; rhs_first = nothing; rhs_second = nothing
    tiers = nothing; nstate = nothing
    # A real FILE, not an `IOBuffer`: `redirect_stderr` rewires the process file
    # descriptor and only accepts an `IOStream`/`Pipe`/TTY, so an in-memory
    # buffer cannot receive what the build writes to `stderr`.
    errpath = tempname() * ".esscensus.err"
    errio = open(errpath, "w")
    entry = nothing
    ok = false
    t_build = 0.0
    err_type = nothing
    err_code = nothing
    err_msg = nothing

    t0 = time()
    _, counts = M.Internal.counting() do
        try
            redirect_stderr(errio) do
                with_logger(ConsoleLogger(errio)) do
                    # Front door first: `esm_problem` flattens, resolves coupling and
                    # runs the same tree-walk build, so it exercises the cascade the
                    # way a simulation does. `tspan` is the only argument it needs
                    # that a document does not carry.
                    try
                        prob = M.esm_problem(String(path), (0.0, 1.0); compiler = CENSUS_COMPILER)
                        entry = "esm_problem"
                        ok = true
                        try
                            tiers = Dict{String, Int}(String(k) => v for (k, v) in M.tier_histogram(M.compiler_report(prob)))
                        catch
                        end
                        nstate = length(prob.u0)
                        try
                            du = similar(prob.u0); fill!(du, 0.0)
                            t1 = time(); prob.f!(du, copy(prob.u0), prob.p, prob.tspan[1]); rhs_first = time() - t1
                            t1 = time(); prob.f!(du, copy(prob.u0), prob.p, prob.tspan[1]); rhs_second = time() - t1
                            rhs_ok = true
                        catch er
                            # A stack overflow or an out-of-memory error in the
                            # right-hand side is that call failing, and is recorded
                            # as such; only an interrupt stops the census.
                            er isa InterruptException && rethrow()
                            rhs_ok = false
                            rhs_err = first(sprint(showerror, er), 400)
                        end
                    catch e1
                        M._is_resource_error(e1) && rethrow()
                        err1_type = string(typeof(e1))
                        err1_code = hasproperty(e1, :code) ? string(getproperty(e1, :code)) : nothing
                        err1_msg = first(sprint(showerror, e1), 600)
                        # A document `esm_problem` refuses for want of providers or
                        # metaparameters still reaches the tree-walk build through
                        # the internal build entry.
                        M.Internal.build(String(path); compiler = CENSUS_COMPILER)
                        entry = "Internal.build"
                        ok = true
                    end
                end
            end
        catch err
            err_type = string(typeof(err))
            err_code = hasproperty(err, :code) ? string(getproperty(err, :code)) : nothing
            err_msg = first(sprint(showerror, err), 600)
        end
    end
    t_build = time() - t0
    close(errio)

    tally = Dict{String, Int}(String(k) => v for (k, v) in counts)

    percell_build = sum(get(tally, k, 0) for k in PERCELL_BUILD_KEYS)
    cg_decl = Dict{String, Int}()
    for (k, v) in tally
        if startswith(k, "codegen_decline_")
            cg_decl[k[(length("codegen_decline_") + 1):end]] = v
        end
    end

    debug = String[]
    try
        for ln in eachline(errpath)
            (
                occursin("[ess-", ln) || occursin("affine stencil fallback", ln) ||
                    occursin("DECLINED", ln)
            ) && push!(debug, first(ln, 300))
        end
    finally
        rm(errpath; force = true)
    end

    rec["esm_problem_error_type"] = err1_type
    rec["esm_problem_error_code"] = err1_code
    rec["esm_problem_error_message"] = err1_msg
    rec["rhs_ok"] = rhs_ok
    rec["rhs_error"] = rhs_err
    rec["rhs_first_s"] = rhs_first
    rec["rhs_second_s"] = rhs_second
    rec["tiers"] = tiers === nothing ? nothing : tiers
    rec["nstate"] = nstate
    rec["entry"] = entry
    rec["ok"] = ok
    rec["build_seconds"] = t_build
    rec["error_type"] = err_type
    rec["error_code"] = err_code
    rec["error_message"] = first(something(err_msg, ""), 600)
    rec["tally"] = tally
    rec["percell_build"] = percell_build
    rec["codegen_kernels"] = get(tally, "codegen_kernel", 0)
    rec["codegen_declines"] = cg_decl
    rec["n_codegen_decline"] = isempty(cg_decl) ? 0 : sum(values(cg_decl))
    # THE headline: kernels the emission did not cover —
    # `_run_acc_kernel!` walks these per cell on every RHS call.
    rec["n_interp_at_rhs"] = rec["n_codegen_decline"]
    # The whole-array contraction tier. Its nest is EMITTED (array_contraction.jl),
    # so an equation landing here carries no tree walk at RHS-call time; it is
    # counted separately anyway because it is a different unit — these are
    # equations, `n_interp_at_rhs` counts kernels — and because it is the tier
    # whose reach the census exists to measure.
    rec["n_array_contraction"] = get(tally, "array_contraction_codegen", 0)
    # Per-cell at BUILD only: the equation was scalarized per output cell during
    # construction and the resulting kernels then compiled, so the RHS-call path
    # carries no tree walk from it. This is the distinction a raw
    # `:percell_acc` count hides.
    rec["percell_build_only"] = (
            rec["n_interp_at_rhs"] == 0 &&
            rec["n_array_contraction"] == 0
        ) ?
        percell_build : 0
    rec["debug"] = first(debug, 40)
    rec["status"] = ok ? "ok" : "build_error"
    return rec
end

# A trivial in-memory document, built once per worker before any real one. The
# first `esm_problem` call in a process loads the simulate extension and JITs
# the whole front door — minutes of work that would otherwise be charged to
# (and would time out) whichever document happened to be first in the shard.
# Embedded rather than read from `tests/` so the warm-up cannot itself be the
# pathological document, and so the script works from any working directory.
const WARMUP_DOC = Dict{String, Any}(
    "esm" => "1.0.0",
    "metadata" => Dict{String, Any}(
        "name" => "CensusWarmup",
        "description" => "Scalar decay, built once per worker to pay the front door's JIT.",
        "authors" => ["EarthSciAST Authors and Contributors"],
        "created" => "2026-09-21T00:00:00Z"
    ),
    "models" => Dict{String, Any}(
        "Warmup" => Dict{String, Any}(
            "variables" => Dict{String, Any}(
                "x" => Dict{String, Any}(
                    "type" => "unknown", "units" => "mol/mol",
                    "default" => 1.0e-6
                ),
                "k" => Dict{String, Any}(
                    "type" => "parameter", "units" => "1/s",
                    "default" => 0.01
                )
            ),
            "equations" => [
                Dict{String, Any}(
                    "lhs" => Dict{String, Any}("op" => "D", "args" => ["x"], "wrt" => "t"),
                    "rhs" => Dict{String, Any}(
                        "op" => "*",
                        "args" => [Dict{String, Any}("op" => "-", "args" => ["k"]), "x"]
                    )
                ),
            ]
        )
    )
)

function _warmup(M)
    try
        M.esm_problem(WARMUP_DOC, (0.0, 1.0); compiler = _census_compiler())
    catch err
        println(
            stderr, "warm-up failed (continuing): ",
            first(sprint(showerror, err), 200)
        )
    end
    return nothing
end

# ─────────────────────────────────────────────────────────────────────────────
# Worker: load the package once, then walk a shard of the manifest.
# ─────────────────────────────────────────────────────────────────────────────
function run_worker(manifest::String, outpath::String, from::Int, to::Int)
    M = _load_esm()
    Base.invokelatest(_warmup, M)
    paths = readlines(manifest)
    open(outpath, "a") do io
        for i in from:min(to, length(paths))
            p = strip(paths[i])
            isempty(p) && continue
            # Progress marker FIRST: the driver reads it to know which document
            # is in flight, so a worker killed mid-build can be attributed.
            println(
                io, _jline(
                    Dict{String, Any}(
                        "marker" => "start", "index" => i, "path" => p,
                        # WHOLE seconds: a `Float64` epoch prints as `1.7584e9`, and the
                        # driver's `[0-9.]+` timestamp pattern would read that as
                        # `1.7584` — an age of half a century, so it would kill the
                        # worker on its first poll.
                        "at" => floor(Int, time())
                    )
                )
            )
            flush(io)
            # `invokelatest`: the package was loaded by `_load_esm` AFTER this
            # function's world age, so every call into it needs the current world.
            rec = Base.invokelatest(_census_one, M, p)
            rec["index"] = i
            println(io, _jline(rec))
            flush(io)
            if rec["build_seconds"] >= 10
                println(stderr, "slow build: ", round(rec["build_seconds"]; digits = 1), " s: ", p)
            end
        end
    end
    println(stderr, "worker $from:$to done")
    return 0
end

# ─────────────────────────────────────────────────────────────────────────────
# Driver.
# ─────────────────────────────────────────────────────────────────────────────
# With no worker writing, restore the line boundary before reading or appending.
function _repair_shard_tail(f::String)
    isfile(f) || return
    open(f, "r+") do io
        size = filesize(io)
        size == 0 && return
        seek(io, size - 1)
        read(io, UInt8) == UInt8('\n') && return

        seekstart(io)
        tail = last(eachline(io; keep = true))
        # The tail is a prefix of a _jline object. Find its outer closing
        # brace, ignoring braces and escaped quotes inside strings.
        if startswith(tail, '{') && endswith(tail, '}')
            depth = 0
            quoted = false
            chars = Iterators.Stateful(tail)
            for c in chars
                if quoted && c == '\\'
                    popfirst!(chars)
                elseif c == '"'
                    quoted = !quoted
                elseif !quoted && c == '{'
                    depth += 1
                elseif !quoted && c == '}'
                    depth -= 1
                end
            end
            if depth == 0
                seekend(io)
                println(io)
                return
            end
        end
        truncate(io, size - ncodeunits(tail))
    end
    return
end

# Read the latest start and its completion from this worker's part of the log.
function _worker_progress(f::String, offset::Int)
    isfile(f) || return nothing
    return open(f) do io
        seek(io, offset)
        completed = nothing
        for ln in Iterators.reverse(eachline(io; keep = true))
            endswith(ln, '\n') || continue
            i = match(r"\"index\":(\d+)", ln)
            i === nothing && continue
            index = parse(Int, i.captures[1])
            if !occursin("\"marker\":\"start\"", ln)
                completed = index
                continue
            end
            a = match(r"\"at\":([0-9.]+)", ln)
            p = match(r"\"path\":\"([^\"]*)\"", ln)
            (a === nothing || p === nothing) && continue
            return (; index, path = p.captures[1], at = parse(Float64, a.captures[1]), done = completed == index)
        end
        return nothing
    end
end

function run_shard(
        manifest::String, shard_out::String, from::Int, to::Int,
        timeout_s::Int, script::String, project::String
    )
    i = from
    next_progress = time() + 60
    _repair_shard_tail(shard_out)
    while i <= to
        offset = isfile(shard_out) ? filesize(shard_out) : 0
        cmd = Cmd(`$(Base.julia_cmd()) --project=$project --threads=2 $script
                   --worker $manifest $shard_out $i $to`)
        proc = run(
            pipeline(
                cmd; stdout = shard_out * ".out",
                stderr = shard_out * ".err", append = true
            );
            wait = false
        )
        killed_at = nothing
        while process_running(proc)
            sleep(2)
            st = _worker_progress(shard_out, offset)
            now = time()
            if now >= next_progress
                current = st === nothing ? "starting worker at document $i" :
                    "last started document $(st.index) ($(st.path), $(round(Int, now - st.at)) s ago)"
                println(stderr, "census $(_census_compiler()) shard $from:$to: $current")
                next_progress = now + 60
            end
            if st !== nothing && !st.done && now - st.at > timeout_s
                killed_at = st
                kill(proc, Base.SIGKILL)
                sleep(1)
                break
            end
        end
        wait(proc)
        _repair_shard_tail(shard_out)
        st = _worker_progress(shard_out, offset)
        if st === nothing
            # The worker died before it even started a document (a load
            # failure); nothing more this shard can do.
            open(shard_out, "a") do io
                println(
                    io, _jline(
                        Dict{String, Any}(
                            "index" => i, "path" => "", "status" => "worker_load_failure",
                            "ok" => false, "n_interp_at_rhs" => 0, "percell_build" => 0
                        )
                    )
                )
            end
            return
        end
        if st.done
            # Clean finish of the last started document. Either the shard is
            # complete or the worker exited for another reason; continue after it.
            i = st.index + 1
            i > to && return
            process_exited(proc) && proc.exitcode == 0 && return
        else
            # The in-flight document killed the worker.
            open(shard_out, "a") do io
                println(
                    io, _jline(
                        Dict{String, Any}(
                            "index" => st.index, "path" => st.path,
                            "status" => killed_at === nothing ? "crashed" : "timeout",
                            "ok" => false, "error_type" =>
                                killed_at === nothing ? "worker died (likely OOM)" :
                                "exceeded $(timeout_s)s",
                            "n_interp_at_rhs" => 0, "percell_build" => 0,
                            "build_seconds" => Float64(timeout_s)
                        )
                    )
                )
            end
            i = st.index + 1
        end
    end
    return
end

function run_driver(
        manifest::String, out::String; jobs::Int = 4,
        timeout_s::Int = 180, resume::Bool = false,
        project::String = Base.active_project()
    )
    script = abspath(@__FILE__)
    n = count(!isempty, strip.(readlines(manifest)))
    per = cld(n, jobs)
    shards = String[]
    @sync for j in 1:jobs
        from = (j - 1) * per + 1
        to = min(j * per, n)
        from > to && continue
        so = out * ".shard$j"
        push!(shards, so)
        resume || (isfile(so) && rm(so))
        @async run_shard(manifest, so, from, to, timeout_s, script, project)
    end
    open(out, "w") do io
        for so in shards, ln in eachline(so)
            occursin("\"marker\":\"start\"", ln) || println(io, ln)
        end
    end
    return println("census: $n documents -> $out")
end

# ─────────────────────────────────────────────────────────────────────────────
function main(args)
    if !isempty(args) && args[1] == "--worker"
        return run_worker(args[2], args[3], parse(Int, args[4]), parse(Int, args[5]))
    end
    if !isempty(args) && args[1] == "--one"
        M = _load_esm()
        Base.invokelatest(_warmup, M)
        println("##CENSUS## " * _jline(Base.invokelatest(_census_one, M, args[2])))
        return 0
    end
    manifest = out = nothing
    project = Base.active_project()
    jobs, timeout_s, resume = 4, 180, false
    i = 1
    while i <= length(args)
        a = args[i]
        a == "--manifest" ? (manifest = args[i + 1]; i += 2) :
            a == "--out" ? (out = args[i + 1]; i += 2) :
            a == "--jobs" ? (jobs = parse(Int, args[i + 1]); i += 2) :
            a == "--timeout" ? (timeout_s = parse(Int, args[i + 1]); i += 2) :
            a == "--resume" ? (resume = true; i += 1) :
            a == "--project" ? (project = abspath(args[i + 1]); i += 2) :
            a == "--compiler" ? (ENV["CENSUS_COMPILER"] = args[i + 1]; i += 2) :
            error("compiler_census.jl: unknown argument '$a'")
    end
    (manifest === nothing || out === nothing) &&
        error("compiler_census.jl: --manifest and --out are required")
    run_driver(
        manifest, out; jobs = jobs, timeout_s = timeout_s, resume = resume,
        project = project
    )
    return 0
end

abspath(PROGRAM_FILE) == abspath(@__FILE__) && exit(main(ARGS))
