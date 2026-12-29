# A prefix scan as a `makearray` region value, and as an operand of whole-array
# arithmetic, under compiler=:native (issue #533).
#
# EarthSciDiscretizations lowers `integral(f, lev, z_sfc, lev_nodes)` to a
# two-region `makearray` over the interfaces: the exclusive prefix scan of
# `f·dz` on interfaces 1..N and the rank-0 column total on N+1. Its centre form
# is `prefix_scan + 0.5·f·dz`, whole-array arithmetic over the aggregate. With
# the aggregate hidden inside a gather, only the per-cell build would take
# either shape, so the build fills the makearray one region at a time and lifts
# the filtered operand to its own observed (build_observed_fills.jl `_materialized_fill_equations`,
# hoist.jl `_hoist_operand_walk`), so the scans take the O(N) scan fold (a
# reverse one descending, esm-spec §4.3.1).
#
# Pinned here: native builds each shape, the scan fold fired for the forward
# scans, the right-hand side is bit-identical to the interpreter's on inputs of
# catastrophic magnitude (a reassociated fold would not reproduce them), and it
# allocates nothing on a steady call.
using Test
include("dual_helpers.jl")

using EarthSciAST
const ESM_MSR = EarthSciAST

_msr_val(k) = (1.0 - 2.0 * (k % 2)) * 10.0^(((k * 7) % 17) - 8)

_msr_set(n) = ESM_MSR.IndexSetRef(n)

_msr_agg(body, rng::Pair...) = ESM_MSR.OpExpr(
    "faq", ESM_MSR.ASTExpr[];
    output_idx = Any[first(r) for r in rng],
    ranges = Dict{String, Any}(first(r) => _msr_set(last(r)) for r in rng),
    expr_body = body
)

# ⊕_{j ⋚ k} u[cols…, j]·dz[j], over `lev`, with the output indices `out` (the
# leading column index first when there is one).
function _msr_scan(filt, out::Vector{String}, cols::Vector{String})
    rng = Dict{String, Any}("j" => _msr_set("lev"))
    for c in cols
        rng[c] = _msr_set("col")
    end
    "k" in out && (rng["k"] = _msr_set("lev"))
    body = _op("*", _idx("u", (_v(c) for c in cols)..., _v("j")), _idx("dz", _v("j")))
    return ESM_MSR.OpExpr(
        "faq", ESM_MSR.ASTExpr[]; output_idx = Any[out...], ranges = rng,
        expr_body = body, reduce = "+",
        filter = filt === nothing ? nothing : _op(filt, _v("j"), _v("k"))
    )
end

# The interface field `F` of a column (`ncol == 0`) or of `ncol` columns, as a
# two-region makearray: `scan` on interfaces 1..N, `top` on N+1. `w` integrates
# it, so the right-hand side reads every cell of `F`.
function _msr_nodes_model(n::Int, ncol::Int; filt = "<", top = :total)
    cols = ncol == 0 ? String[] : ["c"]
    lead = ncol == 0 ? Vector{Any}[] : Vector{Any}[Any[1, ncol]]
    lo_reg = Vector{Any}[lead..., Any[1, n]]
    hi_reg = Vector{Any}[lead..., Any[n + 1, n + 1]]
    topv = top === :total ? _msr_scan(nothing, cols, cols) : _n(0.0)
    F = ESM_MSR.OpExpr(
        "makearray", ESM_MSR.ASTExpr[];
        regions = [lo_reg, hi_reg],
        values = ESM_MSR.ASTExpr[_msr_scan(filt, [cols; "k"], cols), topv]
    )
    cshape = ncol == 0 ? String[] : ["col"]
    vars = Dict(
        "u" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = [cshape; "lev"]),
        "dz" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["lev"]),
        "F" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = [cshape; "lev_nodes"]),
        "w" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = [cshape; "lev_nodes"])
    )
    ci = ncol == 0 ? Pair[] : Pair["c" => "col"]
    cv = ncol == 0 ? ESM_MSR.ASTExpr[] : ESM_MSR.ASTExpr[_v("c")]
    eqs = [
        ESM_MSR.Equation(
            _v("dz"),
            _msr_agg(_op("+", _n(0.5), _op("*", _n(0.25), _v("k"))), "k" => "lev")
        ),
        ESM_MSR.Equation(_v("F"), F),
        ESM_MSR.Equation(
            _msr_agg(_Didx("w", cv..., _v("i")), ci..., "i" => "lev_nodes"),
            _msr_agg(_idx("F", cv..., _v("i")), ci..., "i" => "lev_nodes")
        ),
        ESM_MSR.Equation(
            _msr_agg(_Didx("u", cv..., _v("i")), ci..., "i" => "lev"),
            _msr_agg(_n(0.0), ci..., "i" => "lev")
        ),
    ]
    isets = Dict(
        "lev" => ESM_MSR.IndexSet("interval"; size = n),
        "lev_nodes" => ESM_MSR.IndexSet("interval"; size = n + 1)
    )
    ncol == 0 || (isets["col"] = ESM_MSR.IndexSet("interval"; size = ncol))
    return ESM_MSR.Model(vars, eqs), isets
end

# The layer-centre form: F = scan + 0.5·u·dz, whole-array arithmetic.
function _msr_centre_model(n::Int; filt = "<")
    vars = Dict(
        "u" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["lev"]),
        "dz" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["lev"]),
        "F" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["lev"]),
        "w" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["lev"])
    )
    eqs = [
        ESM_MSR.Equation(
            _v("dz"),
            _msr_agg(_op("+", _n(0.5), _op("*", _n(0.25), _v("k"))), "k" => "lev")
        ),
        ESM_MSR.Equation(
            _v("F"), _op(
                "+", _msr_scan(filt, ["k"], String[]),
                _op("*", _n(0.5), _v("u"), _v("dz"))
            )
        ),
        ESM_MSR.Equation(
            _msr_agg(_Didx("w", _v("i")), "i" => "lev"),
            _msr_agg(_idx("F", _v("i")), "i" => "lev")
        ),
        ESM_MSR.Equation(
            _msr_agg(_Didx("u", _v("i")), "i" => "lev"),
            _msr_agg(_n(0.0), "i" => "lev")
        ),
    ]
    return ESM_MSR.Model(vars, eqs), Dict("lev" => ESM_MSR.IndexSet("interval"; size = n))
end

# The scaling families' shape: `ncol` columns of `n` layers, a two-region
# makearray of a scan over the interfaces (from the surface: the strict scan
# and its total; to the top: the inclusive reverse scan and a zero lid), and a
# flux divergence of it as the state's right-hand side,
# D(u[c,l]) = -0.001 (F[c,l+1] - F[c,l]) / dz[l].
function _msr_divergence_model(n::Int, ncol::Int; top::Bool = false)
    cv = ESM_MSR.ASTExpr[_v("c")]
    lo_reg = Vector{Any}[Any[1, ncol], Any[1, n]]
    hi_reg = Vector{Any}[Any[1, ncol], Any[n + 1, n + 1]]
    F = ESM_MSR.OpExpr(
        "makearray", ESM_MSR.ASTExpr[];
        regions = [lo_reg, hi_reg],
        values = ESM_MSR.ASTExpr[
            _msr_scan(top ? ">=" : "<", ["c", "k"], ["c"]),
            top ? _n(0.0) : _msr_scan(nothing, ["c"], ["c"]),
        ]
    )
    vars = Dict(
        "u" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["col", "lev"]),
        "dz" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["lev"]),
        "F" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["col", "lev_nodes"])
    )
    div = _op(
        "/", _op(
            "*", _n(-0.001),
            _op(
                "-", _idx("F", cv..., _op("+", _v("i"), _i(1))),
                _idx("F", cv..., _v("i"))
            )
        ),
        _idx("dz", _v("i"))
    )
    eqs = [
        ESM_MSR.Equation(
            _v("dz"),
            _msr_agg(_op("+", _n(0.5), _op("*", _n(0.25), _v("k"))), "k" => "lev")
        ),
        ESM_MSR.Equation(_v("F"), F),
        ESM_MSR.Equation(
            _msr_agg(_Didx("u", cv..., _v("i")), "c" => "col", "i" => "lev"),
            _msr_agg(div, "c" => "col", "i" => "lev")
        ),
    ]
    isets = Dict(
        "lev" => ESM_MSR.IndexSet("interval"; size = n),
        "lev_nodes" => ESM_MSR.IndexSet("interval"; size = n + 1),
        "col" => ESM_MSR.IndexSet("interval"; size = ncol)
    )
    return ESM_MSR.Model(vars, eqs), isets
end

function _msr_check(model, isets; scans::Int)
    nat = ESM_MSR.Internal.build(model; index_sets = isets)
    ref = ESM_MSR.Internal.build(model; index_sets = isets, compiler = :interpreter)
    @test nat.report.stats.n_scan_folds == scans
    f!, u0, p = nat
    g!, _, q = ref
    @test length(u0) == length(ref.u0)
    for probe in (
            Float64[_msr_val(k) for k in eachindex(u0)],
            Float64[_msr_val(3k + 1) for k in eachindex(u0)],
        )
        a = zero(probe); b = zero(probe)
        f!(a, probe, p, 0.0)
        g!(b, probe, q, 0.0)
        @test reinterpret(UInt64, a) == reinterpret(UInt64, b)
    end
    if VERSION >= v"1.12"
        du = zero(u0)
        f!(du, u0, p, 0.0)
        f!(du, u0, p, 0.0)
        @test (@allocated f!(du, u0, p, 0.0)) == 0
    end
    return nat
end

# An observed `F` defined by the aggregate `def` over `fshape`, integrated by
# `w` (so the right-hand side reads every cell of `F`); `u` is `lev`-shaped.
function _msr_obs_model(def, fshape::Vector{String}, isets)
    vars = Dict(
        "u" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["lev"]),
        "dz" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["lev"]),
        "F" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = fshape),
        "w" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = fshape)
    )
    eqs = [
        ESM_MSR.Equation(
            _v("dz"),
            _msr_agg(_op("+", _n(0.5), _op("*", _n(0.25), _v("k"))), "k" => "lev")
        ),
        ESM_MSR.Equation(_v("F"), def),
        ESM_MSR.Equation(
            _msr_agg(_Didx("w", _v("i")), "i" => only(fshape)),
            _msr_agg(_idx("F", _v("i")), "i" => only(fshape))
        ),
        ESM_MSR.Equation(
            _msr_agg(_Didx("u", _v("i")), "i" => "lev"),
            _msr_agg(_n(0.0), "i" => "lev")
        ),
    ]
    return ESM_MSR.Model(vars, eqs), isets
end

# ⊕_j u[j]·dz[j] (times `dz[k]` when `outer`) over `j ∈ lev`, output `k ∈ kset`.
_msr_sum(kset; filt = nothing, outer = false) = ESM_MSR.OpExpr(
    "faq", ESM_MSR.ASTExpr[];
    output_idx = Any["k"],
    ranges = Dict{String, Any}("j" => _msr_set("lev"), "k" => _msr_set(kset)),
    expr_body = outer ? _op("*", _idx("u", _v("j")), _idx("dz", _v("j")), _idx("dz", _v("k"))) :
        _op("*", _idx("u", _v("j")), _idx("dz", _v("j"))),
    reduce = "+", filter = filt === nothing ? nothing : _op(filt, _v("j"), _v("k"))
)

# The right-hand side at an all `-0.0` state, under both compilers, bit for bit:
# every term is `-0.0`, and a non-empty sum of them is `+0.0` (esm-spec §4.3.1).
function _msr_negzero(model, isets)
    nat = ESM_MSR.Internal.build(model; index_sets = isets)
    ref = ESM_MSR.Internal.build(model; index_sets = isets, compiler = :interpreter)
    a = fill(NaN, length(nat.u0)); b = fill(NaN, length(ref.u0))
    nat.f!(a, fill(-0.0, length(a)), nat.p, 0.0)
    ref.f!(b, fill(-0.0, length(b)), ref.p, 0.0)
    @test reinterpret(UInt64, a) == reinterpret(UInt64, b)
    @test !any(x -> x === -0.0, b)
    return nat
end


@testset "prefix scan as a makearray region (#533)" begin
    @testset "a sum of -0.0 terms is +0.0 in every observed form" begin
        lev(n) = Dict("lev" => ESM_MSR.IndexSet("interval"; size = n))
        nodes(n) = Dict(
            "lev" => ESM_MSR.IndexSet("interval"; size = n),
            "lev_nodes" => ESM_MSR.IndexSet("interval"; size = n + 1)
        )
        # A plain contraction, every cell admitting every term.
        _msr_negzero(_msr_obs_model(_msr_sum("lev"; outer = true), ["lev"], lev(8))...)
        # Scans whose last (inclusive) or first (reverse inclusive) cell admits
        # every term, and the staggered strict scan's top node.
        for filt in ("<=", "<", ">=", ">")
            nat = _msr_negzero(_msr_obs_model(_msr_sum("lev"; filt = filt), ["lev"], lev(8))...)
            @test nat.report.stats.n_scan_folds == 1
        end
        nat = _msr_negzero(
            _msr_obs_model(
                _msr_sum("lev_nodes"; filt = "<"),
                ["lev_nodes"], nodes(12)
            )...
        )
        @test nat.report.stats.n_scan_folds == 1
        # The makearray of a scan and its column total (one staggered scan),
        # and the to-top form.
        for (ncol, kw) in ((0, (;)), (7, (;)), (0, (filt = ">=", top = :zero)))
            _msr_negzero(_msr_nodes_model(12, ncol; kw...)...)
        end
    end

    @testset "column, from the surface: scan + rank-0 total" begin
        m, is = _msr_nodes_model(16, 0)
        _msr_check(m, is; scans = 1)
    end
    @testset "column, to the top: reverse scan + constant" begin
        # A reverse scan folds from the top (esm-spec §4.3.1), as one
        # descending scan fold.
        m, is = _msr_nodes_model(16, 0; filt = ">=", top = :zero)
        _msr_check(m, is; scans = 1)
        m, is = _msr_nodes_model(12, 7; filt = ">=", top = :zero)
        _msr_check(m, is; scans = 1)
    end
    @testset "inclusive forward scan region" begin
        m, is = _msr_nodes_model(9, 0; filt = "<=")
        _msr_check(m, is; scans = 1)
    end
    @testset "many columns: rank-2 scan region + per-column total" begin
        m, is = _msr_nodes_model(12, 7)
        _msr_check(m, is; scans = 1)
    end
    @testset "layer centres: scan as an operand of whole-array arithmetic" begin
        m, is = _msr_centre_model(16)
        _msr_check(m, is; scans = 1)
        m, is = _msr_centre_model(16; filt = ">=")
        _msr_check(m, is; scans = 1)
    end
    @testset "a scan's flux divergence is one pass over the columns" begin
        # The column scan (scan_fused.jl): term, fold and the divergence that
        # reads the interfaces below and above each layer, in one nest over the
        # columns of each level. Bit-identical to the interpreter, and through
        # ForwardDiff, where the nest runs column by column.
        for top in (false, true), ncol in (3, 40)
            m, is = _msr_divergence_model(10, ncol; top = top)
            nat = ESM_MSR.Internal.build(m; index_sets = is)
            tally = nat.report.counts
            @test get(tally, :scan_colscan, 0) == 1
            @test get(tally, :scan_colscan_consumer, 0) == 1
            _msr_check(m, is; scans = 1)
            ref = ESM_MSR.Internal.build(m; index_sets = is, compiler = :interpreter)
            u = Float64[_msr_val(k) for k in eachindex(nat.u0)]
            seed = Float64[isodd(k) ? 1.0 : -0.5 for k in eachindex(u)]
            jd(f, p) = dual_derivative(
                x -> (du = zeros(typeof(x), length(u)); f(du, u .+ x .* seed, p, 0.0); du), 0.0
            )
            @test reinterpret(UInt64, jd(nat.f!, nat.p)) == reinterpret(UInt64, jd(ref.f!, ref.p))
        end
    end

    @testset "a long column builds natively" begin
        m, is = _msr_nodes_model(4096, 0)
        nat = ESM_MSR.Internal.build(m; index_sets = is)
        @test nat.report.stats.n_scan_folds == 1
    end

    @testset "scan + total regions are one staggered scan" begin
        # From the surface: one equation over the whole box, the scan's range
        # extended by the total's cell. To the top (a reverse scan beside a
        # constant) stays two regions.
        fdef(m, is) = ESM_MSR._resolve_isr(
            only(
                e for e in m.equations
                    if e.lhs isa ESM_MSR.VarExpr && e.lhs.name == "F"
            ).rhs, is
        )
        for ncol in (0, 7)
            m, is = _msr_nodes_model(12, ncol)
            dims = ncol == 0 ? [13] : [7, 13]
            @test length(ESM_MSR._materialized_fill_equations("F", fdef(m, is), dims)) == 1
        end
        m, is = _msr_nodes_model(12, 0; filt = ">=", top = :zero)
        @test length(ESM_MSR._materialized_fill_equations("F", fdef(m, is), [13])) == 2
        m, is = _msr_nodes_model(12, 0; filt = "<=")
        @test length(ESM_MSR._materialized_fill_equations("F", fdef(m, is), [13])) == 2
    end

    @testset "column folds keep affine slots compact on a sliced state box" begin
        layout = ESM_MSR.StateLayout(["scalar"], ["u" => ([1, 1], [7, 6])])
        lhs = _Didx("u", _v("i"), _v("j"))
        for rev in (false, true)
            fold = ESM_MSR._build_scan_fold(
                2, true, ["i", "j"], [2:4, 3:5], lhs, layout, "+", 0.0; reverse = rev
            )
            lev = rev ? (5:-1:3) : (3:5)
            want = [ESM_MSR._vm_slot(layout, "u", [i, j]) for i in 2:4 for j in lev]
            @test fold.slots isa ESM_MSR._ColumnScanSlots
            @test collect(fold.slots) == want
            @test extrema(fold.slots) == extrema(want)
            @test (fold.lstride, fold.kstride) == (1, rev ? -7 : 7)
        end
    end

    @testset "a strided fold equals the lane-by-lane fold" begin
        # Lanes fastest, levels `nc` apart: the level-by-level walk must give
        # every slot the bits the lane walk gives it, for each ⊕ and window.
        # A reverse scan's lanes run down the axis (`kstride < 0`).
        nc, nk = 9, 6
        for down in (false, true),
                (op, z) in ((:+, 0.0), (:*, 1.0), (:max, -Inf), (:min, Inf)), inc in (true, false)
            ks = down ? (nk:-1:1) : (1:nk)
            slots = Int[c + (k - 1) * nc for c in 1:nc for k in ks]
            S = ESM_MSR._ScanFold(slots, nk, op, z, inc)
            @test (S.lstride, S.kstride) == (1, down ? -nc : nc)
            x = Float64[_msr_val(k) for k in 1:(nc * nk)]
            ref = copy(x)
            f = op === :+ ? (+) : op === :* ? (*) : op === :max ? max : min
            for c in 1:nc
                acc = z
                for k in ks
                    s = c + (k - 1) * nc
                    t = ref[s]
                    if inc
                        acc = f(acc, t); ref[s] = acc
                    else
                        ref[s] = acc; acc = f(acc, t)
                    end
                end
            end
            ESM_MSR._apply_scan_fold!(x, S)
            @test reinterpret(UInt64, x) == reinterpret(UInt64, ref)
        end
    end

    @testset "a reverse strided fold's extent covers every lane and level" begin
        # Lanes 1..4 ascending, levels 4 apart running down from the top. The
        # span is the min/max over the corners, not lane 1's first level to the
        # last lane's last level.
        nc, nk = 4, 3
        slots = Int[c + (k - 1) * nc for c in 1:nc for k in nk:-1:1]
        S = ESM_MSR._ScanFold(slots, nk, :+, 0.0, true)
        @test S.kstride == -nc
        @test ESM_MSR._scan_strided_extent(S, 1, nc) == extrema(slots)
        @test ESM_MSR._scan_strided_extent(S, 2, 3) == (2, 11)
        Sf = ESM_MSR._ScanFold(Int[c + (k - 1) * nc for c in 1:nc for k in 1:nk], nk, :+, 0.0, true)
        @test ESM_MSR._scan_strided_extent(Sf, 1, nc) == (1, 12)
        # On the two-buffer slot space with the state ending inside the span,
        # the fold must stay on the whole view and give the plain vector's bits.
        for inc in (true, false)
            S = ESM_MSR._ScanFold(slots, nk, :+, 0.0, inc)
            x = Float64[_msr_val(k) for k in 1:(nc * nk)]
            ref = copy(x)
            ESM_MSR._apply_scan_fold!(ref, S)
            st, ob = x[1:2], x[3:end]
            ESM_MSR._apply_scan_fold!(ESM_MSR._ObsSplitVec(st, ob, 2), S)
            @test reinterpret(UInt64, [st; ob]) == reinterpret(UInt64, ref)
        end
    end

    @testset "regions that overlap or leave a gap are not split" begin
        scan = _msr_scan("<", ["k"], String[])
        ma(regs) = ESM_MSR.OpExpr(
            "makearray", ESM_MSR.ASTExpr[];
            regions = Vector{Vector{Vector{Any}}}([Vector{Vector{Any}}(r) for r in regs]), values = ESM_MSR.ASTExpr[scan, _n(1.0)]
        )
        @test length(
            ESM_MSR._makearray_region_fills(
                "F",
                ma([Any[Any[1, 4]], Any[Any[5, 5]]]), [5]
            )
        ) == 2
        @test ESM_MSR._makearray_region_fills(
            "F",
            ma([Any[Any[1, 4]], Any[Any[4, 5]]]), [5]
        ) === nothing
        @test ESM_MSR._makearray_region_fills(
            "F",
            ma([Any[Any[1, 3]], Any[Any[5, 5]]]), [5]
        ) === nothing
        # No filtered or gated region value: the single gather equation.
        plain = ESM_MSR.OpExpr(
            "makearray", ESM_MSR.ASTExpr[];
            regions = [Vector{Any}[Any[1, 4]], Vector{Any}[Any[5, 5]]],
            values = ESM_MSR.ASTExpr[_n(2.0), _n(1.0)]
        )
        @test ESM_MSR._makearray_region_fills("F", plain, [5]) === nothing
    end
end

# The extent of an assembled makearray (esm-spec §4.3.2): `1 … max stop` on each
# axis over the NON-EMPTY regions, positions absolute (a cell no region covers
# reads 0), an empty region (a `[start, start - 1]` pair on any axis)
# contributing nothing — not to the extent, not to any cell, and its value is
# never evaluated — and 0 on every axis when every region is empty.
_msr_regions(regs...) = Vector{Vector{Vector{Any}}}([Vector{Vector{Any}}(r) for r in regs])

function _msr_extent_model(regs, vals; shape = ["n3"], inline = false)
    F = ESM_MSR.OpExpr(
        "makearray", ESM_MSR.ASTExpr[];
        regions = _msr_regions(regs...), values = ESM_MSR.ASTExpr[vals...]
    )
    vars = Dict(
        "w" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["n3"])
    )
    eqs = ESM_MSR.Equation[]
    read = if inline
        _op("index", F, _v("i"))
    else
        vars["F"] = shape === nothing ?
            ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0) :
            ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = shape)
        push!(eqs, ESM_MSR.Equation(_v("F"), F))
        _idx("F", _v("i"))
    end
    push!(eqs, ESM_MSR.Equation(_msr_agg(_Didx("w", _v("i")), "i" => "n3"), _msr_agg(read, "i" => "n3")))
    return ESM_MSR.Model(vars, eqs), Dict("n3" => ESM_MSR.IndexSet("interval"; size = 3))
end

# `D(w) = F`, so the right-hand side at any state is the assembled array.
function _msr_assembled(model, isets, compiler)
    b = ESM_MSR.Internal.build(model; index_sets = isets, compiler = compiler)
    du = fill(NaN, length(b.u0))
    b.f!(du, zero(b.u0), b.p, 0.0)
    return du
end

@testset "makearray extent: 1 … max stop over non-empty regions (esm-spec §4.3.2)" begin
    @testset "the extent helper" begin
        @test ESM_MSR._makearray_extents(_msr_regions([Any[2, 3]])) == [3]
        @test ESM_MSR._makearray_extents(_msr_regions([Any[1, 3]], [Any[101, 100]])) == [3]
        # Empty on one axis makes the whole region empty, its other bounds too.
        @test ESM_MSR._makearray_extents(
            _msr_regions([Any[1, 2], Any[1, 4]], [Any[50, 60], Any[7, 6]])
        ) == [2, 4]
        @test ESM_MSR._makearray_extents(_msr_regions([Any[1, 0]], [Any[101, 100]])) == [0]
        @test ESM_MSR._makearray_extents(_msr_regions([Any[1, 0], Any[3, 9]])) == [0, 0]
        @test ESM_MSR._makearray_region_empty([Any[3, 2]])
        @test !ESM_MSR._makearray_region_empty([Any[3, 3]])
        # A shapeless observed's setup extent reads the same rule.
        ma(regs...) = ESM_MSR.OpExpr(
            "makearray", ESM_MSR.ASTExpr[];
            regions = _msr_regions(regs...), values = ESM_MSR.ASTExpr[_n(1.0) for _ in regs]
        )
        for (m, want) in (
                (ma([Any[2, 3]]), [3]),
                (ma([Any[1, 3]], [Any[101, 100]]), [3]),
                (ma([Any[1, 0]], [Any[101, 100]]), [0]),
            )
            @test ESM_MSR._setup_wholearray_extents(m, String[], Dict(), Dict()) == want
        end
    end

    # The empty region's value reads `w` far outside its 3 cells: evaluated or
    # built, it would fail.
    poison = _op("index", _v("w"), _i(100))
    for compiler in (:interpreter, :native)
        @testset "assembled under $compiler" begin
            for kw in ((;), (; shape = nothing), (; inline = true))
                m, is = _msr_extent_model([[Any[2, 3]]], [_n(5.0)]; kw...)
                @test _msr_assembled(m, is, compiler) == [0.0, 5.0, 5.0]
                m, is = _msr_extent_model([[Any[1, 3]], [Any[101, 100]]], [_n(4.0), poison]; kw...)
                @test _msr_assembled(m, is, compiler) == [4.0, 4.0, 4.0]
                # An empty region overwrites nothing, wherever it sits.
                m, is = _msr_extent_model(
                    [[Any[1, 3]], [Any[3, 2]], [Any[2, 2]]], [_n(4.0), poison, _n(7.0)]; kw...
                )
                @test _msr_assembled(m, is, compiler) == [4.0, 7.0, 4.0]
            end
        end
    end

    # Every region empty: extent 0, an array of the regions' rank with no
    # elements. A read past the extent reads 0 (the uncovered-cell value, as
    # past a non-empty one), and a reduction over the empty array is its
    # identity. The two compilers must agree on every form.
    @testset "every region empty under $compiler" for compiler in (:interpreter, :native)
        empty_regs = [[Any[1, 0]], [Any[5, 4]]]
        empty_vals = [_n(1.0), poison]
        ma() = ESM_MSR.OpExpr(
            "makearray", ESM_MSR.ASTExpr[];
            regions = _msr_regions(empty_regs...), values = ESM_MSR.ASTExpr[empty_vals...]
        )
        n0 = "n0" => ESM_MSR.IndexSet("interval"; size = 0)
        # The whole observed (shapeless, or shaped over a size-0 index set)
        # and an inline read, each read at every cell of `n3`.
        for kw in ((; shape = nothing), (; shape = ["n0"]), (; inline = true))
            m, is = _msr_extent_model(empty_regs, empty_vals; kw...)
            @test _msr_assembled(m, merge(is, Dict(n0)), compiler) == [0.0, 0.0, 0.0]
        end
        # Whole-array arithmetic on it is an array of no elements too, so a
        # read of it is past its extent (esm-spec §4.3.3).
        m, is = _msr_extent_model([[Any[1, 3]]], [_n(0.0)]; inline = true)
        m.equations[1] = ESM_MSR.Equation(
            m.equations[1].lhs,
            _msr_agg(_op("index", _op("+", ma(), _n(1.0)), _v("i")), "i" => "n3")
        )
        @test _msr_assembled(m, is, compiler) == [0.0, 0.0, 0.0]
        # A sum over it: inline, over an observed shaped by the size-0 index
        # set, and over `n3` (every read past the extent).
        sum_over(read, set) = ESM_MSR.OpExpr(
            "faq", ESM_MSR.ASTExpr[]; output_idx = Any[],
            ranges = Dict{String, Any}("j" => _msr_set(set)), expr_body = read, reduce = "+"
        )
        for (read, set) in (
                (_op("index", ma(), _v("j")), "n0"),
                (_idx("F", _v("j")), "n0"),
                (_op("index", ma(), _v("j")), "n3"),
            )
            vars = Dict(
                "w" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["n3"]),
                "F" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["n0"])
            )
            eqs = [
                ESM_MSR.Equation(_v("F"), ma()),
                ESM_MSR.Equation(
                    _msr_agg(_Didx("w", _v("i")), "i" => "n3"),
                    _msr_agg(_op("+", sum_over(read, set), _n(2.0)), "i" => "n3")
                ),
            ]
            isets = Dict("n3" => ESM_MSR.IndexSet("interval"; size = 3), n0)
            @test _msr_assembled(ESM_MSR.Model(vars, eqs), isets, compiler) == [2.0, 2.0, 2.0]
        end
        # A state over the size-0 index set whose derivative is the array.
        vars = Dict(
            "w" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["n3"]),
            "y" => ESM_MSR.ModelVariable(ESM_MSR.UnknownVariable; default = 0.0, shape = ["n0"])
        )
        eqs = [
            ESM_MSR.Equation(_msr_agg(_Didx("w", _v("i")), "i" => "n3"), _msr_agg(_n(1.0), "i" => "n3")),
            ESM_MSR.Equation(_op("D", _v("y"); wrt = "t"), ma()),
        ]
        isets = Dict("n3" => ESM_MSR.IndexSet("interval"; size = 3), n0)
        @test _msr_assembled(ESM_MSR.Model(vars, eqs), isets, compiler) == [1.0, 1.0, 1.0]
    end
end
