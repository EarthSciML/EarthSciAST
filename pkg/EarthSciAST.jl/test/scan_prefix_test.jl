# Differential + behavioural test for CUMULATIVE (prefix) reductions on the
# O(N) scan path (tree_walk/scan.jl).
#
# A prefix reduction is an ordinary `faq` whose `filter` admits the
# monotone window `j <= i` (esm-spec §4.3.1). The build recognizes the FORWARD
# variants and splits them into a term pass (an ordinary affine/elementwise
# body with the contracted symbol renamed to the output symbol) plus an O(N)
# accumulation over `du`, instead of the O(N²) guarded fold
# `_unrolled_contraction_body` would emit.
#
# What is pinned here:
#   * BIT-IDENTITY against the per-cell reference (`compiler=:interpreter`), which
#     never sees the rewrite, and against the affine-interpreted tier
#     under the same compiler. Inputs are catastrophic-cancellation magnitudes
#     with sign flips, so a re-association would show as a mismatch rather than
#     a last-ulp rounding difference.
#   * The rewrite actually FIRED (`n_scan_folds`, cascade `:scan`) — otherwise a
#     silent decline would make every comparison pass trivially.
#   * The decline conditions: reverse scans, and bodies that reference the
#     scanned output symbol, must keep the triangular path AND stay correct.
using Test
using EarthSciAST
using ForwardDiff
include("testutils.jl")
include("dual_testutils.jl")
const ESM = EarthSciAST

# Catastrophic magnitudes with sign flips (1e-8 … 1e8): a fold evaluated in a
# different association order does not reproduce these bit-for-bit.
_sc_val(k) = (1.0 - 2.0 * (k % 2)) * 10.0^(((k * 7) % 17) - 8)

_bits(v::AbstractVector{Float64}) = reinterpret(UInt64, v)

# D(c[i]) = ⊕_{j ⋚ i} body(j), with `u` a state so the RHS reads real values.
# `u` is held fixed (D(u)=0) so the equation under test owns `c` alone.
function _scan_model(n::Int; filt = "<=", reduce = "+", body = nothing)
    vars = Dict(
        "u" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0),
        "c" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0)
    )
    b = body === nothing ? _idx("u", _v("j")) : body
    rhs = ESM.OpExpr(
        "faq", ESM.ASTExpr[]; output_idx = Any["i"], expr_body = b,
        ranges = Dict("i" => [1, n], "j" => [1, n]), reduce = reduce,
        filter = _op(filt, _v("j"), _v("i"))
    )
    return ESM.Model(
        vars, [
            ESM.Equation(_ao1(_Didx("c", _v("i")), "i", 1, n), rhs),
            ESM.Equation(_ao1(_Didx("u", _v("i")), "i", 1, n), _ao1(_n(0.0), "i", 1, n)),
        ]
    )
end

# The STAGGERED shape: `c` lives on n+1 NODES, the terms on n CENTRES, so the
# window `j < i` admits every centre below node `i`. `u` is sized to the term
# axis, which is what makes the last node's term nonexistent — the case the
# term build must not be asked to construct.
function _scan_model_staggered(n::Int; filt = "<", reduce = "+")
    vars = Dict(
        "u" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0),
        "c" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0)
    )
    rhs = ESM.OpExpr(
        "faq", ESM.ASTExpr[]; output_idx = Any["i"],
        expr_body = _idx("u", _v("j")),
        ranges = Dict("i" => [1, n + 1], "j" => [1, n]), reduce = reduce,
        filter = _op(filt, _v("j"), _v("i"))
    )
    return ESM.Model(
        vars, [
            ESM.Equation(_ao1(_Didx("c", _v("i")), "i", 1, n + 1), rhs),
            ESM.Equation(_ao1(_Didx("u", _v("i")), "i", 1, n), _ao1(_n(0.0), "i", 1, n)),
        ]
    )
end

# Build and evaluate one RHS at the catastrophic state vector.
# `tier` selects which evaluation path produces `du`:
#   :scan   — the default build (the rewrite fires)
#   :ref    — `compiler=:interpreter`: no affine tier, no codegen tier and a
#             prelude refilled in full on every call, all at once, which is the
#             one reference the vocabulary offers
function _scan_du(model; tier = :scan)
    return let compiler = tier === :ref ? :interpreter : :native
        f!, u0, p, _t, vm, rep = ESM.Internal.build(model; compiler = compiler)
        u = Float64[_sc_val(k) for k in 1:length(u0)]
        du = (buf = zero(u0); f!(buf, u, p, 0.0); buf)
        (du = du, vm = vm, diag = rep.stats, tally = rep.counts)
    end
end

@testset "cumulative (prefix) reductions — O(N) scan" begin

    @testset "forward scan ≡ per-cell reference, bitwise" begin
        for n in (1, 2, 3, 8, 33, 64), filt in ("<=", "<"),
                red in ("+", "*", "max", "min")
            m = _scan_model(n; filt = filt, reduce = red)
            a = _scan_du(m)
            @test a.diag.n_scan_folds == 1            # the rewrite FIRED
            @test get(a.tally, :scan, 0) == 1
            # …and its term compiled into the fold's own pass (scan_fused.jl).
            @test get(a.tally, :scan_fused, 0) == 1
            @test _bits(a.du) == _bits(_scan_du(m; tier = :ref).du)
        end
    end

    @testset "fused scan over several lanes, and through ForwardDiff" begin
        # c[i, k] = ⊕_{j ⋚ i} u[j, k] * w: one lane per k, each lane folded
        # whole by whichever thread runs it.
        n, nk = 9, 5
        for filt in ("<=", "<"), red in ("+", "*", "max", "min")
            vars = Dict(
                "u" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0),
                "c" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0)
            )
            rhs = ESM.OpExpr(
                "faq", ESM.ASTExpr[]; output_idx = Any["i", "k"],
                expr_body = _op("*", _idx("u", _v("j"), _v("k")), _n(0.75)),
                ranges = Dict("i" => [1, n], "j" => [1, n], "k" => [1, nk]),
                reduce = red, filter = _op(filt, _v("j"), _v("i"))
            )
            zero2 = ESM.OpExpr(
                "faq", ESM.ASTExpr[]; output_idx = Any["i", "k"],
                expr_body = _n(0.0), ranges = Dict("i" => [1, n], "k" => [1, nk])
            )
            lhs(v) = ESM.OpExpr(
                "faq", ESM.ASTExpr[]; output_idx = Any["i", "k"],
                expr_body = _Didx(v, _v("i"), _v("k")),
                ranges = Dict("i" => [1, n], "k" => [1, nk])
            )
            m = ESM.Model(
                vars, [
                    ESM.Equation(lhs("c"), rhs),
                    ESM.Equation(lhs("u"), zero2),
                ]
            )
            a = _scan_du(m)
            @test a.diag.n_scan_folds == 1
            @test get(a.tally, :scan_fused, 0) == 1
            @test _bits(a.du) == _bits(_scan_du(m; tier = :ref).du)
        end
        # Dual numbers take the same generated fold: the Jacobian column is the
        # reference build's, bit for bit.
        m = _scan_model(16; body = _op("*", _idx("u", _v("j")), _idx("u", _v("j"))))
        fn, u0n, pn, _ = ESM.Internal.build(m; compiler = :native)
        fi, u0i, pi_, _ = ESM.Internal.build(m; compiler = :interpreter)
        u = Float64[_sc_val(k) for k in 1:length(u0n)]
        seed = Float64[isodd(k) ? 1.0 : -0.5 for k in 1:length(u)]
        jd(f, p) = dual_derivative(
            s -> (du = zeros(typeof(s), length(u)); f(du, u .+ s .* seed, p, 0.0); du), 0.0
        )
        @test _bits(jd(fn, pn)) == _bits(jd(fi, pi_))
    end

    @testset "running totals are the expected values" begin
        # u[i] = i via an explicit IC, so the prefix sums are the triangular
        # numbers and the strict variant is shifted by one.
        n = 6
        for (filt, expected) in (
                ("<=", cumsum(1.0:n)),
                ("<", [0.0; cumsum(1.0:(n - 1))]),
            )
            m = _scan_model(n; filt = filt)
            ics = Dict("M.u[$i]" => Float64(i) for i in 1:n)
            f!, u0, p, _t, vm, rep = ESM.Internal.build(m; initial_conditions = ics)
            diag = rep.stats
            du = zero(u0); f!(du, u0, p, 0.0)
            @test diag.n_scan_folds == 1
            @test [du[vm["M.c[$i]"]] for i in 1:n] == collect(expected)
        end
    end

    @testset "reverse extrema scans keep the lowest-index tangent" begin
        walked = ESM._plan_with(ESM._compiler_plan(:native); strict = false, codegen = false)
        vars = Dict(v => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0) for v in ("u", "c"))
        box(body) = ESM.OpExpr(
            "faq", ESM.ASTExpr[]; output_idx = Any["col", "i"], expr_body = body,
            ranges = Dict("col" => [1, 2], "i" => [1, 3])
        )
        for red in ("max", "min"), (filt, expected) in ((">=", [1.0, 2.0, 3.0]), (">", [2.0, 3.0, 0.0]))
            zerobar = red == "max" ? -Inf : Inf
            rhs = ESM.OpExpr(
                "faq", ESM.ASTExpr[]; output_idx = Any["col", "i"],
                expr_body = _idx("u", _v("col"), _v("j")),
                ranges = Dict("col" => [1, 2], "i" => [1, 3], "j" => [1, 3]),
                reduce = red, filter = _op(filt, _v("j"), _v("i"))
            )
            m = ESM.Model(
                vars, [
                    ESM.Equation(box(_Didx("c", _v("col"), _v("i"))), rhs),
                    ESM.Equation(box(_Didx("u", _v("col"), _v("i"))), box(_n(0.0))),
                ]
            )
            for compiler in (:native, walked, :interpreter)
                f!, u0, p, _, vm, rep = ESM.Internal.build(m; compiler)
                @test rep.stats.n_scan_folds == Int(compiler !== :interpreter)
                @test get(rep.counts, :scan_colscan, 0) == Int(compiler === :native)
                u = ForwardDiff.Dual.(ones(length(u0)), zeros(length(u0)))
                for col in 1:2, i in 1:3
                    # An admitted value equal to the identity still owns its tangent.
                    u[vm["M.u[$col,$i]"]] = ForwardDiff.Dual(col == 1 ? 1.0 : zerobar, Float64(i))
                end
                du = similar(u)
                f!(du, u, p, 0.0)
                for col in 1:2
                    suffix = [du[vm["M.c[$col,$i]"]] for i in 1:3]
                    @test ForwardDiff.value.(suffix) == [col == 1 && d != 0 ? 1.0 : zerobar for d in expected]
                    @test [ForwardDiff.partials(d)[1] for d in suffix] == expected
                end
            end
        end
    end

    @testset "empty window takes the semiring identity, not zero" begin
        # Strict `j < i` at cell 1 reduces over the EMPTY set (esm-spec §4.3.1).
        # Under `max` that is -Inf, which is exactly the case a hardcoded 0.0
        # identity gets wrong (and did, in the Python port, until this pattern
        # was fixtured).
        m = _scan_model(4; filt = "<", reduce = "max")
        a = _scan_du(m)
        @test a.diag.n_scan_folds == 1
        @test a.du[a.vm["M.c[1]"]] == -Inf
        @test _bits(a.du) == _bits(_scan_du(m; tier = :ref).du)
    end

    @testset "mirrored spelling `i >= j` is the same forward scan" begin
        n = 16
        m = _scan_model(n)                                   # j <= i
        vars = Dict(
            "u" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0),
            "c" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0)
        )
        rhs = ESM.OpExpr(
            "faq", ESM.ASTExpr[]; output_idx = Any["i"],
            expr_body = _idx("u", _v("j")), ranges = Dict("i" => [1, n], "j" => [1, n]),
            reduce = "+", filter = _op(">=", _v("i"), _v("j"))
        )   # i >= j
        mirror = ESM.Model(
            vars, [
                ESM.Equation(_ao1(_Didx("c", _v("i")), "i", 1, n), rhs),
                ESM.Equation(_ao1(_Didx("u", _v("i")), "i", 1, n), _ao1(_n(0.0), "i", 1, n)),
            ]
        )
        b = _scan_du(mirror)
        @test b.diag.n_scan_folds == 1
        @test _bits(_scan_du(m).du) == _bits(b.du)
    end

    @testset "reverse scan folds descending, in one pass" begin
        # `j >= i` / `j > i` fold from the TOP (esm-spec §4.3.1): cell i is
        # `((0̄ ⊕ u_N) ⊕ u_{N-1}) ⊕ … ⊕ u_i`, so one accumulator walking down
        # the axis computes every cell, and the interpreter folds the same way.
        for filt in (">=", ">"), red in ("+", "*", "max", "min"), n in (1, 2, 8, 33)
            m = _scan_model(n; filt = filt, reduce = red)
            a = _scan_du(m)
            @test a.diag.n_scan_folds == 1
            @test get(a.tally, :scan, 0) == 1
            ref = _scan_du(m; tier = :ref)
            @test _bits(a.du) == _bits(ref.du)
            if red == "+"
                # The descending left fold, by hand.
                u = Float64[_sc_val(k) for k in 1:(2n)]
                uv = [u[a.vm["M.u[$j]"]] for j in 1:n]
                want = [
                    foldl(
                        +, (uv[j] for j in n:-1:1 if (filt == ">=" ? j >= i : j > i));
                        init = 0.0
                    ) for i in 1:n
                ]
                @test _bits([ref.du[a.vm["M.c[$i]"]] for i in 1:n]) == _bits(want)
            end
        end
        # The mirrored spelling `i <= j` is the same reverse scan.
        m = _scan_model(8; filt = ">=")
        mirror = _scan_model(8; filt = ">=")
        f = mirror.equations[1].rhs
        mirror.equations[1] = ESM.Equation(
            mirror.equations[1].lhs,
            ESM.reconstruct(f; filter = _op("<=", _v("i"), _v("j")))
        )
        @test _bits(_scan_du(mirror).du) == _bits(_scan_du(m).du)
        @test _scan_du(mirror).diag.n_scan_folds == 1
    end

    @testset "body referencing the scanned symbol declines" begin
        # term = u[j] * u[i] depends on the output cell, so cells share nothing.
        # This is the condition that makes the rewrite sound rather than fast.
        m = _scan_model(8; body = _op("*", _idx("u", _v("j")), _idx("u", _v("i"))))
        a = _scan_du(m)
        @test a.diag.n_scan_folds == 0
        @test _bits(a.du) == _bits(_scan_du(m; tier = :ref).du)
    end

    @testset "measure-weighted term (a cumulative integral)" begin
        # u[j]*dx[j] — a body with real arithmetic in it, not a bare gather.
        n = 12
        m = _scan_model(n; body = _op("*", _idx("u", _v("j")), _n(0.25)))
        a = _scan_du(m)
        @test a.diag.n_scan_folds == 1
        @test _bits(a.du) == _bits(_scan_du(m; tier = :ref).du)
    end

    @testset "staggered scan: output on the NODES, terms on the CENTRES" begin
        # `c[i] = ⊕_{j < i} u[j]` with `i` over n+1 nodes and `j` over n centres
        # — how a cumulative flux is spelled on a staggered grid (ReSEACT's
        # diagnosed vertical air-mass flux Mz over lev_nodes contracting lev).
        # Same prefix recurrence as the same-range strict scan, run one step
        # further, so it must take the O(N) path and stay bitwise exact.
        for n in (1, 2, 3, 8, 33), red in ("+", "*", "max", "min")
            m = _scan_model_staggered(n; reduce = red)
            a = _scan_du(m)
            @test a.diag.n_scan_folds == 1            # the rewrite FIRED
            @test get(a.tally, :scan, 0) == 1
            # The last node has no term, so the two-pass form runs it.
            @test get(a.tally, :scan_fused, 0) == 0
            @test _bits(a.du) == _bits(_scan_du(m; tier = :ref).du)
        end
    end

    @testset "staggered running totals, including the last node" begin
        # u[i] = i, so the nodes carry [0, 1, 3, 6, …] — and the LAST node is the
        # one the term build never writes (it has no centre of its own), so a
        # fold that stopped one short would show up right here.
        n = 6
        m = _scan_model_staggered(n)
        ics = Dict("M.u[$i]" => Float64(i) for i in 1:n)
        f!, u0, p, _t, vm, rep = ESM.Internal.build(m; initial_conditions = ics)
        diag = rep.stats
        du = zero(u0); f!(du, u0, p, 0.0)
        @test diag.n_scan_folds == 1
        @test [du[vm["M.c[$i]"]] for i in 1:(n + 1)] == [0.0; cumsum(1.0:n)]
    end

    @testset "staggered empty window keeps the semiring identity" begin
        # Node 1 reduces over the empty set even though the axis is longer than
        # the term axis; under `max` that is -Inf, not 0.0.
        m = _scan_model_staggered(4; reduce = "max")
        a = _scan_du(m)
        @test a.diag.n_scan_folds == 1
        @test a.du[a.vm["M.c[1]"]] == -Inf
        @test _bits(a.du) == _bits(_scan_du(m; tier = :ref).du)
    end

    @testset "staggered declines that must stay on the triangular path" begin
        # INCLUSIVE `j <= i` over a longer output axis would need a term at the
        # last node, which does not exist — decline, and stay correct.
        m = _scan_model_staggered(8; filt = "<=")
        a = _scan_du(m)
        @test a.diag.n_scan_folds == 0
        @test _bits(a.du) == _bits(_scan_du(m; tier = :ref).du)
        # Terms offset from the FRONT (`j` over 2..n+1) are not a prefix
        # recurrence on this axis at all.
        n = 8
        vars = Dict(
            "u" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0),
            "c" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0)
        )
        rhs = ESM.OpExpr(
            "faq", ESM.ASTExpr[]; output_idx = Any["i"],
            expr_body = _idx("u", _v("j")),
            ranges = Dict("i" => [1, n + 1], "j" => [2, n + 1]), reduce = "+",
            filter = _op("<", _v("j"), _v("i"))
        )
        front = ESM.Model(
            vars, [
                ESM.Equation(_ao1(_Didx("c", _v("i")), "i", 1, n + 1), rhs),
                ESM.Equation(
                    _ao1(_Didx("u", _v("i")), "i", 1, n + 1),
                    _ao1(_n(0.0), "i", 1, n + 1)
                ),
            ]
        )
        b = _scan_du(front)
        @test b.diag.n_scan_folds == 0
        @test _bits(b.du) == _bits(_scan_du(front; tier = :ref).du)
    end

    @testset "identity gather over a CONTRACTING producer unwraps" begin
        # A materialized array observed's fill arrives as `index(<def>, i…)`
        # (`_materialized_fill_equation`), which hides the aggregate from
        # `_compile_faq_equation!` — `rhs.op` is `index`, so `contract_names`
        # never gets populated and NONE of the contraction machinery runs (no
        # scan detection, no unrolled fold, no runtime contraction loop). The
        # affine build is then handed `index(<contracting aggregate>, i…)`, which
        # it cannot model, and the whole equation drops to the per-cell tier.
        # `_unwrap_identity_gather` lifts the wrapper whenever the producer
        # actually contracts — originally a prefix-scan-only exception, widened
        # once `_derive_lane_repl` stopped folding const lanes by sampled values.
        n = 8
        ranges_d = Dict{String, Any}("_mo0" => Any[1, n + 1])
        mkagg(; filt = "<", jrange = Any[1, n], out = ["gke"], red = "+") =
            ESM.OpExpr(
            "faq", ESM.ASTExpr[]; output_idx = Any[out...],
            expr_body = _idx("u", _v("gk")),
            ranges = Dict{String, Any}("gke" => Any[1, n + 1], "gk" => jrange),
            reduce = red, filter = (
                filt === nothing ? nothing :
                    _op(filt, _v("gk"), _v("gke"))
            )
        )
        gather(a) = _op("index", a, _v("_mo0"))

        unwrapped(a) = begin
            got = ESM._unwrap_identity_gather(gather(a), ["_mo0"], ranges_d)
            got isa ESM.OpExpr && ESM._is_faq_op(got.op) &&
                ESM._output_idx_strings(got) == ["_mo0"] &&
                sort(collect(keys(got.ranges))) == ["_mo0", "gk"]
        end

        # The staggered scan: unwrapped, renamed onto the fill's own loop symbol.
        @test unwrapped(mkagg())
        # An UNFILTERED reduction — a plain column integral, ReSEACT's
        # `divh_col` / `dp_col`. Not a scan, but it contracts, so it unwraps and
        # reaches `_unrolled_contraction_body` instead of the per-cell tier.
        @test unwrapped(mkagg(; filt = nothing))
        # A REVERSE scan is not a FORWARD scan, but it is still a constant-bound
        # contraction: the guarded fold owns it.
        @test unwrapped(mkagg(; filt = ">"))
        # Likewise a neither-same-nor-staggered contracted range.
        @test unwrapped(mkagg(; jrange = Any[1, n - 3]))

        # ---- what still keeps the gather form ----
        # NO contraction: the bare form lowers identically, so there is nothing
        # to unlock and the fill synthesizer's default governs.
        nocon = ESM.OpExpr(
            "faq", ESM.ASTExpr[]; output_idx = Any["gke"],
            expr_body = _idx("u", _v("gke")),
            ranges = Dict{String, Any}("gke" => Any[1, n + 1]), reduce = "+"
        )
        let g = gather(nocon)
            @test ESM._unwrap_identity_gather(g, ["_mo0"], ranges_d) === g
        end
        # …unless it carries a FILTER: the affine tier does not model one inside
        # a gather, and the bare form carries it as the body's guard.
        let nf = ESM.OpExpr(
                "faq", ESM.ASTExpr[]; output_idx = Any["gke"],
                expr_body = _idx("u", _v("gke")), filter = _op(">=", _v("gke"), _i(2)),
                ranges = Dict{String, Any}("gke" => Any[1, n + 1]), reduce = "+"
            )
            got = ESM._unwrap_identity_gather(gather(nf), ["_mo0"], ranges_d)
            @test got isa ESM.OpExpr && ESM._is_faq_op(got.op) &&
                ESM._output_idx_strings(got) == ["_mo0"]
        end
        # A VARIABLE-VALENCE contracted bound unwraps too: the whole-array
        # contraction nest takes the bare producer with each cell's admitted
        # indices as a table, where the gather form hides the contraction from
        # it and leaves the per-cell build. Both forms fold from the 0̄ seed
        # (esm-spec §4.3.1), so they agree bit for bit.
        varb = mkagg(; filt = nothing, jrange = Any[1, "nedges"])
        @test unwrapped(varb)
        # A non-identity gather (a real reindex) is left alone.
        reidx = _op("index", mkagg(), _op("+", _v("_mo0"), _n(1)))
        @test ESM._unwrap_identity_gather(reidx, ["_mo0"], ranges_d) === reidx
        # And a bare producer that is not a gather at all passes through.
        bare = mkagg()
        @test ESM._unwrap_identity_gather(bare, ["_mo0"], ranges_d) === bare
    end

    @testset "a model with no prefix reduction carries no folds" begin
        n = 8
        vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable; default = 0.0))
        plain = ESM.Model(
            vars, [
                ESM.Equation(
                    _ao1(_Didx("u", _v("i")), "i", 1, n),
                    _ao1(_op("-", _idx("u", _v("i"))), "i", 1, n)
                ),
            ]
        )
        _f, _u0, _p, _t, _vm, rep = ESM.Internal.build(plain)
        diag = rep.stats
        @test diag.n_scan_folds == 0
    end
end

# An observed `w` filled by a prefix scan and read cell by cell by a state
# equation (`D(u[i]) = -0.5 * w[i] + u[i]`): the scan's fold also computes the
# state equation (scan_fused.jl, its consumer), and drops `w`'s store when
# nothing else reads it. `extra` adds a second reader of `w` (an observed `v`
# feeding a state `z`); `other` makes the state equation read a second observed
# as well, which a consumer may not.
function _obs_scan_doc(n; filt = "<=", reduce = "+", extra = false, other = false)
    ix(v, i) = "{\"op\":\"index\",\"args\":[\"$v\",\"$i\"]}"
    faq(body; j = false, flt = nothing, red = nothing) =
        "{\"op\":\"faq\",\"args\":[],\"output_idx\":[\"i\"],\"ranges\":{\"i\":{\"from\":\"x\"}" *
        (j ? ",\"j\":{\"from\":\"x\"}" : "") * "}" *
        (red === nothing ? "" : ",\"reduce\":\"$red\"") *
        (flt === nothing ? "" : ",\"filter\":{\"op\":\"$flt\",\"args\":[\"j\",\"i\"]}") *
        ",\"expr\":$body}"
    dlhs(v) = "{\"op\":\"faq\",\"args\":[],\"output_idx\":[\"i\"],\"ranges\":{\"i\":{\"from\":\"x\"}}," *
        "\"expr\":{\"op\":\"D\",\"args\":[$(ix(v, "i"))],\"wrt\":\"t\"}}"
    var(v) = "\"$v\":{\"type\":\"unknown\",\"units\":\"1\",\"shape\":[\"x\"],\"default\":1.0}"
    vars = [var("u"), var("w")]
    term = "{\"op\":\"*\",\"args\":[$(ix("u", "j")),$(ix("u", "j"))]}"
    cons = "{\"op\":\"*\",\"args\":[-0.5,$(ix("w", "i"))]}"
    other && (cons = "{\"op\":\"+\",\"args\":[$cons,$(ix("s", "i"))]}")
    cons = "{\"op\":\"+\",\"args\":[$cons,$(ix("u", "i"))]}"
    eqs = [
        "{\"lhs\":\"w\",\"rhs\":$(faq(term; j = true, flt = filt, red = reduce))}",
        "{\"lhs\":$(dlhs("u")),\"rhs\":$(faq(cons))}",
    ]
    if extra
        append!(vars, [var("v"), var("z")])
        push!(eqs, "{\"lhs\":\"v\",\"rhs\":$(faq("{\"op\":\"*\",\"args\":[2.0,$(ix("w", "i"))]}"))}")
        push!(eqs, "{\"lhs\":$(dlhs("z")),\"rhs\":$(faq(ix("v", "i")))}")
    end
    if other
        push!(vars, var("s"))
        push!(eqs, "{\"lhs\":\"s\",\"rhs\":$(faq("{\"op\":\"sin\",\"args\":[$(ix("u", "i"))]}"))}")
    end
    return "{\"esm\":\"2.0.0\",\"metadata\":{\"name\":\"obs_scan\",\"authors\":[\"test\"]}," *
        "\"index_sets\":{\"x\":{\"kind\":\"interval\",\"size\":$n}}," *
        "\"models\":{\"Column\":{\"variables\":{$(join(vars, ","))}," *
        "\"equations\":[$(join(eqs, ","))]}}}"
end

function _obs_scan_eval(file; compiler = :native, check_allocations = false)
    prob, tally = ESM.Internal.counting() do
        ESM.esm_problem(file, (0.0, 1.0); compiler = compiler)
    end
    u = Float64[_sc_val(k) for k in 1:length(prob.u0)]
    du = zero(u)
    prob.f!(du, u, prob.p, 0.0)
    seed = Float64[isodd(k) ? 1.0 : -0.5 for k in eachindex(u)]
    jd = dual_derivative(
        s -> (d = zeros(typeof(s), length(u)); prob.f!(d, u .+ s .* seed, prob.p, 0.0); d), 0.0
    )
    allocs = check_allocations ? _obs_scan_allocs(prob.f!, du, u, prob.p) : nothing
    return (du = du, jd = jd, tally = tally, allocs = allocs)
end

# The shared helper's steady-state minimum, and the most any of a few further
# warm calls allocates, which an allocation on only some calls would raise.
function _obs_scan_allocs(f!, du, u, p)
    least = rhs_alloc_bytes(f!, du, u, p, 0.0)
    most = maximum(1:5) do _
        @allocated f!(du, u, p, 0.0)
    end
    return (least = least, most = most)
end

@testset "a prefix-scanned observed's state consumer runs inside the fold" begin
    for filt in ("<=", "<"), red in ("+", "max"), n in (1, 7, 40)
        file = ESM.load_string(_obs_scan_doc(n; filt = filt, reduce = red))
        a = _obs_scan_eval(file; check_allocations = VERSION >= v"1.12")
        r = _obs_scan_eval(file; compiler = :interpreter)
        @test get(a.tally, :scan_fused_consumer, 0) == 1
        @test get(a.tally, :scan_fused_store_dropped, 0) == 1
        @test _bits(a.du) == _bits(r.du)
        @test _bits(a.jd) == _bits(r.jd)
        if VERSION >= v"1.12"
            @test a.allocs.least == 0
            @test a.allocs.most == 0
        end
    end
    # A second reader of the observed keeps its store.
    file = ESM.load_string(_obs_scan_doc(9; extra = true))
    a = _obs_scan_eval(file)
    r = _obs_scan_eval(file; compiler = :interpreter)
    @test get(a.tally, :scan_fused_consumer, 0) == 1
    @test get(a.tally, :scan_fused_store_dropped, 0) == 0
    @test _bits(a.du) == _bits(r.du)
    @test _bits(a.jd) == _bits(r.jd)
    # A state equation that also reads another observed is not a consumer.
    file = ESM.load_string(_obs_scan_doc(9; other = true))
    a = _obs_scan_eval(file)
    r = _obs_scan_eval(file; compiler = :interpreter)
    @test get(a.tally, :scan_fused_consumer, 0) == 0
    @test get(a.tally, :scan_fused, 0) == 1
    @test _bits(a.du) == _bits(r.du)
    @test _bits(a.jd) == _bits(r.jd)
end
