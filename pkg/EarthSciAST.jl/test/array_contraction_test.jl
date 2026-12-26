# Whole-array contraction loop nest.
#
# An array-producing aggregate `out[i…] = ⊕_{k…} body(i…, k…)` above the tier's
# contracted-length floor compiles to ONE body node plus a flat output-slot
# vector and runs as a loop NEST, instead of one `_NK_CONTRACTION_LOOP` per
# output cell (the per-cell loop tier) or a ∏|k…|-term unrolled body per
# structural group (the affine tier). This pins:
#
#   * BIT-IDENTITY, `===` per element (so NaN and -0.0 count), of the nest
#     against `compiler=:interpreter`. That is the whole oracle: `:interpreter`
#     turns this tier OFF, and the per-cell contraction loop and the affine
#     stencil with it, so the same equation is reached by the PURE UNROLL, one
#     scalar term per contracted index per output cell — the most independent
#     reference the build has, and for a single contracted index the nest's fold
#     order exactly. Every shape below is also anchored on exact arithmetic, so
#     the two could not agree on a wrong answer;
#   * the dense SOURCE-RECEPTOR shape `conc[rcv] = Σ_s SR[s,rcv]·E[s]`, whose
#     output and contracted extents are EQUAL — the shape neither existing tier
#     can afford, since `#out < ∏|k…|` never holds so the unroll is always built;
#   * zero per-call allocation in the steady-state `f!` (`rhs_alloc_bytes`);
#   * build IR FLAT in the contracted extent AND in the output extent — the
#     node-lowering count is identical across a 64× range of each;
#   * ForwardDiff through the nest, with the fold's `Float64` 0̄ seed pinned on
#     a `-0.0` partial;
#   * the ORDER of the cascade: the nest is offered what the affine tier leaves,
#     whatever the length (the in-place build has no floor for it and no
#     per-cell contraction loop); a short contraction is the affine tier's
#     unroll, and an ascending one its run-time fold;
#   * a per-cell variable bound, which no static loop can walk, takes the
#     nest's table-driven form.

using Test
include("dual_helpers.jl")
include("zero_alloc_harness.jl")

const _AC_ESS = EarthSciAST

# ── The source-receptor fixture ───────────────────────────────────────────────
# out[rcv] = Σ_s SR[s,rcv]·E[s], as an ODE from zero ICs so `du(u0)` IS the
# contraction. `SR` is an inline const matrix and `E` is STATE at the contracted
# index, so the body exercises both runtime gathers the nest relies on
# (`_NK_CONST_GATHER` at a loop-var subscript, `_NK_STATE_GATHER`).
# Integer-valued data, so the exact sum is representable and every tier's answer
# is comparable bit for bit.
#
# The contracted range is walked DESCENDING (`s = NS, NS-1, …, 1`) unless `asc`.
# The affine tier folds a contraction at run time only over an ascending
# unit-step range, and does not unroll one this long, so the descending form is
# the one it leaves to the nest; the ascending form is the affine fold's (pinned
# below, "an ascending contraction is the affine tier's run-time fold").
_ac_sr(s, r) = Float64((3s + 7r) % 11)
_ac_e0(s) = Float64(s % 5)

_ac_lhs(v, idx, n) = Dict(
    "op" => "faq", "args" => Any[], "output_idx" => Any[idx],
    "ranges" => Dict(idx => Any[1, n]),
    "expr" => Dict(
        "op" => "D", "args" => Any[
            Dict("op" => "index", "args" => Any[v, idx]),
        ], "wrt" => "t"
    )
)
_ac_zero(idx, n) = Dict(
    "op" => "faq", "args" => Any[], "output_idx" => Any[idx],
    "ranges" => Dict(idx => Any[1, n]), "expr" => 0.0
)

# `reduce=nothing` keeps the declared `sum_product` semiring (the shape every
# other case in this file uses); naming a reducer instead exercises the other
# three ⊕ the tier admits. `coef`/`e` swap in data with no exact zero and no
# integer value, so a ×-fold cannot collapse to 0̄ and a fold ORDER difference
# shows up in the last bit.
# With `sr_data`, the coefficients are read from the caller's const array `SRd`
# (`_ac_sr_data`) rather than an inline `const`.
function _ac_doc(
        NS::Int, NR::Int; coef = _ac_sr, red = nothing, asc::Bool = false,
        sr_data::Bool = false
    )
    SR = [[coef(s, r) for r in 1:NR] for s in 1:NS]
    agg = Dict{String, Any}(
        "op" => "faq",
        "args" => Any[], "output_idx" => Any["rcv"],
        "ranges" => Dict("rcv" => Any[1, NR], "s" => asc ? Any[1, NS] : Any[NS, -1, 1]),
        "expr" => Dict(
            "op" => "*", "args" => Any[
                Dict(
                    "op" => "index", "args" => Any[
                        sr_data ? "SRd" :
                            Dict("op" => "const", "args" => Any[], "value" => SR),
                        "s", "rcv",
                    ]
                ),
                Dict("op" => "index", "args" => Any["E", "s"]),
            ]
        )
    )
    # The semiring, when declared, is authoritative over `reduce` (§5.1), so the
    # two spellings are mutually exclusive rather than merged.
    red === nothing ? (agg["semiring"] = "sum_product") : (agg["reduce"] = red)
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "ac_sr"),
        "models" => Dict(
            "R" => Dict{String, Any}(
                "variables" => Dict(
                    "E" => Dict("type" => "unknown", "shape" => Any["s"]),
                    "conc" => Dict("type" => "unknown", "shape" => Any["rcv"])
                ),
                "equations" => Any[
                    Dict("lhs" => _ac_lhs("E", "s", NS), "rhs" => _ac_zero("s", NS)),
                    Dict("lhs" => _ac_lhs("conc", "rcv", NR), "rhs" => agg),
                ]
            )
        )
    )
end
_ac_ics(NS, NR; e = _ac_e0) = merge(
    Dict{String, Any}("R.E[$s]" => e(s) for s in 1:NS),
    Dict{String, Any}("R.conc[$r]" => 0.0 for r in 1:NR)
)
_ac_sr_data(NS, NR, coef) = [coef(s, r) for s in 1:NS, r in 1:NR]
_ac_sr_frac(s, r) = _ac_sr(s, r) / 4 + 0.5      # never 0, never an integer
_ac_e0_frac(s) = _ac_e0(s) + 0.25            # never 0
_ac_exact(NS, NR) = [sum(_ac_sr(s, r) * _ac_e0(s) for s in 1:NS) for r in 1:NR]

# Every build in this file pins the tier's out-of-place floor to 8 — a tuning
# threshold, not a strategy switch, which the in-place builds here do not read —
# so no case depends on its default.
_ac_env(extra) = merge(Dict("ESS_ARRAY_CONTRACTION_MIN" => "8"), extra)

# `compiler` is the only thing that chooses an evaluator here: `:native` emits
# the nest, `:interpreter` turns the tier off and unrolls the reduction per
# output cell. Nothing in this file reads an environment variable to pick a
# strategy, so no case can silently compare a build against itself.
function _ac_build(
        doc, ics; compiler = :native, env = Dict{String, String}(),
        const_arrays = Dict{String, Vector{Float64}}()
    )
    return withenv((k => v for (k, v) in _ac_env(env))...) do
        # Coerced, not loaded: some documents here carry in-memory-only
        # constructs (a per-cell range bound) and `-0.0` constants, which the
        # schema-validating load does not keep.
        r = EarthSciAST.Internal.build(
            EarthSciAST.coerce_esm_file(doc); initial_conditions = ics,
            compiler = compiler, const_arrays = const_arrays
        )
        (r, r.report.counts)
    end
end

# `du` at the model's own initial condition, plus the build's counts.
function _ac_du(
        doc, ics; compiler = :native, env = Dict{String, String}(),
        const_arrays = Dict{String, Vector{Float64}}()
    )
    (f!, u0, p, _, vm), tally = _ac_build(
        doc, ics; compiler = compiler, env = env,
        const_arrays = const_arrays
    )
    du = similar(u0); f!(du, u0, p, 0.0)
    return (du, vm, tally)
end
_ac_outs(du, vm, NR) = [du[vm["R.conc[$r]"]] for r in 1:NR]
_ac_tally(t, k) = get(t, k, 0)

# The tier fired. It has ONE form — the emitted nest — so this is also the whole
# question of whether it fired at all.
_ac_fired(t) = _ac_tally(t, :array_contraction_codegen)

@testset "whole-array contraction nest" begin

    # The strict default TAKES this equation, because the nest it accepts is
    # emitted rather than walked, and the build's report says so by name. This is
    # the one place the tier's own report row is pinned; every other case reads
    # the cascade tally.
    @testset "the strict default compiles an equation this tier accepts" begin
        doc, ics = _ac_doc(16, 16), _ac_ics(16, 16)
        rep = withenv((k => v for (k, v) in _ac_env(Dict{String, String}()))...) do
            EarthSciAST.Internal.build(
                doc; initial_conditions = ics, compiler = :native
            ).report.compiler_report
        end
        @test rep.compiler === :native
        rows = [r for r in rep.rules if r.tier === :array_contraction_codegen]
        @test length(rows) == 1
        @test occursin("conc", rows[1].rule)
    end

    # One contracted index, so the nest's fold order IS the unroll's — the
    # strongest form of this comparison, and the shape a source-receptor
    # document actually has. `===` per element, so a NaN or a -0.0 could not
    # pass, and the exact sum anchors both sides against agreeing on a wrong
    # answer.
    @testset "source-receptor NS=$NS NR=$NR: nest === interpreter === exact" for
        (NS, NR) in ((16, 16), (24, 8), (8, 24), (20, 12))
        doc, ics = _ac_doc(NS, NR), _ac_ics(NS, NR)
        dn, vn, tn = _ac_du(doc, ics)
        do_, vo, to = _ac_du(doc, ics; compiler = :interpreter)
        @test _ac_fired(tn) == 1
        @test _ac_fired(to) == 0     # the oracle really is off the tier
        A = _ac_outs(dn, vn, NR)
        @test all(A[r] === _ac_outs(do_, vo, NR)[r] for r in 1:NR)
        @test all(A[r] === _ac_exact(NS, NR)[r] for r in 1:NR)
    end

    # ── Every ⊕ the tier admits, not just the sum ────────────────────────────
    # `+` is the shape the tier was written for, but the admission test also lets
    # `*`, `max` and `min` through, and all four are seeded from the semiring's 0̄
    # and folded by the SAME loop. The data here has no exact zero and no integer
    # value, so a ×-fold cannot collapse to 0̄ and a fold ORDER difference shows
    # up in the last bit — which the left fold below is the closed form for.
    @testset "reducer $red folds exactly as the unrolled reduction" for
        red in ("*", "max", "min")
        NS, NR = 16, 10
        doc = _ac_doc(NS, NR; coef = _ac_sr_frac, red = red)
        ics = _ac_ics(NS, NR; e = _ac_e0_frac)
        dn, vn, tn = _ac_du(doc, ics)
        do_, vo, to = _ac_du(doc, ics; compiler = :interpreter)
        @test _ac_fired(tn) == 1
        @test _ac_fired(to) == 0
        f = red == "*" ? (*) : red == "max" ? max : min
        ex = [
            foldl(f, [_ac_sr_frac(s, r) * _ac_e0_frac(s) for s in NS:-1:1])
                for r in 1:NR
        ]
        A = _ac_outs(dn, vn, NR)
        @test all(A[r] === _ac_outs(do_, vo, NR)[r] for r in 1:NR)
        @test all(A[r] === ex[r] for r in 1:NR)
    end

    # ── More than one index on each side ─────────────────────────────────────
    # Every case above has ONE output index and ONE contracted index, which
    # leaves the emitted output odometer (dimension 1 fastest, driven off the
    # ranges' lo/step/len) and the nest order over several contracted indices
    # unpinned. Two of each here, with the output extents
    # DIFFERENT so a transposed counter pair could not pass, and the first output
    # range starting at 2 so `los` is not the identity.
    @testset "two output indices and two contracted indices" begin
        NS1, NS2, R1LO, R1HI, NR2 = 3, 4, 2, 6, 7
        c1(s, r) = _ac_sr(s, r)          # read at (contracted 1, output 1)
        c2(s, r) = Float64((5s + 2r) % 13)  # read at (contracted 2, output 2)
        e2(a, b) = Float64((a + 3b) % 5)
        ax(idxs, rngs) = Dict(
            "op" => "faq", "args" => Any[],
            "output_idx" => Any[idxs...], "ranges" => Dict(rngs)
        )
        lhs(v, idxs, rngs) = merge(
            ax(idxs, rngs),
            Dict(
                "expr" => Dict(
                    "op" => "D", "wrt" => "t", "args" => Any[
                        Dict("op" => "index", "args" => Any[v, idxs...]),
                    ]
                )
            )
        )
        zro(idxs, rngs) = merge(ax(idxs, rngs), Dict("expr" => 0.0))
        cst(v) = Dict("op" => "const", "args" => Any[], "value" => v)
        # `c1` is stored over the FULL 1:R1HI axis: the const is subscripted by
        # the output index itself, whose range starts at 2.
        C1 = [[c1(s, r) for r in 1:R1HI] for s in 1:NS1]
        C2 = [[c2(s, r) for r in 1:NR2] for s in 1:NS2]
        srng = ["s1" => Any[1, NS1], "s2" => Any[1, NS2]]
        orng = ["r1" => Any[R1LO, R1HI], "r2" => Any[1, NR2]]
        # Descending contracted ranges, as `_ac_doc`'s, so the nest has it.
        crng = ["s1" => Any[NS1, -1, 1], "s2" => Any[NS2, -1, 1]]
        agg = merge(
            ax(("r1", "r2"), vcat(orng, crng)),
            Dict(
                "semiring" => "sum_product",
                "expr" => Dict(
                    "op" => "*", "args" => Any[
                        Dict("op" => "index", "args" => Any[cst(C1), "s1", "r1"]),
                        Dict(
                            "op" => "*", "args" => Any[
                                Dict("op" => "index", "args" => Any[cst(C2), "s2", "r2"]),
                                Dict("op" => "index", "args" => Any["E", "s1", "s2"]),
                            ]
                        ),
                    ]
                )
            )
        )
        doc = Dict{String, Any}(
            "esm" => "2.0.0",
            "metadata" => Dict("name" => "ac_sr2"),
            "models" => Dict(
                "R" => Dict{String, Any}(
                    "variables" => Dict(
                        "E" => Dict("type" => "unknown", "shape" => Any["s1", "s2"]),
                        "conc" => Dict("type" => "unknown", "shape" => Any["r1", "r2"])
                    ),
                    "equations" => Any[
                        Dict(
                            "lhs" => lhs("E", ("s1", "s2"), srng),
                            "rhs" => zro(("s1", "s2"), srng)
                        ),
                        Dict("lhs" => lhs("conc", ("r1", "r2"), orng), "rhs" => agg),
                    ]
                )
            )
        )
        ics = merge(
            Dict{String, Any}("R.E[$a,$b]" => e2(a, b) for a in 1:NS1, b in 1:NS2),
            Dict{String, Any}("R.conc[$r,$q]" => 0.0 for r in R1LO:R1HI, q in 1:NR2)
        )
        dn, vn, tn = _ac_du(doc, ics)
        do_, vo, to = _ac_du(doc, ics; compiler = :interpreter)
        @test _ac_fired(tn) == 1
        @test _ac_fired(to) == 0
        cells = [(r, q) for r in R1LO:R1HI, q in 1:NR2]
        @test all(
            dn[vn["R.conc[$r,$q]"]] === do_[vo["R.conc[$r,$q]"]]
                for (r, q) in cells
        )
        # Integer-valued data again, so the closed form is exactly representable.
        @test all(
            dn[vn["R.conc[$r,$q]"]] ==
                sum(
                c1(a, r) * c2(b, q) * e2(a, b)
                    for a in 1:NS1, b in 1:NS2
            )
                for (r, q) in cells
        )
    end

    # `out[c] = Σ_k W[k]·(Q[c,2] + Q[c,k]) + W[k]·Q[c,fix]`: a subscript that is
    # the same integer in every cell. On its axis it is read without a range
    # test (`:state_gather_in_range`); off it, the read keeps the test and gives
    # the zero ghost.
    @testset "a fixed subscript at $fix of an axis of 12" for fix in (4, 15)
        NC, NK = 16, 12
        ax(idxs, rngs, ex) = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "output_idx" => Any[idxs...],
            "ranges" => Dict(rngs), "expr" => ex
        )
        ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
        op(o, a...) = Dict("op" => o, "args" => Any[a...])
        W = Dict("op" => "const", "args" => Any[], "value" => [0.1 * k + 1 / 3 for k in 1:NK])
        qr = ["c" => Any[1, NC], "k" => Any[1, NK]]
        ddt(x) = Dict("op" => "D", "args" => Any[x], "wrt" => "t")
        term = op(
            "+", op("*", ix(W, "k"), op("+", ix("Q", "c", 2), ix("Q", "c", "k"))),
            op("*", ix(W, "k"), ix("Q", "c", fix))
        )
        agg = ax(["c"], ["c" => Any[1, NC], "k" => Any[NK, -1, 1]], term)
        agg["semiring"] = "sum_product"
        doc = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "ac_fixed"),
            "models" => Dict(
                "R" => Dict{String, Any}(
                    "variables" => Dict(
                        "Q" => Dict("type" => "unknown", "shape" => Any["c", "k"]),
                        "conc" => Dict("type" => "unknown", "shape" => Any["c"])
                    ),
                    "equations" => Any[
                        Dict("lhs" => ax(["c", "k"], qr, ddt(ix("Q", "c", "k"))), "rhs" => ax(["c", "k"], qr, 0.0)),
                        Dict("lhs" => _ac_lhs("conc", "c", NC), "rhs" => agg),
                    ]
                )
            )
        )
        q(c, k) = sin(c + 10k)
        ics = merge(
            Dict{String, Any}("R.Q[$c,$k]" => q(c, k) for c in 1:NC, k in 1:NK),
            Dict{String, Any}("R.conc[$c]" => 0.0 for c in 1:NC)
        )
        dn, vn, tn = _ac_du(doc, ics)
        do_, vo, to = _ac_du(doc, ics; compiler = :interpreter)
        @test _ac_fired(tn) == 1
        @test _ac_fired(to) == 0
        # `Q[c,2]`'s fixed subscript, and `Q[c,4]`'s; `Q[c,15]` is not in range.
        # Each is emitted twice: folded by rows, and cell by cell for a short row.
        @test _ac_tally(tn, :row_fold) == 1
        @test _ac_tally(tn, :state_gather_in_range) == 2 * (fix <= NK ? 2 : 1)
        @test _ac_outs(dn, vn, NC) == _ac_outs(do_, vo, NC)
        w(k) = 0.1 * k + 1 / 3
        ghost(c) = fix <= NK ? q(c, fix) : 0.0
        @test _ac_outs(dn, vn, NC) ==
            [foldl(+, [w(k) * (q(c, 2) + q(c, k)) + w(k) * ghost(c) for k in NK:-1:1]; init = 0.0) for c in 1:NC]
    end

    @testset "row eligibility caches noncontiguous state slots" begin
        E = _AC_ESS
        ctx = E._CGFunction(100)
        slots = [2, 4]
        sg = E._StateGather(slots, 0, [1], [1], [2], 2)
        term = E._mknode(kind = E._NK_STATE_GATHER, payload = sg)
        @test E._ac_row_term(ctx, term, [5, 6], :d) !== nothing
        @test ctx.space.sidememo[slots] == (2, 4)
    end

    # `out[c] = Σ_k D[m[c],k]·Q[c,k]`, k ascending or descending, folded by rows:
    # the row of `D` a cell reads is worked out once per cell, ahead of the fold,
    # and only for a read every cell makes. Rows of 3 cells keep the
    # cell-by-cell fold, and 300 cells take more than one block.
    @testset "a fold by rows over $NC cells with a $mode read" for
        NC in (3, 16, 300), mode in (:plain, :guarded, :shared)
        guarded, shared = mode === :guarded, mode === :shared
        NK, NR = 9, 4
        ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
        op(o, a...) = Dict("op" => o, "args" => Any[a...])
        cst(v) = Dict("op" => "const", "args" => Any[], "value" => v)
        ax(idxs, rngs, ex) = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "output_idx" => Any[idxs...],
            "ranges" => Dict(rngs), "expr" => ex
        )
        d(r, k) = r == 2 ? -0.0 : sin(r + 10k)
        # A guarded read is off `D` at every third cell, where the guard skips it.
        m(c) = guarded && c % 3 == 0 ? 7 : 1 + c % NR
        q(c, k) = c == 2 ? 0.0 : cos(c - 3k) / k
        read = ix(cst([[d(r, k) for k in 1:NK] for r in 1:NR]), ix(cst([Float64(m(c)) for c in 1:NC]), "c"), "k")
        guarded && (read = op("ifelse", op("<", ix(cst([Float64(m(c)) for c in 1:NC]), "c"), 5.0), read, 0.5))
        shared && (read = op("+", read, ix(cst([Float64(m(c)) for c in 1:NC]), "c")))
        dv(r, k) = r > NR ? 0.5 : shared ? d(r, k) + r : d(r, k)
        qr = ["c" => Any[1, NC], "k" => Any[1, NK]]
        agg = ax(["c"], ["c" => Any[1, NC], "k" => Any[NK, -1, 1]], op("*", read, ix("Q", "c", "k")))
        agg["semiring"] = "sum_product"
        ddt = Dict("op" => "D", "args" => Any[ix("Q", "c", "k")], "wrt" => "t")
        doc = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "ac_rows"),
            "models" => Dict(
                "R" => Dict{String, Any}(
                    "variables" => Dict(
                        "Q" => Dict("type" => "unknown", "shape" => Any["c", "k"]),
                        "conc" => Dict("type" => "unknown", "shape" => Any["c"])
                    ),
                    "equations" => Any[
                        Dict("lhs" => ax(["c", "k"], qr, ddt), "rhs" => ax(["c", "k"], qr, 0.0)),
                        Dict("lhs" => _ac_lhs("conc", "c", NC), "rhs" => agg),
                    ]
                )
            )
        )
        ics = merge(
            Dict{String, Any}("R.Q[$c,$k]" => q(c, k) for c in 1:NC, k in 1:NK),
            Dict{String, Any}("R.conc[$c]" => 0.0 for c in 1:NC)
        )
        dn, vn, tn = _ac_du(doc, ics)
        @test _ac_fired(tn) == 1
        @test _ac_tally(tn, :row_fold) == 1
        shared && @test _ac_tally(tn, :share_subtrees) > 0
        want = [foldl(+, [dv(m(c), k) * q(c, k) for k in NK:-1:1]; init = 0.0) for c in 1:NC]
        @test reinterpret(UInt64, _ac_outs(dn, vn, NC)) == reinterpret(UInt64, want)
    end

    # A sum inside a term that no cell of the row changes is worked out once per
    # term, ahead of the row's cells; one that reads the cell stays inside.
    @testset "a fold by rows with a sum the $(same ? "row shares" : "cells do not share")" for same in (true, false)
        NC, NG, NK, NJ = 16, 2, 12, 9
        ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
        op(o, a...) = Dict("op" => o, "args" => Any[a...])
        cst(v) = Dict("op" => "const", "args" => Any[], "value" => v)
        faq(idxs, rngs, ex) = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "output_idx" => Any[idxs...],
            "ranges" => Dict(rngs), "expr" => ex
        )
        q(c, k) = cos(c - 3k) / k
        a(k, j) = sin(k + 10j)
        b(j, i) = cos(2j + 5i)
        # `k` runs down, a fold the affine tier leaves to the nest.
        d(r, k) = sin(r + 10k)
        m(c) = 1 + c % 4
        via = ix(cst([[d(r, k) for k in 1:NK] for r in 1:4]), ix(cst([Float64(m(c)) for c in 1:NC]), "c"), "k")
        # The sum over `j` reads the group `g`, or the cell `c`.
        B = cst([[b(j, i) for i in 1:NC] for j in 1:NJ])
        inner = faq([], ["j" => Any[1, NJ]], op("*", ix(cst([[a(k, j) for j in 1:NJ] for k in 1:NK]), "k", "j"), ix(B, "j", same ? "g" : "c")))
        qr = ["c" => Any[1, NC], "k" => Any[1, NK]]
        cg = ["c" => Any[1, NC], "g" => Any[1, NG]]
        agg = faq(["c", "g"], [cg; "k" => Any[NK, -1, 1]], op("*", op("*", ix("Q", "c", "k"), via), inner))
        agg["semiring"] = "sum_product"
        ddt(v, i...) = Dict("op" => "D", "args" => Any[ix(v, i...)], "wrt" => "t")
        doc = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "ac_row_sums"),
            "models" => Dict(
                "R" => Dict{String, Any}(
                    "variables" => Dict(
                        "Q" => Dict("type" => "unknown", "shape" => Any["c", "k"]),
                        "conc" => Dict("type" => "unknown", "shape" => Any["c", "g"])
                    ),
                    "equations" => Any[
                        Dict("lhs" => faq(["c", "k"], qr, ddt("Q", "c", "k")), "rhs" => faq(["c", "k"], qr, 0.0)),
                        Dict("lhs" => faq(["c", "g"], cg, ddt("conc", "c", "g")), "rhs" => agg),
                    ]
                )
            )
        )
        ics = merge(
            Dict{String, Any}("R.Q[$c,$k]" => q(c, k) for c in 1:NC, k in 1:NK),
            Dict{String, Any}("R.conc[$c,$g]" => 0.0 for c in 1:NC, g in 1:NG)
        )
        dn, vn, tn = _ac_du(doc, ics)
        @test _ac_fired(tn) == 1
        @test _ac_tally(tn, :row_fold) == 1
        @test _ac_tally(tn, :row_fold_sum) == (same ? 1 : 0)
        s(k, i) = foldl(+, [a(k, j) * b(j, i) for j in 1:NJ]; init = 0.0)
        want = [foldl(+, [q(c, k) * d(m(c), k) * s(k, same ? g : c) for k in NK:-1:1]; init = 0.0) for c in 1:NC, g in 1:NG]
        got = [dn[vn["R.conc[$c,$g]"]] for c in 1:NC, g in 1:NG]
        @test reinterpret(UInt64, got) == reinterpret(UInt64, want)
    end

    @testset "zero-allocation steady-state f!" begin
        NS, NR = 64, 64
        (f!, u0, p, _, _), tally = _ac_build(_ac_doc(NS, NR), _ac_ics(NS, NR))
        @test _ac_fired(tally) == 1
        du = similar(u0)
        # Julia >= 1.12 only: older versions box across RuntimeGeneratedFunction inner functions and @testset-scope reads.
        if VERSION >= v"1.12"
            @test rhs_alloc_bytes(f!, du, u0, p, 0.0) == 0
        end
    end

    @testset "ForwardDiff differentiates through the nest" begin
        # ∂(du_conc[r])/∂E[s] = SR[s,r] — the contraction is linear in the state
        # it gathers, so the whole Jacobian row is known in closed form.
        NS, NR = 12, 6
        (f!, u0, p, _, vm), _ = _ac_build(_ac_doc(NS, NR), _ac_ics(NS, NR))
        g(u) = (d = similar(u, eltype(u)); f!(d, u, p, 0.0); d[vm["R.conc[3]"]])
        J = dual_gradient(g, u0)
        @test all(J[vm["R.E[$s]"]] == _ac_sr(s, 3) for s in 1:NS)
    end

    # ── The property the tier exists for: build IR does not grow with EITHER
    # extent. `n_node_lowerings` counts the `_Node`s this build lowered, so a
    # tier that compiles per output cell (or unrolls per contracted index)
    # cannot hold either half of this.
    @testset "node lowerings are FLAT in both extents" begin
        # The `:compile_calls` count is the `_compile` lowerings of the build,
        # the same instrument `contraction_tier_order_test.jl` uses for the
        # affine tier's grid-independence claim.
        function nodes(NS, NR)
            withenv("ESS_ARRAY_CONTRACTION_MIN" => "8") do
                b = EarthSciAST.Internal.build(
                    _ac_doc(NS, NR);
                    initial_conditions = _ac_ics(NS, NR)
                )
                get(b.report.counts, :compile_calls, 0)
            end
        end
        # Contracted extent ×64, output extent fixed.
        c1 = nodes(16, 8)
        c2 = nodes(256, 8)
        c3 = nodes(1024, 8)
        @test c1 == c2 == c3
        # Output extent ×64, contracted extent fixed.
        o1 = nodes(16, 16)
        o2 = nodes(16, 256)
        o3 = nodes(16, 1024)
        @test o1 == o2 == o3
    end

    @testset "the nest has no length floor in the in-place build" begin
        # A contraction the affine tier leaves (see `_ac_doc`) takes the nest
        # whatever the nest's out-of-place floor says, and never the per-cell
        # contraction loop, which only the out-of-place build has.
        NS, NR = 16, 16
        doc, ics = _ac_doc(NS, NR), _ac_ics(NS, NR)
        dl, vl, tl = _ac_du(
            doc, ics; env = Dict(
                "ESS_ARRAY_CONTRACTION_MIN" => "100000",
                "ESS_CONTRACTION_LOOP_MIN" => "8"
            )
        )
        @test _ac_fired(tl) == 1
        @test _ac_tally(tl, :percell_loop) == 0
        @test _ac_tally(tl, :percell_acc) == 0
        do_, vo, _ = _ac_du(doc, ics; compiler = :interpreter)
        @test all(_ac_outs(dl, vl, NR)[r] === _ac_outs(do_, vo, NR)[r] for r in 1:NR)
        @test all(_ac_outs(dl, vl, NR)[r] === _ac_exact(NS, NR)[r] for r in 1:NR)
    end

    @testset "a contraction under the loop floor is the affine tier's unroll" begin
        # ∏|k…| = 16 < 32: a SHORT contraction, which the affine tier unrolls into
        # its kernel whatever the range's direction. The answer is the one the
        # per-cell expansion gives.
        NS, NR = 16, 16
        doc, ics = _ac_doc(NS, NR), _ac_ics(NS, NR)
        dl, vl, tl = _ac_du(doc, ics; env = Dict("ESS_CONTRACTION_LOOP_MIN" => "32"))
        @test _ac_fired(tl) == 0
        @test _ac_tally(tl, :affine) == 2
        do_, vo, _ = _ac_du(doc, ics; compiler = :interpreter)
        @test all(_ac_outs(dl, vl, NR)[r] === _ac_outs(do_, vo, NR)[r] for r in 1:NR)
    end

    @testset "an ascending contraction is the affine tier's run-time fold" begin
        # The inline `const` read at the contracted index is a const lane of the
        # affine tier (interned as the resolver interns it), so the fold takes
        # the ascending source-receptor shape, at any length.
        for (NS, NR) in ((16, 16), (64, 8))
            doc, ics = _ac_doc(NS, NR; asc = true), _ac_ics(NS, NR)
            dn, vn, tn = _ac_du(doc, ics)
            do_, vo, _ = _ac_du(doc, ics; compiler = :interpreter)
            @test _ac_fired(tn) == 0
            @test _ac_tally(tn, :affine_reduce) == 1
            A = _ac_outs(dn, vn, NR)
            @test all(A[r] === _ac_outs(do_, vo, NR)[r] for r in 1:NR)
            @test all(A[r] === _ac_exact(NS, NR)[r] for r in 1:NR)
        end
    end

    # The fold is seeded with the `Float64` 0̄ itself, as the per-cell fold
    # (`_eval_contraction`) seeds it, not with 0̄ converted to the value type. The
    # two agree on values and differ on a `Dual`'s partials: every term here is
    # `-0.0 · E[s]`, so every partial of every term is `-0.0`, and only the
    # `Float64` seed leaves their sum `-0.0`. `==` cannot see that, so this
    # compares with `isequal` and reads `signbit`, for the nest and for the
    # affine tier's fold alike.
    @testset "the fold's 0̄ seed keeps a -0.0 partial ($(asc ? "affine fold" : "nest"))" for
        asc in (false, true)
        NS, NR = 12, 4
        # The -0.0 coefficients are caller data: the document route turns an
        # integral inline constant into an integer, which has no sign.
        doc = _ac_doc(NS, NR; asc = asc, sr_data = true)
        ca = Dict("SRd" => _ac_sr_data(NS, NR, (s, r) -> -0.0))
        ics = _ac_ics(NS, NR; e = s -> 1.0 + s)
        (fn!, un, pn, _, vn), tn = _ac_build(doc, ics; const_arrays = ca)
        (fi!, ui, pi_, _, vi), _ = _ac_build(doc, ics; compiler = :interpreter, const_arrays = ca)
        @test (asc ? _ac_tally(tn, :affine_reduce) : _ac_fired(tn)) == 1
        gn(u) = (d = similar(u, eltype(u)); fn!(d, u, pn, 0.0); d[vn["R.conc[2]"]])
        gi(u) = (d = similar(u, eltype(u)); fi!(d, u, pi_, 0.0); d[vi["R.conc[2]"]])
        @test isequal(gn(un), gi(ui))
        Jn = dual_gradient(gn, un)
        Ji = dual_gradient(gi, ui)
        @test all(signbit(Jn[vn["R.E[$s]"]]) for s in 1:NS)
        @test all(isequal(Jn[vn["R.E[$s]"]], Ji[vi["R.E[$s]"]]) for s in 1:NS)
    end

    # bool_and_or's ⊕ is `or`, which is index-set-producing: an array-valued
    # bool_and_or reduction (an output index contracting another) is refused by
    # every numeric evaluator (CONFORMANCE_SPEC §5.6.1), at any length and under
    # every compiler. Only a scalar (rank-0) one runs.
    @testset "an array-valued bool_and_or contraction of 16 terms is refused" begin
        NS = 16
        NR = 6
        doc, ics = _ac_doc(NS, NR), _ac_ics(NS, NR)
        agg = doc["models"]["R"]["equations"][2]["rhs"]
        agg["semiring"] = "bool_and_or"
        agg["expr"] = Dict("op" => ">", "args" => Any[agg["expr"], 20.0])
        for c in (:native, :interpreter)
            err = try
                _ac_build(doc, ics; compiler = c)
                nothing
            catch e
                e
            end
            @test err isa _AC_ESS.TreeWalkError
            @test err.code == "E_TREEWALK_ARRAYOP_UNSUPPORTED_SEMIRING"
        end
    end

    # An output range with no cell (an extent a metaparameter can set to 0)
    # holds a long contraction: there is nothing to build or run, and every
    # compiler builds it, native included, filing it as `:empty_output`.
    @testset "an empty output range builds under every compiler" begin
        doc, ics = _ac_doc(16, 0), _ac_ics(16, 0)
        for c in (:native, :interpreter)
            (f!, u0, p, _, vm), tally = _ac_build(doc, ics; compiler = c)
            du = similar(u0); f!(du, u0, p, 0.0)
            @test length(u0) == 16
            @test _ac_tally(tally, :empty_output) == 1
        end
    end

    # ── A nest on a materialized observed LEVEL ───────────────────────
    # `_fill_obs_levels!` runs a level's nests through the SAME section as the
    # state RHS. Pin the level fill against `:interpreter` and against the closed
    # form.
    @testset "a nest on a materialized observed level, in place" begin
        N = 16
        ag1(b) = _AC_ESS.OpExpr(
            "faq", _AC_ESS.ASTExpr[]; output_idx = Any["i"],
            ranges = Dict("i" => _AC_ESS.IndexSetRef("x")), expr_body = b
        )
        weq = _AC_ESS.Equation(_v("w"), ag1(_op("*", _n(2.0), _idx("u", _v("i")))))
        Cm = [[_ac_sr(j, i) for i in 1:N] for j in 1:N]
        # `j` descending, as `_ac_doc`'s contracted range, so the nest has it.
        nest = _AC_ESS.OpExpr(
            "faq", _AC_ESS.ASTExpr[]; output_idx = Any["i"],
            reduce = "+", ranges = Dict(
                "i" => _AC_ESS.IndexSetRef("x"),
                "j" => Any[N, -1, 1]
            ),
            expr_body = _op(
                "*", _op(
                    "index", _AC_ESS.OpExpr(
                        "const", _AC_ESS.ASTExpr[];
                        value = Cm
                    ), _v("j"), _v("i")
                ),
                _idx("w", _v("j"))
            )
        )
        vars = Dict(
            "u" => _AC_ESS.ModelVariable(_AC_ESS.UnknownVariable; shape = ["x"]),
            "w" => _AC_ESS.ModelVariable(_AC_ESS.UnknownVariable; shape = ["x"]),
            "z" => _AC_ESS.ModelVariable(_AC_ESS.UnknownVariable; shape = ["x"])
        )
        eqs = [
            weq, _AC_ESS.Equation(_v("z"), nest),
            _AC_ESS.Equation(ag1(_Didx("u", _v("i"))), ag1(_idx("z", _v("i")))),
        ]
        u0v = Dict("M.u[$i]" => Float64(i % 7) for i in 1:N)
        bld(compiler) = withenv((k => v for (k, v) in _ac_env(Dict{String, String}()))...) do
            r = _AC_ESS.Internal.build(
                _AC_ESS.Model(vars, eqs);
                compiler = compiler,
                index_sets = Dict("x" => _AC_ESS.IndexSet("interval"; size = N)),
                initial_conditions = u0v
            )
            (r, r.report.counts)
        end
        run_ip(compiler) = begin
            (r, t) = bld(compiler)
            (f!, u0, p) = (r.f!, r.u0, r.p)
            du = similar(u0); f!(du, u0, p, 0.0)
            (du, r.var_map, t)
        end
        dn, vn, tn = run_ip(:native)
        do_, vo, to = run_ip(:interpreter)
        @test _ac_fired(tn) == 1
        @test _ac_fired(to) == 0
        @test all(dn[vn["M.u[$i]"]] === do_[vo["M.u[$i]"]] for i in 1:N)
        # The closed form: u̇[i] = z[i] = Σ_j C[j,i]·2·u[j].
        @test all(
            dn[vn["M.u[$i]"]] ==
                sum(_ac_sr(j, i) * 2.0 * Float64(j % 7) for j in 1:N)
                for i in 1:N
        )
    end

    @testset "a per-cell bound takes the table-driven nest" begin
        # A per-cell VARIABLE contracted bound (`index(valence, i)`): not a
        # constant integer range, so no static loop can walk it. The nest takes
        # it in its table-driven form — each cell's admitted `k`, in the
        # per-cell expansion's order, as data — instead of the per-cell build.
        NI, NK = 4, 12
        valence = [Float64(2 + (i % 3)) for i in 1:NI]     # 2..4 neighbours per cell
        W = [[Float64((i + 2k) % 7) for k in 1:NK] for i in 1:NI]
        agg = Dict{String, Any}(
            "op" => "faq", "semiring" => "sum_product",
            "args" => Any[], "output_idx" => Any["i"],
            "ranges" => Dict(
                "i" => Any[1, NI],
                "k" => Any[
                    1, Dict(
                        "op" => "index",
                        "args" => Any["valence", "i"]
                    ),
                ]
            ),
            "expr" => Dict(
                "op" => "*", "args" => Any[
                    Dict(
                        "op" => "index", "args" => Any[
                            Dict("op" => "const", "args" => Any[], "value" => W), "i", "k",
                        ]
                    ),
                    Dict("op" => "index", "args" => Any["q", "i"]),
                ]
            )
        )
        doc = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "ac_ragged"),
            "models" => Dict(
                "R" => Dict{String, Any}(
                    "variables" => Dict(
                        "q" => Dict("type" => "unknown", "shape" => Any["i"]),
                        "out" => Dict("type" => "unknown", "shape" => Any["i"])
                    ),
                    "equations" => Any[
                        Dict("lhs" => _ac_lhs("q", "i", NI), "rhs" => _ac_zero("i", NI)),
                        Dict("lhs" => _ac_lhs("out", "i", NI), "rhs" => agg),
                    ]
                )
            )
        )
        ics = merge(
            Dict{String, Any}("R.q[$i]" => Float64(i) for i in 1:NI),
            Dict{String, Any}("R.out[$i]" => 0.0 for i in 1:NI)
        )
        du, vm, tally = _ac_du(
            doc, ics;
            const_arrays = Dict("valence" => valence)
        )
        di, vi, ti = _ac_du(
            doc, ics; compiler = :interpreter,
            const_arrays = Dict("valence" => valence)
        )
        @test _ac_fired(tally) == 1
        @test _ac_tally(tally, :percell_acc) == 0
        @test _ac_fired(ti) == 0
        @test all(du[vm["R.out[$i]"]] === di[vi["R.out[$i]"]] for i in 1:NI)
        @test all(
            du[vm["R.out[$i]"]] ==
                sum(Float64((i + 2k) % 7) for k in 1:Int(valence[i])) * Float64(i)
                for i in 1:NI
        )
    end
end
