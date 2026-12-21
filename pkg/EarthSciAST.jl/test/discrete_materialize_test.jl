# Discrete-cadence materialization (the middle cadence phase; DiscreteMaterializer).
# A state-free array observed transitively tainted by a live `param_arrays` forcing
# buffer is cut out of the per-step RHS into a cache buffer filled once per refresh,
# gathered live by the hot RHS — instead of inlined + recomputed every step (which,
# for a deep regrid->physics chain, collapses into an un-lowerable RHS). Opt-in via
# the `materialize_out` sink; without it, the field stays inlined.
#
# This is solver-free (builds the RHS, evaluates it directly): the fill/cache
# semantics and the classification are the contract, not the integration.
using Test
using EarthSciAST
const _DM_ESS = EarthSciAST

mutable struct _DMCountedReads
    reads::Dict{String, Set{String}}
    lookups::Int
end

function Base.getindex(r::_DMCountedReads, name::String)
    r.lookups += 1
    return r.reads[name]
end

@testset "discrete fill ordering reads each dependency set once" begin
    caches = Set("cache_$i" for i in 1:32)
    # Every cache depends on the next one in the set's iteration order.
    names = collect(caches)
    reads = _DMCountedReads(Dict(name => Set(["forcing"]) for name in names), 0)
    for i in 1:(length(names) - 1)
        push!(reads.reads[names[i]], names[i + 1])
    end
    @test _DM_ESS._discrete_fill_order(caches, reads) == reverse(names)
    @test reads.lookups == length(names)
end

_dm_fixture() = joinpath(@__DIR__, "fixtures", "discrete_materialize.esm")

# g[j] = sum_i W[i,j]*src[i]   (param-tainted -> discrete);  k[j] = sum_i W[i,j]*offset
const _DM_W = [1.0 2.0 3.0; 4.0 5.0 6.0]     # W[i,j], i=1..2, j=1..3
_dm_g(src) = [sum(_DM_W[i, j] * src[i] for i in 1:2) for j in 1:3]
_dm_k(offset) = [sum(_DM_W[i, j] * offset for i in 1:2) for j in 1:3]

@testset "discrete-cadence materialization (DiscreteMaterializer)" begin
    file = _DM_ESS.load_path(_dm_fixture())
    ics = Dict{String, Float64}("M.c[1]" => 0.0, "M.c[2]" => 0.0, "M.c[3]" => 0.0)

    @testset "cut matches the inline baseline; only the param-tainted var is cached" begin
        # Inline baseline (no sink): g and k are both inlined into the state RHS.
        srcA = [1.0, 1.0]
        f0!, u00, p0, _, vm0 = _DM_ESS.Internal.build(
            file; initial_conditions = ics,
            const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => srcA)
        )
        du0 = zero(u00); f0!(du0, u00, p0, 0.0)
        base = [du0[vm0["M.c[$j]"]] for j in 1:3]
        @test base ≈ _dm_g([1.0, 1.0]) .+ _dm_k(1.0)   # offset default = 1.0

        # Cut (sink): g becomes a discrete cache; k (const-fed) stays inline.
        srcB = [1.0, 1.0]
        dm = _DM_ESS.DiscreteMaterializer()
        f!, u0, p, _, vm = _DM_ESS.Internal.build(
            file; initial_conditions = ics,
            const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => srcB),
            materialize_out = dm
        )
        @test haskey(dm.caches, "M.g")             # param-tainted, state-free -> cached
        @test !haskey(dm.caches, "M.k")            # const-fed -> NOT cached (regression guard)
        @test dm.caches["M.g"] == _dm_g([1.0, 1.0])
        du = zero(u0); f!(du, u0, p, 0.0)
        @test [du[vm["M.c[$j]"]] for j in 1:3] == base   # cut is numerically identical
    end

    @testset "the cache is discrete: stale until materialize!, then tracks" begin
        srcB = [1.0, 1.0]
        dm = _DM_ESS.DiscreteMaterializer()
        f!, u0, p, _, vm = _DM_ESS.Internal.build(
            file; initial_conditions = ics,
            const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => srcB),
            materialize_out = dm
        )
        du = zero(u0); f!(du, u0, p, 0.0)
        initial = [du[vm["M.c[$j]"]] for j in 1:3]

        # Refresh the raw buffer in place but DON'T re-materialize: the RHS reads the
        # cache, so it must be STALE — it did NOT recompute g from the new src.
        srcB .= [2.0, 3.0]
        fill!(du, 0.0); f!(du, u0, p, 0.0)
        @test [du[vm["M.c[$j]"]] for j in 1:3] == initial

        # Re-materialize (what the refresh callback's post_refresh hook does): the
        # cache updates and the RHS tracks.
        dm.materialize!()
        @test dm.caches["M.g"] == _dm_g([2.0, 3.0])
        fill!(du, 0.0); f!(du, u0, p, 0.0)
        @test [du[vm["M.c[$j]"]] for j in 1:3] ≈ _dm_g([2.0, 3.0]) .+ _dm_k(1.0)
    end

    @testset "no sink ⇒ no discrete cut (opt-in), build still succeeds" begin
        # Without the sink the param-tainted g stays inlined.
        src = [1.0, 1.0]
        f!, u0, p, _, vm = _DM_ESS.Internal.build(
            file; initial_conditions = ics,
            const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => src)
        )
        du = zero(u0); f!(du, u0, p, 0.0)
        @test [du[vm["M.c[$j]"]] for j in 1:3] ≈ _dm_g([1.0, 1.0]) .+ _dm_k(1.0)
    end
end

# ════════════════════════════════════════════════════════════════════════════
# The cadence CLASSIFIER must see a state reference wherever it hides
# ════════════════════════════════════════════════════════════════════════════
# A discrete-cadence cache is filled with u = 0 / t = 0 and refilled only on a data
# refresh, so a def that reaches a continuous state or `t` must NEVER be classified
# discrete — it would freeze at u = 0 with no error. The classifier decides this with
# a name-reachability closure over `_referenced_var_names`. A state read from an
# aggregate `filter` predicate (a RUNTIME `ifelse(pred, term, 0̄)` guard — resolve.jl),
# a value-invention `key` or an expression-valued dense `ranges` bound is INVISIBLE
# to a walk over only `args`/`expr_body`/`lower`/`upper`/`values`, and the def would
# be silently frozen. Two layers:
#   (a) the walker goes through the shared `child_exprs` enumeration → every field;
#   (b) `_build_discrete_materializer!` CHECKS the compiled fill node for a state /
#       `t` leaf, so a future classifier blind spot is a build error, not a wrong
#       trajectory.
_dmc_n(x) = _DM_ESS.NumExpr(Float64(x))
_dmc_i(x) = _DM_ESS.IntExpr(Int64(x))
_dmc_v(s) = _DM_ESS.VarExpr(s)
_dmc_op(o, args...; kw...) = _DM_ESS.OpExpr(o, _DM_ESS.ASTExpr[args...]; kw...)
_dmc_idx(vv, is...) = _dmc_op("index", _dmc_v(vv), is...)

# `Fcache[j] = Σ raw[j]` over a LIVE forcing buffer `raw` — param-tainted. Whether it
# is state-reaching depends ONLY on `extra`, the field under test.
_dmc_agg(; kw...) = _dmc_op(
    "faq"; output_idx = Any["j"], ranges = Dict("j" => [1, 4]),
    reduce = "+", expr_body = _dmc_idx("raw", _dmc_v("j")), kw...
)

# Run the cadence split on a single def. Returns the discrete set.
_dmc_split(rhs) = first(
    _DM_ESS._discrete_materialize_split(
        _DM_ESS._DefGraph(_DM_ESS.Equation[_DM_ESS.Equation(_dmc_v("Fcache"), rhs)]),
        Set(["Fcache"]),      # inline candidates (array observeds)
        Set{String}(),        # const-tier pool
        ["u"],                # continuous state var names
        ["raw"],              # live `param_arrays` forcing buffer names
        Set{String}()
    )
)       # scalar params

@testset "cadence classifier sees state refs in every expression field" begin
    @testset "control: a state-free, param-tainted aggregate IS still cut" begin
        # The whole point of the tier — this must not regress. No state anywhere.
        @test _dmc_split(_dmc_agg()) == Set(["Fcache"])
        # And a state read from the BODY (the field the walker always saw) is still
        # correctly kept OUT — the pre-existing behavior, unchanged.
        @test _dmc_split(
            _dmc_op(
                "faq"; output_idx = Any["j"],
                ranges = Dict("j" => [1, 4]), reduce = "+",
                expr_body = _dmc_op(
                    "*", _dmc_idx("raw", _dmc_v("j")),
                    _dmc_idx("u", _dmc_v("j"))
                )
            )
        ) == Set{String}()
    end

    @testset "state in `filter` ⇒ NOT discrete (the ess-5d1 regression)" begin
        # aggregate(raw[j], filter = u[j] > 0): `u` appears ONLY in the filter, which
        # lowers to a runtime `ifelse(u[j] > 0, raw[j], 0)` guard — a live state read.
        agg = _dmc_agg(filter = _dmc_op(">", _dmc_idx("u", _dmc_v("j")), _dmc_n(0)))
        @test "u" in _DM_ESS._referenced_var_names(agg)
        @test _dmc_split(agg) == Set{String}()
        # `t` in the filter is the same bug (the fill runs at t = 0).
        @test _dmc_split(
            _dmc_agg(
                filter = _dmc_op(">", _dmc_v("t"), _dmc_n(0))
            )
        ) == Set{String}()
    end

    @testset "state in `key` ⇒ NOT discrete" begin
        agg = _dmc_agg(
            distinct = true,
            key = _dmc_idx("u", _dmc_v("j"))
        )
        @test "u" in _DM_ESS._referenced_var_names(agg)
        @test _dmc_split(agg) == Set{String}()
    end

    @testset "state in a dense `ranges` bound ⇒ NOT discrete" begin
        # An expression-valued dense range bound (child_exprs walks these).
        agg = _dmc_op(
            "faq"; output_idx = Any["j"],
            ranges = Dict("j" => [1, 4], "i" => Any[_dmc_i(1), _dmc_idx("u", _dmc_i(1))]),
            reduce = "+",
            expr_body = _dmc_op("*", _dmc_idx("raw", _dmc_v("j")), _dmc_v("i"))
        )
        @test "u" in _DM_ESS._referenced_var_names(agg)
        @test _dmc_split(agg) == Set{String}()
    end

    @testset "state in an integral bound / makearray value ⇒ still seen" begin
        # `lower`/`upper`/`values` were already walked — pin them so routing the
        # walker through `child_exprs` did not LOSE coverage.
        @test "u" in _DM_ESS._referenced_var_names(
            _dmc_op(
                "integral", _dmc_v("x"); int_var = "x",
                lower = _dmc_n(0), upper = _dmc_idx("u", _dmc_i(1))
            )
        )
        @test "u" in _DM_ESS._referenced_var_names(
            _dmc_op("makearray"; values = _DM_ESS.ASTExpr[_dmc_idx("u", _dmc_i(1))])
        )
    end
end

# ── The build-time safety net: a state-dependent fill kernel is a BUILD ERROR ──
# Independently of whether the classifier is right, `_build_discrete_materializer!`
# refuses to compile a fill node that reads `u` or `t`. Drive it directly with a
# deliberately mis-classified def — this is exactly the shape the old classifier let
# through, and it is what turned a wrong trajectory into a loud failure.
@testset "discrete fill kernels are CHECKED state-free at build" begin
    raw = [1.0, 2.0, 3.0, 4.0]
    mk(pgather) = _DM_ESS._build_discrete_materializer!(
        _DM_ESS.DiscreteMaterializer(),
        Set(["Fcache"]),
        Dict{String, _DM_ESS.ASTExpr}("Fcache" => pgather),
        Dict{String, _DM_ESS.ASTExpr}(),                                  # resolved_obs
        _DM_ESS._CompileScope(
            Dict{String, Tuple{Vector{Int}, Vector{Int}}}("u" => ([1], [4])),  # array_var_info
            Dict{String, Int}("u[$j]" => j for j in 1:4),                     # var_map
            Dict{String, Any}(),                                              # const_arrays
            Dict{String, _DM_ESS._PGatherArray}(                              # live buffers
                "raw" => _DM_ESS._PGatherArray(raw, [4])
            ),
            Dict{Symbol, Int}()
        ), nothing, 4
    )

    @testset "a state-reading fill throws E_TREEWALK_DISCRETE_MATERIALIZE" begin
        err = try
            mk(_dmc_agg(filter = _dmc_op(">", _dmc_idx("u", _dmc_v("j")), _dmc_n(0))))
            nothing
        catch e
            e
        end
        @test err isa _DM_ESS.TreeWalkError
        @test err.code == "E_TREEWALK_DISCRETE_MATERIALIZE"
        @test occursin("Fcache", err.detail)                     # names the offender
        @test occursin("continuous state variable", err.detail)  # and says why
    end

    @testset "a `t`-reading fill throws too" begin
        err = try
            mk(_dmc_agg(filter = _dmc_op(">", _dmc_v("t"), _dmc_n(0))))
            nothing
        catch e
            e
        end
        @test err isa _DM_ESS.TreeWalkError
        @test err.code == "E_TREEWALK_DISCRETE_MATERIALIZE"
        @test occursin("Fcache", err.detail)
        @test occursin("`t`", err.detail)
    end

    @testset "control: the legitimate state-free fill still builds and fills" begin
        # A `_NK_PARAM_GATHER` (the raw forcing read) is EXPECTED, not rejected.
        dm = _DM_ESS.DiscreteMaterializer()
        _DM_ESS._build_discrete_materializer!(
            dm,
            Set(["Fcache"]),
            Dict{String, _DM_ESS.ASTExpr}("Fcache" => _dmc_agg()),
            Dict{String, _DM_ESS.ASTExpr}(),
            _DM_ESS._CompileScope(
                Dict{String, Tuple{Vector{Int}, Vector{Int}}}("u" => ([1], [4])),
                Dict{String, Int}("u[$j]" => j for j in 1:4),
                Dict{String, Any}(),
                Dict{String, _DM_ESS._PGatherArray}(
                    "raw" => _DM_ESS._PGatherArray(raw, [4])
                ),
                Dict{Symbol, Int}()
            ), nothing, 4
        )
        @test dm.caches["Fcache"] == raw       # initial fill reads the live buffer
        raw .= [9.0, 9.0, 9.0, 9.0]
        dm.materialize!()                      # and refreshes on demand
        @test dm.caches["Fcache"] == [9.0, 9.0, 9.0, 9.0]
    end
end

# ════════════════════════════════════════════════════════════════════════════
# The compiled fill is ONE whole-array kernel per variable, independent of N
# ════════════════════════════════════════════════════════════════════════════
# `g[j] = Σ_i W[i,j]·src[i] + 2·F[j]` over two live buffers, at two grid sizes.
# Under `native` the fill is compiled once through the right-hand side's
# cascade, so the two builds share their generated code (the same
# RuntimeGeneratedFunction types — Julia compiles each once, not once per N),
# land the field on the same tier, and fill a cache bit-identical to the
# interpreter's per-cell walk.
_dmn_doc(N) = Dict{String, Any}(
    "esm" => "2.0.0",
    "metadata" => Dict("name" => "dm_across_n"),
    "models" => Dict(
        "M" => Dict{String, Any}(
            "variables" => Dict(
                "src" => Dict("type" => "parameter", "shape" => Any["i"]),
                "F" => Dict("type" => "parameter", "shape" => Any["j"]),
                "g" => Dict("type" => "unknown", "shape" => Any["j"]),
                "c" => Dict("type" => "unknown", "shape" => Any["j"], "default" => 0.0)
            ),
            "equations" => Any[
                Dict(
                    "lhs" => "g", "rhs" => Dict(
                        "op" => "faq", "args" => Any[],
                        "output_idx" => Any["j"],
                        "ranges" => Dict("j" => Any[1, N], "i" => Any[1, 2]),
                        "expr" => Dict(
                            "op" => "+", "args" => Any[
                                Dict(
                                    "op" => "*", "args" => Any[
                                        Dict("op" => "index", "args" => Any["W", "i", "j"]),
                                        Dict("op" => "index", "args" => Any["src", "i"]),
                                    ]
                                ),
                                Dict(
                                    "op" => "*", "args" => Any[
                                        2.0,
                                        Dict("op" => "index", "args" => Any["F", "j"]),
                                    ]
                                ),
                            ]
                        )
                    )
                ),
                Dict(
                    "lhs" => Dict(
                        "op" => "faq", "args" => Any[], "output_idx" => Any["j"],
                        "ranges" => Dict("j" => Any[1, N]),
                        "expr" => Dict(
                            "op" => "D", "args" => Any[
                                Dict(
                                    "op" => "index",
                                    "args" => Any["c", "j"]
                                ),
                            ], "wrt" => "t"
                        )
                    ),
                    "rhs" => Dict(
                        "op" => "faq", "args" => Any[], "output_idx" => Any["j"],
                        "ranges" => Dict("j" => Any[1, N]),
                        "expr" => Dict("op" => "index", "args" => Any["g", "j"])
                    )
                ),
            ]
        )
    )
)

function _dmn_build(N, compiler)
    dm = _DM_ESS.DiscreteMaterializer()
    W = [sin(0.1 * i * j) for i in 1:2, j in 1:N]
    ics = Dict{String, Float64}("M.c[$j]" => 0.0 for j in 1:N)
    b = _DM_ESS.Internal.build(
        _dmn_doc(N); initial_conditions = ics,
        const_arrays = Dict("W" => W),
        param_arrays = Dict("M.src" => [0.7, -1.3], "M.F" => [cos(0.2j) for j in 1:N]),
        materialize_out = dm, compiler = compiler
    )
    return dm, b.report.compiler_report
end

# Every RuntimeGeneratedFunction type reachable from `root` (the walk
# grid_invariance_test.jl uses on a right-hand side).
function _dmn_rgf_types(root)
    RGF = _DM_ESS.RuntimeGeneratedFunctions
    seen = IdDict{Any, Nothing}(); types = Set{Any}()
    stack = Any[root]
    while !isempty(stack)
        x = pop!(stack)
        T = typeof(x)
        (
            isbitstype(T) || x isa AbstractString || x isa Symbol || x isa Module ||
                x isa DataType
        ) && continue
        if ismutable(x)
            haskey(seen, x) && continue
            seen[x] = nothing
        end
        if x isa RGF.RuntimeGeneratedFunction
            push!(types, T)
            continue
        end
        if x isa Array
            eltype(x) <: Number && continue
            for i in eachindex(x)
                isassigned(x, i) && push!(stack, x[i])
            end
        elseif x isa AbstractDict
            continue
        else
            for i in 1:nfields(x)
                isdefined(x, i) && push!(stack, getfield(x, i))
            end
        end
    end
    return types
end

@testset "the compiled discrete fill is shared across N" begin
    (dmA, repA), (dmB, repB) = _dmn_build(16, :native), _dmn_build(160, :native)
    tier(rep) = [(r.kind, r.tier) for r in rep.rules if r.rule == "M.g"]
    @test tier(repA) == tier(repB)
    @test only(tier(repA))[1] === :observed
    @test only(tier(repA))[2] in (:affine, :codegen, :array_contraction_codegen)
    tA, tB = _dmn_rgf_types(dmA.materialize!), _dmn_rgf_types(dmB.materialize!)
    @test !isempty(tA)
    @test tA == tB
    for (N, dm) in ((16, dmA), (160, dmB))
        dmi, repi = _dmn_build(N, :interpreter)
        @test all(dm.caches["M.g"] .=== dmi.caches["M.g"])
        @test tier(repi) == [(:observed, :discrete_percell)]
    end
end

# ════════════════════════════════════════════════════════════════════════════
# A fill that reads a scalar parameter follows the `p` the right-hand side is
# called with, under both compilers — the caches belong to the `p` they were
# filled with, so `remake(prob; p = …)` must reach them rather than leave the
# build's values in place.
# ════════════════════════════════════════════════════════════════════════════
using JSON3

# The fixture with `g[j] = Σ_i W[i,j]·src[i]·offset`: the discrete field now
# reads the scalar parameter `offset` as well as the live buffer.
function _dmp_file()
    d = JSON3.read(read(_dm_fixture(), String), Dict{String, Any})
    g = d["models"]["M"]["equations"][2]["rhs"]
    g["expr"]["args"] = Any[g["expr"]["args"]..., "offset"]
    return _DM_ESS.load_string(JSON3.write(d))
end
_dmp_expected(src, offset) = _dm_g(src) .* offset .+ _dm_k(offset)

@testset "a discrete fill that reads a parameter follows the call's p" begin
    ics = Dict{String, Float64}("M.c[1]" => 0.0, "M.c[2]" => 0.0, "M.c[3]" => 0.0)
    src = [1.0, 2.0]
    for compiler in (:native, :interpreter)
        @testset "$compiler" begin
            dm = _DM_ESS.DiscreteMaterializer()
            f!, u0, p, _, vm = _DM_ESS.Internal.build(
                _dmp_file(); compiler = compiler,
                initial_conditions = ics, const_arrays = Dict("W" => _DM_W),
                param_arrays = Dict("src" => src), materialize_out = dm
            )
            @test haskey(dm.caches, "M.g")
            key = only(k for k in keys(p) if endswith(String(k), "offset"))
            rhs(q) = (du = zero(u0); f!(du, u0, q, 0.0); [du[vm["M.c[$j]"]] for j in 1:3])
            @test rhs(p) ≈ _dmp_expected(src, 1.0)
            p2 = merge(p, NamedTuple{(key,)}((2.0,)))
            @test rhs(p2) ≈ _dmp_expected(src, 2.0)
            @test dm.caches["M.g"] ≈ _dm_g(src) .* 2.0
            # A refresh with no `p` refills with the one the caches hold.
            src .= [3.0, 5.0]
            dm.materialize!()
            @test dm.caches["M.g"] ≈ _dm_g(src) .* 2.0
            @test rhs(p) ≈ _dmp_expected(src, 1.0)          # and back again
            src .= [1.0, 2.0]
            dm.materialize!()
        end
    end
    @testset "esm_problem + remake, bit for bit across the compilers" begin
        runs = Dict{Symbol, Any}()
        for compiler in (:native, :interpreter)
            prob = _DM_ESS.esm_problem(
                _dmp_file(), (0.0, 1.0); compiler = compiler,
                const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => copy(src))
            )
            prob2 = _DM_ESS.remake(prob; p = Dict("offset" => 2.0))
            rhs(pr) = (du = zero(pr.u0); pr.f!(du, pr.u0, pr.p, 0.0); du)
            d2 = rhs(prob2)
            d1 = rhs(prob)
            @test [d2[prob2.var_map["M.c[$j]"]] for j in 1:3] ≈ _dmp_expected(src, 2.0)
            @test [d1[prob.var_map["M.c[$j]"]] for j in 1:3] ≈ _dmp_expected(src, 1.0)
            runs[compiler] = (d1, d2)
        end
        @test all(runs[:native][1] .=== runs[:interpreter][1])
        @test all(runs[:native][2] .=== runs[:interpreter][2])
    end
    if VERSION >= v"1.12"
        @testset "a same-p call does not allocate" begin
            dm = _DM_ESS.DiscreteMaterializer()
            f!, u0, p, _, _ = _DM_ESS.Internal.build(
                _dmp_file(); compiler = :native,
                initial_conditions = ics, const_arrays = Dict("W" => _DM_W),
                param_arrays = Dict("src" => copy(src)), materialize_out = dm
            )
            du = zero(u0)
            f!(du, u0, p, 0.0); f!(du, u0, p, 0.0)
            @test (@allocated f!(du, u0, p, 0.0)) == 0
        end
    end
end

# A direct in-place write to a live buffer, announced with
# `notify_forcing_refresh!`, reaches a discrete-cadence cache derived from it,
# as it reaches the time tiers (cadence_refresh_test.jl). Before, the cache kept
# the forcing of its last `materialize!` until the next refresh callback or `p`
# change, so a caller that evaluates one Problem's `f!` at several forcing
# fields (EarthSciIntegrator's planner, which differentiates `f!` with
# ForwardDiff at sampled forcing) read a field derived from the old forcing
# beside raw reads of the new one.
using ForwardDiff
@testset "an announced direct write reaches the discrete caches" begin
    ics = Dict{String, Float64}("M.c[1]" => 0.0, "M.c[2]" => 0.0, "M.c[3]" => 0.0)
    for compiler in (:native, :interpreter)
        @testset "$compiler, Internal.build" begin
            src = [1.0, 1.0]
            dm = _DM_ESS.DiscreteMaterializer()
            f!, u0, p, _, vm = _DM_ESS.Internal.build(
                _DM_ESS.load_path(_dm_fixture()); compiler = compiler, initial_conditions = ics,
                const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => src),
                materialize_out = dm
            )
            @test haskey(dm.caches, "M.g")
            rhs() = (du = zero(u0); f!(du, u0, p, 0.0); [du[vm["M.c[$j]"]] for j in 1:3])
            @test rhs() ≈ _dm_g([1.0, 1.0]) .+ _dm_k(1.0)
            src .= [2.0, 3.0]
            _DM_ESS.notify_forcing_refresh!(dm)                  # the build's materializer
            @test rhs() ≈ _dm_g([2.0, 3.0]) .+ _dm_k(1.0)
            @test dm.caches["M.g"] ≈ _dm_g([2.0, 3.0])
            src .= [5.0, 7.0]
            _DM_ESS.notify_forcing_refresh!(dm)
            @test rhs() ≈ _dm_g([5.0, 7.0]) .+ _dm_k(1.0)
            # Refilled once per announcement, not on every call.
            g = copy(dm.caches["M.g"]); src .= [0.0, 0.0]
            @test rhs() ≈ _dm_g([5.0, 7.0]) .+ _dm_k(1.0)       # unannounced: stale, as before
            @test dm.caches["M.g"] == g
            # `refresh!` is the same refill for a reader that is not `f!`: a
            # no-op while the caches are current, a refill after an announcement.
            e = dm.epoch[]
            dm.refresh!()
            @test dm.epoch[] == e && dm.caches["M.g"] == g
            src .= [3.0, 1.0]
            _DM_ESS.notify_forcing_refresh!(dm)
            dm.refresh!()
            @test dm.caches["M.g"] ≈ _dm_g([3.0, 1.0])
            e = dm.epoch[]
            @test rhs() ≈ _dm_g([3.0, 1.0]) .+ _dm_k(1.0)
            @test dm.epoch[] == e                               # f! found them current
        end
    end
    @testset "esm_problem f!, Float64 and dual numbers, bit for bit across the compilers" begin
        file = _DM_ESS.load_path(_dm_fixture())
        runs = Dict{Symbol, Any}()
        for compiler in (:native, :interpreter)
            src = [1.0, 2.0]
            prob = _DM_ESS.esm_problem(
                file, (0.0, 1.0); compiler = compiler,
                const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => src)
            )
            cells = [prob.var_map["M.c[$j]"] for j in 1:3]
            u = collect(range(0.5, 1.5; length = length(prob.u0)))
            f(x) = (du = zero(x); prob.f!(du, x, prob.p, 0.25); du)
            before = f(u)[cells]
            src .= [4.0, 9.0]
            _DM_ESS.notify_forcing_refresh!(prob, "src")
            @test_throws ArgumentError _DM_ESS.notify_forcing_refresh!(prob, "nope")
            after = f(u)[cells]
            @test after ≈ before .+ (_dm_g([4.0, 9.0]) .- _dm_g([1.0, 2.0]))
            J = ForwardDiff.jacobian(f, u)
            @test ForwardDiff.value.(f(ForwardDiff.Dual.(u, 1.0)))[cells] == after
            runs[compiler] = (before, after, J)
        end
        @test all(runs[:native][1] .=== runs[:interpreter][1])
        @test all(runs[:native][2] .=== runs[:interpreter][2])
        @test runs[:native][3] == runs[:interpreter][3]
    end
    # `observed_field` reads the discrete caches too, so a read between the
    # announcement and the next `f!` must refill them first rather than return
    # (and memoize under the new epoch) the old fill. The document is the PR's
    # reproduction: `q` reads only the live buffer `D.G`, so it is a discrete cut.
    @testset "observed_field after an announced write, before any f!" begin
        G = fill(1000.0, 2, 3)
        prob = _DM_ESS.esm_problem(
            _DM_ESS.load_path(joinpath(@__DIR__, "fixtures", "discrete_live_observed.esm")),
            (0.0, 1.0); param_arrays = Dict("D.G" => G)
        )
        @test haskey(prob.dm.caches, "M.q")
        @test _DM_ESS.observed_field(prob, "M.q") == [0.0, 0.0, 0.0]
        G .= [1000 + 7a + 3i for a in 1:2, i in 1:3]
        _DM_ESS.notify_forcing_refresh!(prob)
        @test _DM_ESS.observed_field(prob, "M.q") == [7.0, 7.0, 7.0]
        @test _DM_ESS.observed_field(prob, "M.q") == [7.0, 7.0, 7.0]   # memo hit
        e = prob.dm.epoch[]
        du = zero(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        @test du == [7.0, 7.0, 7.0]
        @test prob.dm.epoch[] == e                     # the read left them current
    end
end

# ════════════════════════════════════════════════════════════════════════════
# A forward sensitivity with respect to a parameter that a discrete fill reads.
# Called with dual-number parameters, the right-hand side reads each cache
# from its shadow of their value type, filled from that `p`: the derivative
# flows through the forcing-derived field. Before, the caches held Float64
# values filled at the build's `p`, and `∂/∂offset` of `g·offset` silently
# lost the `g` term (giving [5, 7, 9] for [14, 19, 24]), under every compiler.
# ════════════════════════════════════════════════════════════════════════════

# The fixture with `g` reading `offset` and a second cache `h[j] = g[j]·offset`
# that gathers the first, `D(c[j]) = h[j] + k[j]`: a fill that reads another
# cache, under the derivative.
function _dmd_chained_file(; transitive_only = false)
    d = JSON3.read(read(_dm_fixture(), String), Dict{String, Any})
    m = d["models"]["M"]
    g = m["equations"][2]["rhs"]
    g["expr"]["args"] = Any[g["expr"]["args"]..., "offset"]
    m["variables"]["h"] = Dict{String, Any}("type" => "unknown", "shape" => ["j"])
    faq(expr) = Dict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => ["j"],
        "ranges" => Dict{String, Any}("j" => [1, 3]), "expr" => expr
    )
    ix(v) = Dict{String, Any}("op" => "index", "args" => Any[v, "j"])
    push!(
        m["equations"], Dict{String, Any}(
            "lhs" => "h", "rhs" => faq(Dict{String, Any}("op" => "*", "args" => Any[ix("g"), "offset"]))
        )
    )
    m["equations"][1]["rhs"]["expr"]["args"][1] = ix("h")
    if transitive_only
        d["index_sets"] = Dict("j" => Dict("kind" => "interval", "size" => 3))
        m["equations"][end]["rhs"]["expr"]["args"][2] = 2
        m["variables"]["sample"] = Dict("type" => "unknown", "shape" => ["j"])
        push!(
            m["equations"],
            Dict("lhs" => "sample", "rhs" => faq(Dict("op" => "+", "args" => [ix("h"), ix("c")])))
        )
    end
    return _DM_ESS.load_string(JSON3.write(d))
end

# A cache read at run-time subscripts: `g` over `j ∈ 1:12`, gathered by a
# twelve-term contraction and at a parameter subscript `ksel`,
# `D(c[j]) = Σ_i V[j,i]·g[i] + Σ_i g[ksel]`. Under `native` the second read is
# generated code over a live gather array, read through its shadow.
const _DMD_N = 12
const _DMD_W = [sin(0.3a + 0.7j) for a in 1:2, j in 1:_DMD_N]
const _DMD_V = [cos(0.1i * j) for j in 1:_DMD_N, i in 1:_DMD_N]
function _dmd_live_file()
    ix(a, s...) = Dict{String, Any}("op" => "index", "args" => Any[a, s...])
    mul(a...) = Dict{String, Any}("op" => "*", "args" => Any[a...])
    faq(r, e; reduce = nothing) = (
        d = Dict{String, Any}("op" => "faq", "args" => Any[], "output_idx" => ["j"], "ranges" => r, "expr" => e);
        reduce === nothing || (d["reduce"] = reduce); d
    )
    N = _DMD_N
    doc = Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "discrete_live_gather"),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "c" => Dict("type" => "unknown", "shape" => ["j"], "default" => 0.0),
                    "g" => Dict("type" => "unknown", "shape" => ["j"]),
                    "offset" => Dict("type" => "parameter", "default" => 1.0),
                    "ksel" => Dict("type" => "parameter", "default" => 2.0),
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => "g", "rhs" => faq(
                            Dict("j" => [1, N], "a" => [1, 2]),
                            mul(ix("W", "a", "j"), ix("src", "a"), "offset"); reduce = "+"
                        )
                    ),
                    Dict(
                        "lhs" => faq(Dict("j" => [1, N]), Dict("op" => "D", "args" => Any[ix("c", "j")], "wrt" => "t")),
                        "rhs" => faq(
                            Dict("j" => [1, N], "i" => [1, N]),
                            Dict("op" => "+", "args" => Any[mul(ix("V", "j", "i"), ix("g", "i")), ix("g", "ksel")]);
                            reduce = "+"
                        ),
                    ),
                ],
            ),
        ),
    )
    return _DM_ESS.load_string(JSON3.write(doc))
end

# The types of the groups of caches that generated code reachable from `f!`
# reads (discrete_shadow.jl).
function _dmd_cache_groups(f!)
    found = Set{Any}()
    seen = IdDict{Any, Nothing}()
    stack = Any[f!]
    while !isempty(stack)
        x = pop!(stack)
        (isbits(x) || x isa Union{Module, Type} || haskey(seen, x)) && continue
        seen[x] = nothing
        x isa _DM_ESS._DCacheGroup && (push!(found, typeof(x)); continue)
        if x isa AbstractArray
            eltype(x) <: Number || foreach(i -> isassigned(x, i) && push!(stack, x[i]), eachindex(x))
        else
            for i in 1:nfields(x)
                isdefined(x, i) && push!(stack, getfield(x, i))
            end
        end
    end
    return found
end

@testset "dual-number parameters differentiate through the discrete caches" begin
    ics = Dict{String, Float64}("M.c[1]" => 0.0, "M.c[2]" => 0.0, "M.c[3]" => 0.0)
    sumW = [sum(_DM_W[i, j] for i in 1:2) for j in 1:3]
    gl(src) = [sum(_DMD_W[a, j] * src[a] for a in 1:2) for j in 1:_DMD_N]
    # d/d offset of g(src)·offset + k(offset), of g(src)·offset² + k(offset),
    # and of (V·g(src) + N·g(src)[2])·offset
    single = (
        file = _dmp_file, n = 3, consts = Dict("W" => _DM_W),
        g = _dm_g, val = (src, o) -> _dm_g(src) .* o .+ _dm_k(o),
        der = (src, o) -> _dm_g(src) .+ sumW, caches = ["M.g"], groups = Vector{Float64},
    )
    chained = (
        file = _dmd_chained_file, n = 3, consts = Dict("W" => _DM_W),
        g = _dm_g, val = (src, o) -> _dm_g(src) .* o^2 .+ _dm_k(o),
        der = (src, o) -> 2o .* _dm_g(src) .+ sumW, caches = ["M.g", "M.h"], groups = Vector{Float64},
    )
    live = (
        file = _dmd_live_file, n = _DMD_N, consts = Dict("W" => _DMD_W, "V" => _DMD_V),
        g = gl, val = (src, o) -> (_DMD_V * gl(src) .+ _DMD_N * gl(src)[2]) .* o,
        der = (src, o) -> _DMD_V * gl(src) .+ _DMD_N * gl(src)[2], caches = ["M.g"],
        groups = _DM_ESS._ConstGatherArray,
    )
    walked = _DM_ESS._plan_with(
        _DM_ESS._compiler_plan(:native); strict = false, codegen = false, scalar_codegen = false
    )
    plans = (native = :native, interpreter = :interpreter, native_walked = walked)
    results = Dict{Tuple{Symbol, Symbol}, Any}()
    for (case, c) in pairs((single = single, chained = chained, live = live)), (pname, plan) in pairs(plans)
        @testset "$case, $pname" begin
            src = [1.0, 2.0]
            dm = _DM_ESS.DiscreteMaterializer()
            f!, u0, p, _, vm = _DM_ESS.Internal.build(
                c.file(); compiler = plan,
                initial_conditions = Dict{String, Float64}("M.c[$j]" => 0.0 for j in 1:c.n),
                const_arrays = c.consts, param_arrays = Dict("src" => src), materialize_out = dm
            )
            @test sort(collect(keys(dm.caches))) == c.caches
            # The readers of the caches: under `native`, generated code that
            # reads them through a group of caches; with code generation off,
            # none.
            groups = _dmd_cache_groups(f!)
            if pname === :native
                @test _DM_ESS._DCacheGroup{c.groups} in groups
            else
                @test isempty(groups)
            end
            key = only(k for k in keys(p) if endswith(String(k), "offset"))
            cells = [vm["M.c[$j]"] for j in 1:c.n]
            u = collect(range(0.5, 1.5; length = length(u0)))
            rhs(o) = (du = zeros(typeof(o), length(u)); f!(du, u, merge(p, NamedTuple{(key,)}((o,))), 0.0); du[cells])
            f0 = rhs(1.0)
            @test f0 ≈ c.val(src, 1.0)
            d1 = ForwardDiff.derivative(rhs, 1.0)
            @test d1 ≈ c.der(src, 1.0)
            # The Float64 caches are untouched by the dual call: a Float64 call
            # after it is bit for bit the one before.
            @test rhs(1.0) == f0
            @test dm.caches["M.g"] ≈ c.g(src)
            # Same primal, other partials: the shadows are refilled.
            D = ForwardDiff.Dual
            @test ForwardDiff.partials.(rhs(D(1.0, 2.0)), 1) == 2 .* d1
            @test ForwardDiff.partials.(rhs(D(1.0, 1.0)), 1) == d1
            # Another number of partials is another value type, with shadows of its own.
            r2 = rhs(D(1.0, 1.0, -3.0))
            @test ForwardDiff.partials.(r2, 1) == d1
            @test ForwardDiff.partials.(r2, 2) ≈ -3 .* d1
            # Another primal.
            @test ForwardDiff.derivative(rhs, 2.0) ≈ c.der(src, 2.0)
            @test ForwardDiff.value.(rhs(D(2.0, 1.0))) ≈ c.val(src, 2.0)
            # The forcing refreshed between dual calls (an announced write): the
            # shadows follow it, as the Float64 caches do.
            src .= [3.0, 5.0]
            _DM_ESS.notify_forcing_refresh!(dm)
            d3 = ForwardDiff.derivative(rhs, 1.0)
            @test d3 ≈ c.der(src, 1.0)
            @test rhs(1.0) ≈ c.val(src, 1.0)
            @test ForwardDiff.derivative(rhs, 1.0) == d3
            results[(case, pname)] = (f0, d1, d3)
        end
    end
    @testset "the same values under every plan" begin
        for case in (:single, :chained, :live), pname in (:interpreter, :native_walked)
            @test all(map((a, b) -> all(a .=== b), results[(case, :native)], results[(case, pname)]))
        end
    end
    # The Problem's own `f!`, as a caller differentiates it (the reproduction).
    @testset "esm_problem f!, $compiler" for compiler in (:native, :interpreter)
        src = [1.0, 2.0]
        prob = _DM_ESS.esm_problem(
            _dmp_file(), (0.0, 1.0); compiler = compiler,
            const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => src)
        )
        cells = [prob.var_map["M.c[$j]"] for j in 1:3]
        key = only(k for k in keys(prob.p) if endswith(String(k), "offset"))
        u = zeros(length(prob.u0))
        rhs(o) = (du = zeros(typeof(o), length(u)); prob.f!(du, u, merge(prob.p, NamedTuple{(key,)}((o,))), 0.0); du[cells])
        @test ForwardDiff.derivative(rhs, 1.0) ≈ single.der(src, 1.0)
        h = 1.0e-6
        @test ForwardDiff.derivative(rhs, 1.0) ≈ (rhs(1.0 + h) .- rhs(1.0 - h)) ./ 2h rtol = 1.0e-6
    end
    # A reader handed dual-number parameters whose shadows were never filled
    # (it was reached without the refill) refuses, rather than answer from
    # the Float64 cache; a buffer that is not a cache is read as it is.
    @testset "a reader without the refill refuses" begin
        src = [1.0, 2.0]
        prob = _DM_ESS.esm_problem(
            _dmp_file(), (0.0, 1.0); const_arrays = Dict("W" => _DM_W),
            param_arrays = Dict("src" => src)
        )
        key = only(k for k in keys(prob.p) if endswith(String(k), "offset"))
        pd = merge(prob.p, NamedTuple{(key,)}((ForwardDiff.Dual(1.0, 1.0),)))
        T = typeof(pd[key])
        flat = prob.dm.caches["M.g"]
        handle = _DM_ESS._obs_ctx(prob).scope.pgather["M.g"].flat
        err = try
            _DM_ESS._dcache_vec(handle, pd, T)
            nothing
        catch e
            e
        end
        @test err isa _DM_ESS.TreeWalkError && err.code == "E_TREEWALK_DISCRETE_MATERIALIZE"
        @test _DM_ESS._dcache_vec(src, pd, T) === src
        @test _DM_ESS._dcache_vec(handle, prob.p, Float64) === flat
        du = zeros(T, length(prob.u0))
        prob.f!(du, prob.u0, pd, 0.0)               # the refill fills them
        @test _DM_ESS._dcache_vec(handle, pd, T) isa Vector{T}
        @test ForwardDiff.value.(_DM_ESS._dcache_vec(handle, pd, T)) == flat
    end
    @testset "timed and build-time observed reads" begin
        src = [1.0, 2.0]
        prob = _DM_ESS.esm_problem(
            _dmd_chained_file(; transitive_only = true), (0.0, 1.0);
            const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => src)
        )
        g = _dm_g(src)
        remade = _DM_ESS.remake(prob; p = Dict("offset" => ForwardDiff.Dual(3.0, 1.0)))
        for (name, expected) in (("M.g", g), ("M.h", 2 .* g))
            got = _DM_ESS.observed_field(remade, name; t = 0.0)
            @test ForwardDiff.value.(got) ≈ 3 .* expected
            @test ForwardDiff.partials.(got, 1) ≈ expected
            @test _DM_ESS.observed_field(prob, name) ≈ expected
            @test _DM_ESS.observed_field(remade, name) ≈ expected
        end
        sample = _DM_ESS.observed_field(remade, "M.sample"; u = prob.u0, t = 0.0)
        @test ForwardDiff.value.(sample) ≈ 6 .* g
        @test ForwardDiff.partials.(sample, 1) ≈ 2 .* g

        remade_float = _DM_ESS.remake(prob; p = Dict("offset" => 3.0))
        @test _DM_ESS.observed_field(remade_float, "M.h"; t = 0.0) == 6 .* g
    end
    @testset "forcing-only fills ignore scalar parameter changes" begin
        src = [1.0, 2.0]
        prob = _DM_ESS.esm_problem(
            _DM_ESS.load_path(_dm_fixture()), (0.0, 1.0);
            const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => src)
        )
        @test _DM_ESS._obs_ctx(prob).scope.pgather["M.g"].flat isa Vector{Float64}
        g = copy(prob.dm.caches["M.g"])
        src .= [3.0, 5.0]
        for offset in (ForwardDiff.Dual(1.0, 1.0), ForwardDiff.Dual(1.0, 2.0), ForwardDiff.Dual(2.0, 1.0))
            q = _DM_ESS.remake_parameters(prob, Dict("offset" => offset))
            prob.f!(zeros(typeof(offset), length(prob.u0)), prob.u0, q, 0.0)
            @test prob.dm.caches["M.g"] == g
        end
        _DM_ESS.notify_forcing_refresh!(prob)
        prob.f!(zero(prob.u0), prob.u0, prob.p, 0.0)
        @test prob.dm.caches["M.g"] ≈ _dm_g(src)
    end
    @testset "parallel first reads of a generated shadow group" begin
        src = [1.0, 2.0]
        prob = _DM_ESS.esm_problem(
            _dmp_file(), (0.0, 1.0); const_arrays = Dict("W" => _DM_W),
            param_arrays = Dict("src" => src)
        )
        handle = _DM_ESS._obs_ctx(prob).scope.pgather["M.g"].flat
        group = _DM_ESS._DCacheGroup([handle])
        q = _DM_ESS.remake_parameters(prob, Dict("offset" => ForwardDiff.Dual(1.0, 1.0)))
        prob.dm.refill!(q)
        alts = Vector{Any}(undef, 64)
        Threads.@threads for i in eachindex(alts)
            alts[i] = _DM_ESS._dcache_grp(group, q, _DM_ESS._dcache_type(q))
        end
        @test all(a -> a === first(alts), alts)
        @test ForwardDiff.partials.(only(first(alts)), 1) ≈ _dm_g(src)
    end
    if VERSION >= v"1.12"
        @testset "a same-p Float64 call still does not allocate after dual calls" begin
            dm = _DM_ESS.DiscreteMaterializer()
            f!, u0, p, _, _ = _DM_ESS.Internal.build(
                _dmp_file(); compiler = :native, initial_conditions = ics,
                const_arrays = Dict("W" => _DM_W), param_arrays = Dict("src" => [1.0, 2.0]),
                materialize_out = dm
            )
            key = only(k for k in keys(p) if endswith(String(k), "offset"))
            pd = merge(p, NamedTuple{(key,)}((ForwardDiff.Dual(1.0, 1.0),)))
            du = zero(u0); dud = zeros(eltype(pd[key]), length(u0))
            f!(du, u0, p, 0.0); f!(dud, u0, pd, 0.0); f!(du, u0, p, 0.0)
            @test (@allocated f!(du, u0, p, 0.0)) == 0
            q = collect(values(pd))
            dm.refill!(q)
            dm.refill!(q)
            @test (@allocated dm.refill!(q)) == 0
        end
    end
end
