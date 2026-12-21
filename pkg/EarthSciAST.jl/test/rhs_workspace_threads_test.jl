# The opt-in threaded workspace, `rhs_workspace(x, threads)` (API_SPEC §5.8,
# "No internal threads", the exception).
#
# Pinned here:
#   1. BUDGET — `threads < 1` is an `ArgumentError`; `threads = 1`, and any
#      budget under `julia -t 1`, is the serial workspace (every section copy
#      `_SECT_SERIAL_WORKSPACE`); lane programs have no threaded workspace.
#   2. THREADED EXECUTION (a child process under `julia -t 4`, since the suite's
#      default pool has one thread): on a fixture whose sections clear the
#      work floor, a workspace with a budget of 4 really chunks (verdict 1, at
#      least two chunks, a dispatch job made and run) and its chunks run on
#      several threads; its results are bitwise the serial workspace's and the
#      Problem's `f!`'s; a steady call allocates nothing.
#   3. CONCURRENCY — many threaded workspaces evaluating at once give the
#      serial bits, and afterwards every worker of Polyester's pool is free
#      again: no concurrent request can overwrite another call's release
#      (`_POOL_LOCK`, tree_walk/threading.jl). A direct stress of the dispatch
#      from many tasks checks the same with the least work between requests.

using Test
include("testutils.jl")
using EarthSciAST

const RWT = EarthSciAST

# A 2-D diffusion `u` forced by a gridded `F`: one codegen section over every
# cell, with disjoint writes and far more work than the default floor.
function _rwt_doc(nx::Int, ny::Int)
    u(i, j) = jidx("u", i, j)
    lap = jop(
        "+", u(jop("-", "i", 1), "j"), u(jop("+", "i", 1), "j"),
        u("i", jop("-", "j", 1)), u("i", jop("+", "j", 1)),
        jop("*", -4, u("i", "j"))
    )
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
        "ranges" => Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "y")),
        "expr" => e
    )
    du = faq(Dict("op" => "D", "args" => Any[u("i", "j")], "wrt" => "t"))
    rhs = faq(
        jop(
            "+", jop("*", "k", lap),
            jop("*", jidx("F", "i", "j"), jop("exp", jop("*", -1, "k", "t")))
        )
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "rwt"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => nx),
            "y" => Dict("kind" => "interval", "size" => ny)
        ),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x", "y"], "default" => 1.0),
                    "F" => Dict("type" => "parameter", "shape" => ["x", "y"]),
                    "k" => Dict("type" => "parameter", "default" => 0.25)
                ),
                "equations" => Any[Dict("lhs" => du, "rhs" => rhs)]
            )
        )
    )
end

function _rwt_problem(nx, ny)
    F = reshape(collect(range(0.5, 2.0; length = nx * ny)), nx, ny)
    return esm_problem(
        _rwt_doc(nx, ny), (0.0, 1.0); compiler = :native,
        param_arrays = Dict("M.F" => F)
    )
end

_rwt_bits(x) = reinterpret(UInt64, x)

# Every `_SecTCache` reachable from `f`.
function _rwt_tcaches(f)
    out = Any[]
    seen = IdDict{Any, Nothing}()
    function walk(x)
        isbits(x) && return
        x isa Union{String, Symbol, Expr, Module, DataType} && return
        haskey(seen, x) && return
        seen[x] = nothing
        x isa RWT._SecTCache && (push!(out, x); return)
        if x isa Array
            isbitstype(eltype(x)) && return
            foreach(i -> isassigned(x, i) && walk(x[i]), eachindex(x))
            return
        end
        return foreach(i -> isdefined(x, i) && walk(getfield(x, i)), 1:nfields(x))
    end
    walk(f)
    return out
end

# The free-worker mask of Polyester's pool (the first 64 workers).
_rwt_free_workers() = unsafe_load(RWT._PW.worker_pointer())

_rwt_alloc(du, x, ws, u, aux, p, t, fs) = @allocated rhs!(du, x, ws, u, aux, p, t, fs)

# A dispatch body that records which thread ran each chunk.
struct _RWTWho end
(::_RWTWho)(args, c::Int, nchunks::Int) = (args[1][c] = Threads.threadid(); nothing)
struct _RWTTouch end
(::_RWTTouch)(args, c::Int, nchunks::Int) = (args[1][c] += 1; nothing)

const _RWT_NX = 160
const _RWT_NY = 160

if get(ENV, "ESS_RWT_CHILD", "") == "1"
    # =========================================================================
    # CHILD: threaded end-to-end (spawned below with `-t 4`).
    # =========================================================================
    @testset "threaded workspace (child, $(Threads.nthreads()) threads)" begin
        @test Threads.nthreads() >= 4
        free0 = _rwt_free_workers()
        nworkers = count_ones(free0)

        prob = _rwt_problem(_RWT_NX, _RWT_NY)
        prog = rhs_program(prob)
        n = n_states(prog)
        noaux = Float64[]
        fs = default_forcing_set(prog)
        draws = [
            (
                Float64[1.0 + 0.5 * sin(0.37i + 1.1k) for i in 1:n],
                [0.1 + 0.07k], 0.2 * k,
            ) for k in 1:6
        ]
        serial = rhs_workspace(prog)
        ref = map(draws) do (u, p, t)
            du = fill(NaN, n)
            rhs!(du, prog, serial, u, noaux, p, t, fs)
        end

        @testset "the chunks really run, on several threads" begin
            ws = rhs_workspace(prog, 4)
            tcs = _rwt_tcaches(ws.f!)
            thr = filter(tc -> tc.state == 1, tcs)
            @test !isempty(thr)
            @test all(tc -> 2 <= tc.nchunks <= 4, thr)
            @test all(tc -> tc.job1 === nothing, thr)     # nothing dispatched yet
            u, p, t = draws[1]
            du = fill(NaN, n)
            rhs!(du, prog, ws, u, noaux, p, t, fs)
            # A job is made only by a chunked dispatch (`_run_chunked!`).
            ran = filter(tc -> tc.job1 isa RWT._ThreadJob, thr)
            @test !isempty(ran)
            @test all(tc -> tc.job1.nchunks >= 2, ran)
            # The dispatch uses the calling thread and the available workers.
            who = zeros(Int, 4)
            j = RWT._ThreadJob{_RWTWho, Tuple{Vector{Int}}}()
            j.body = _RWTWho(); j.args = (who,); j.nchunks = 4
            RWT._dispatch_job!(j)
            @test all(>(0), who)
            @test length(unique(who)) == min(4, 1 + nworkers)
            # The budget caps the chunks: a budget of 2 never splits in more.
            ws2 = rhs_workspace(prog, 2)
            @test all(tc -> tc.state != 1 || tc.nchunks == 2, _rwt_tcaches(ws2.f!))
            @test any(tc -> tc.state == 1, _rwt_tcaches(ws2.f!))
            # The serial workspace never chunks.
            @test all(tc -> tc.state == RWT._SECT_SERIAL_WORKSPACE, _rwt_tcaches(serial.f!))
        end

        @testset "threaded tile preserves the halo" begin
            dec = Decomposition(axes = ["x" => (period = nothing,), "y" => (period = nothing,)])
            xs, ys = 2:(_RWT_NX - 1), 2:(_RWT_NY - 1)
            xo, yo = 3:(_RWT_NX - 2), 3:(_RWT_NY - 2)
            tile = restrict(prog, dec; owned = ("x" => xo, "y" => yo), storage = ("x" => xs, "y" => ys))
            layout = tile_layout(tile)
            block = only(layout.u)
            u, p, t = draws[1]
            tile_u = vec(reshape(u, _RWT_NX, _RWT_NY)[xs, ys])
            owned = BitSet(RWT._tile_slot(block, Tuple(c)) for c in CartesianIndices(Tuple(block.owned)))
            halo = setdiff(1:layout.n_u, owned)
            @test !isempty(halo)

            sentinel = -1234.5
            expected = fill(sentinel, layout.n_u)
            actual = copy(expected)
            tile_fs = default_forcing_set(tile)
            ws = rhs_workspace(tile, 4)
            rhs!(expected, tile, rhs_workspace(tile), tile_u, noaux, p, t, tile_fs)
            rhs!(actual, tile, ws, tile_u, noaux, p, t, tile_fs)

            @test any(tc -> tc.job1 isa RWT._ThreadJob && tc.job1.nchunks >= 2, _rwt_tcaches(ws.f!))
            @test all(i -> expected[i] != sentinel, owned)
            @test all(i -> _rwt_bits(actual[i]) == _rwt_bits(expected[i]), owned)
            @test all(i -> actual[i] === sentinel, halo)
        end

        @testset "bitwise the serial workspace and the Problem's f!" begin
            for nthr in (2, 3, 4, 64)
                ws = rhs_workspace(prog, nthr)
                for (k, (u, p, t)) in enumerate(draws)
                    du = fill(NaN, n)
                    rhs!(du, prog, ws, u, noaux, p, t, fs)
                    @test _rwt_bits(du) == _rwt_bits(ref[k])
                end
            end
            u = draws[3][1]
            G = fill(NaN, n)
            prob.f!(G, u, prob.p, 0.3)
            du = fill(NaN, n)
            rhs!(du, prog, rhs_workspace(prog, 4), u, noaux, prob.p, 0.3, fs)
            @test _rwt_bits(du) == _rwt_bits(G)
        end

        @testset "a steady threaded call allocates nothing" begin
            ws = rhs_workspace(prog, 4)
            du = zeros(n)
            for (u, p, t) in draws
                rhs!(du, prog, ws, u, noaux, p, t, fs)
            end
            u, p, t = draws[2]
            _rwt_alloc(du, prog, ws, u, noaux, p, t, fs)
            if VERSION >= v"1.12"
                @test _rwt_alloc(du, prog, ws, u, noaux, p, t, fs) == 0
            end
        end

        @testset "concurrent threaded workspaces" begin
            ntasks = 8
            ncalls = 60
            bad = Threads.Atomic{Int}(0)
            @sync for q in 1:ntasks
                Threads.@spawn begin
                    ws = rhs_workspace(prog, 4)
                    du = fill(NaN, n)
                    for c in 1:ncalls
                        k = mod1(7q + 3c, length(draws))
                        u, p, t = draws[k]
                        rhs!(du, prog, ws, u, noaux, p, t, fs)
                        _rwt_bits(du) == _rwt_bits(ref[k]) || Threads.atomic_add!(bad, 1)
                    end
                end
            end
            @test bad[] == 0
            # Every worker any call reserved was given back.
            @test _rwt_free_workers() == free0
        end

        if nworkers >= 2
            @testset "concurrent dispatch stress keeps every worker" begin
                # The least work between a request and a release, from more tasks
                # than threads: the regime where an unserialized request's
                # write-back overwrites another task's release. Each job asks for
                # fewer workers than the pool has, so a request that finds them
                # free writes the rest back (a request for every worker writes
                # nothing back and cannot race).
                ntasks = 16
                nrounds = 20_000
                fails = Threads.Atomic{Int}(0)
                @sync for q in 1:ntasks
                    Threads.@spawn begin
                        nch = min(nworkers, 2 + q % 2)
                        seen = zeros(Int, nch)
                        j = RWT._ThreadJob{_RWTTouch, Tuple{Vector{Int}}}()
                        j.body = _RWTTouch(); j.args = (seen,); j.nchunks = nch
                        for _ in 1:nrounds
                            RWT._dispatch_job!(j)
                        end
                        seen == fill(nrounds, nch) || Threads.atomic_add!(fails, 1)
                    end
                end
                @test fails[] == 0
                @test _rwt_free_workers() == free0
            end
        end
    end
else
    @testset "threaded workspace" begin
        prob = _rwt_problem(24, 24)
        prog = rhs_program(prob)

        @testset "budget" begin
            @test_throws ArgumentError rhs_workspace(prog, 0)
            @test_throws ArgumentError rhs_workspace(prog, -2)
            ws1 = rhs_workspace(prog, 1)
            tcs = _rwt_tcaches(ws1.f!)
            @test !isempty(tcs)
            @test all(tc -> tc.state == RWT._SECT_SERIAL_WORKSPACE, tcs)
            if Threads.nthreads() == 1
                # The budget is capped at the process's thread count.
                @test all(
                    tc -> tc.state == RWT._SECT_SERIAL_WORKSPACE,
                    _rwt_tcaches(rhs_workspace(prog, 8).f!)
                )
            end
            # The signature EarthSciIntegrator dispatches on.
            @test hasmethod(rhs_workspace, Tuple{RWT.RhsProgram, Int})
            @test hasmethod(rhs_workspace, Tuple{RWT.TileProgram, Int})
            @test !hasmethod(rhs_workspace, Tuple{RWT.LaneProgram, Int})
            n = n_states(prog)
            u = Float64[1.0 + 0.01i for i in 1:n]
            fs = default_forcing_set(prog)
            p = parameter_vector(prog)
            a = rhs!(fill(NaN, n), prog, rhs_workspace(prog), u, Float64[], p, 0.4, fs)
            b = rhs!(fill(NaN, n), prog, rhs_workspace(prog, 8), u, Float64[], p, 0.4, fs)
            @test _rwt_bits(a) == _rwt_bits(b)
        end

        @testset "threaded subprocess (julia -t 4)" begin
            env = copy(ENV)
            for k in collect(keys(env))
                startswith(k, "ESS_") && delete!(env, k)
            end
            env["ESS_RWT_CHILD"] = "1"
            env["JULIA_PROJECT"] = Base.active_project()
            cmd = setenv(`$(Base.julia_cmd()) --startup-file=no -t 4 $(@__FILE__)`, env)
            proc = run(pipeline(ignorestatus(cmd); stdout = stdout, stderr = stderr))
            @test success(proc)
        end
    end
end
