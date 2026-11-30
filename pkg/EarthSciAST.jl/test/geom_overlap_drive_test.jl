# The OVERLAP broad phase at SETUP — candidate-DRIVEN enumeration, and the
# behaviour change it does and does not make.
#
# A setup-materialized aggregate has no resolver other than
# `_resolve_geo_join_gates`, so that is where its `overlap` clause must apply
# its broad phase: `conservative_overlap_A_ij_gated`'s contract is "one polygon
# clip per CANDIDATE pair … O(#candidates) build cost", not the full
# `#src × #tgt` product. `_materialize_geom_array` resolves the clause and hands it to the SHARED planner (`_overlap_drive_plan`,
# src/broad_phase.jl — the same one `_vi_enumerate_join` and
# `_foreach_aggregate_term` use), which drives enumeration from the candidate
# set rather than filtering the full product.
#
# The clause is part of the document's meaning (CONFORMANCE_SPEC §5.5.6, join
# admission and identity fill: only candidate pairs contribute, an output with
# none holds 0̄), so both compilers apply it: `compiler=:interpreter` as a
# per-tuple membership test over the dense product, `native` by driving the
# enumeration from the candidates. Every case below compares the two with
# `isequal` — never `≈`, never `==`, so `-0.0` cannot pass for `+0.0` and `NaN`
# must match `NaN`.
#
# TWO THINGS ARE PINNED about what the clause does to the values:
#
#   1. For the shapes the conservative-regrid templates actually use — a
#      `sum_product` weight matrix and a `sum_product` apply — it is
#      value-NEUTRAL, bit for bit, against the same document without the
#      clause. A pruned pair has disjoint envelopes, hence disjoint squares,
#      hence the overlap weight below is exactly `+0.0`, which is the additive
#      identity the gate says it contributes.
#
#   2. For a NON-ADDITIVE fold it is NOT neutral. Under `reduce: min` the
#      identity 0̄ is `+Inf`, so a pruned pair contributes nothing — while the
#      document without the clause folds in the exact `0.0` computed for that
#      disjoint pair and drives the whole reduction to zero. Both compilers give
#      the gated answer there.
#
# That testset doubles as the NEGATIVE CONTROL: it asserts that dropping the
# clause DOES change the values there. A comparison that never fires proves
# nothing, and the neutrality claim in (1) rests on the same comparison
# agreeing everywhere else.
#
# Engagement counters keep every comparison non-vacuous: a case that silently
# stopped driving would compare the dense path against itself and pass, so each
# case asserts which path it took.

using Test
include("testutils.jl")
using EarthSciAST
const EA = EarthSciAST

# ---- small JSON AST builders ----
function _agg(output_idx, ranges, expr; kw...)
    d = Dict{String, Any}(
        "op" => "faq", "output_idx" => collect(output_idx),
        "ranges" => Dict{String, Any}(
            k => (v isa AbstractString ? Dict{String, Any}("from" => v) : v)
                for (k, v) in ranges
        ),
        "args" => Any[], "expr" => expr
    )
    for (k, v) in kw
        d[String(k)] = v
    end
    return d
end
_ovj(src, tgt; eps = 1.0e-9) = Any[
    Dict{String, Any}(
        "overlap" => Dict{String, Any}(
            "src_env" => Any[src...], "tgt_env" => Any[tgt...], "eps" => eps
        )
    ),
]
# The overlap area of two axis-aligned square rings, from their SW (vertex 1)
# and NE (vertex 3) corners: the product of the two axes' interval overlaps,
# each clamped at `+0.0`, so a disjoint pair is exactly `+0.0`. `a` and `b` are
# `index(ring_stack, cell)` slices.
_corner(slice, v, c) = jidx(slice["args"]..., v, c)
_axis_overlap(a, b, c) = jop(
    "max", 0.0,
    jop("-", jop("min", _corner(a, 3, c), _corner(b, 3, c)), jop("max", _corner(a, 1, c), _corner(b, 1, c)))
)
_pia(a, b) = jop("*", _axis_overlap(a, b, 1), _axis_overlap(a, b, 2))

# One axis-aligned square ring at `(x, y)` with side `w`, CCW from the SW corner.
function sq!(R, p, x, y, w)
    R[p, 1, 1] = x;     R[p, 1, 2] = y
    R[p, 2, 1] = x + w; R[p, 2, 2] = y
    R[p, 3, 1] = x + w; R[p, 3, 2] = y + w
    R[p, 4, 1] = x;     R[p, 4, 2] = y + w
    return R
end

# A SEPARATING fixture: two target cells far apart, each strictly containing two
# small sources. Every candidate pair has POSITIVE area; every non-candidate
# pair is fully disjoint, so the dense sweep computes an exact `0.0` there. That
# is what makes the additive cases neutral and the `min`/`prod` cases diverge.
const SRC = let R = zeros(Float64, 4, 4, 2)
    sq!(R, 1, 0.2, 0.2, 0.2); sq!(R, 2, 0.6, 0.6, 0.2)
    sq!(R, 3, 2.2, 0.2, 0.2); sq!(R, 4, 2.6, 0.6, 0.2)
    R
end
const TGT = let R = zeros(Float64, 2, 4, 2)
    sq!(R, 1, 0.0, 0.0, 1.0); sq!(R, 2, 2.0, 0.0, 1.0)
    R
end
const IDX = Dict{String, Int}("S" => 4, "T" => 2, "K" => 3)
const SHAPES = Dict{String, Vector{String}}(
    "src_poly" => ["S", "V", "C"], "tgt_poly" => ["T", "V", "C"],
    "F_src" => ["S"], "A_j" => ["T"], "kk" => ["K"]
)
const ENV0 = Dict{String, Any}(
    "src_poly" => SRC, "tgt_poly" => TGT, "atol" => 1.0e-12,
    "F_src" => Float64[1.0, -2.0, 3.5, -0.0],
    "A_j" => Float64[1.0, 1.0],
    "kk" => Float64[1.0, 2.0, 3.0]
)

# How the overlap-gated sweeps of one call were driven: (driven, gated per
# tuple, no gate), from the call's engagement counts.
_drives(c) = (
    get(c, :geom_overlap_drive, 0), get(c, :geom_overlap_gate_only, 0),
    get(c, :geom_overlap_none, 0),
)

# Materialize `json` under `native` and, separately, under
# `compiler=:interpreter` (the dense sweep, gated per tuple).
# Returns (native, interpreter, drive, gate_only, none), the counts for the
# native sweep.
function both_ways(json, env = ENV0, idx = IDX)
    rhs = EA.expression_from_json(json)
    got, counts = EA.Internal.counting() do
        EA._materialize_geom_array(rhs, copy(env), nothing, idx, SHAPES)
    end
    dd, dg, dn = _drives(counts)
    ref = EA._with_compiler_plan(EA._compiler_plan(:interpreter)) do
        EA._materialize_geom_array(rhs, copy(env), nothing, idx, SHAPES)
    end
    return got, ref, dd, dg, dn
end

# Does dropping the `join` clause change this document's values? A pruned
# tuple that would have contributed something other than the fold identity is
# exactly what makes them differ, and the `min`/`prod` case below is the one
# document in this file where that happens.
function gate_changes_values(json, env = ENV0, idx = IDX)
    got = EA._materialize_geom_array(
        EA.expression_from_json(json), copy(env), nothing, idx, SHAPES
    )
    bare = EA._materialize_geom_array(
        EA.expression_from_json(delete!(copy(json), "join")),
        copy(env), nothing, idx, SHAPES
    )
    return !bitsame(got, bare)
end

const A_IJ = _agg(
    ["i", "j"], ["i" => "S", "j" => "T"],
    _pia(jidx("src_poly", "i"), jidx("tgt_poly", "j"));
    join = _ovj(["src_poly"], ["tgt_poly"])
)

@testset "setup-time overlap broad phase" begin

    @testset "A_ij weight matrix: PAIRS-driven, bit-identical" begin
        got, ref, dd, dg, dn = both_ways(A_IJ)
        @test (dd, dg, dn) == (1, 0, 0)        # really driven from the candidates
        @test bitsame(got, ref)
        @test length(unique(got)) > 1          # not a vacuous all-zeros pass
        # The matrix is genuinely sparse: 4 positive cells out of 8, and every
        # pruned cell is EXACTLY +0.0 (a `-0.0` there would fail `isequal`).
        @test count(!iszero, got) == 4
        @test any(iszero, got)
        @test all(x -> !(x === -0.0), got)
        @test !gate_changes_values(A_IJ)       # ... and the two agree
    end

    @testset "apply contraction: RESTRICT-driven, bit-identical" begin
        # The `conservative_overlap_apply_gated` shape: contract over the source
        # index, gated by the same overlap clause, with the sliver filter on top.
        # `F_src` carries a negative and a `-0.0` so the fold is not sign-trivial.
        env = merge(
            copy(ENV0), Dict{String, Any}(
                "A_ij" => EA._materialize_geom_array(
                    EA.expression_from_json(A_IJ),
                    copy(ENV0), nothing, IDX, SHAPES
                )
            )
        )
        body = jop(
            "/", jop("*", jidx("A_ij", "i", "j"), jidx("F_src", "i")),
            jidx("A_j", "j")
        )
        for (nm, extra) in (
                "filtered" => Dict{String, Any}(
                    "filter" => jop(">", jidx("A_ij", "i", "j"), "atol")
                ),
                "unfiltered" => Dict{String, Any}(),
            )
            j = _agg(
                ["j"], ["i" => "S", "j" => "T"], body;
                join = _ovj(["src_poly"], ["tgt_poly"])
            )
            merge!(j, extra)
            got, ref, dd, dg, dn = both_ways(j, env)
            @test (nm, dd, dg, dn) == (nm, 1, 0, 0)
            @test (nm, bitsame(got, ref)) == (nm, true)
            @test (nm, length(unique(got)) > 1) == (nm, true)
            @test (nm, gate_changes_values(j, env)) == (nm, false)
        end
    end

    @testset "additive folds stay neutral; sum_product too" begin
        for (nm, extra) in (
                "plus" => Dict{String, Any}("reduce" => "+"),
                "sum" => Dict{String, Any}("reduce" => "sum"),
                "semiring" => Dict{String, Any}("semiring" => "sum_product"),
                "max" => Dict{String, Any}("reduce" => "max"),
            )
            j = _agg(
                ["j"], ["i" => "S", "j" => "T"],
                _pia(jidx("src_poly", "i"), jidx("tgt_poly", "j"));
                join = _ovj(["src_poly"], ["tgt_poly"])
            )
            merge!(j, extra)
            got, ref, dd, _, _ = both_ways(j)
            @test (nm, dd) == (nm, 1)
            @test (nm, bitsame(got, ref)) == (nm, true)
            @test (nm, gate_changes_values(j)) == (nm, false)
        end
    end

    # ---- the documented behaviour CHANGE, and the oracle that catches it ----

    @testset "min/prod folds: the clause changes the values, both compilers agree" begin
        # 0̄ is `+Inf` for `min` and `1.0` for `prod`, so a pruned pair
        # contributes nothing. Without the clause the sweep folds in the exact
        # `0.0` computed for that disjoint pair, zeroing the reduction. The
        # gated value is the one CONFORMANCE_SPEC §5.5.6 specifies, and the
        # interpreter gives it too.
        for (nm, red) in ("min" => "min", "prod" => "prod")
            j = _agg(
                ["j"], ["i" => "S", "j" => "T"],
                _pia(jidx("src_poly", "i"), jidx("tgt_poly", "j"));
                join = _ovj(["src_poly"], ["tgt_poly"])
            )
            j["reduce"] = red
            got, ref, dd, _, _ = both_ways(j)
            @test (nm, dd) == (nm, 1)
            @test (nm, bitsame(got, ref)) == (nm, true)
            @test (nm, all(x -> x > 0, got)) == (nm, true) # candidates only
            bare = EA._materialize_geom_array(
                EA.expression_from_json(delete!(copy(j), "join")),
                copy(ENV0), nothing, IDX, SHAPES
            )
            @test (nm, all(iszero, bare)) == (nm, true)    # no clause: a 0.0 folds in
            # The comparison FIRES here. Without this the neutrality asserted
            # above would be unfalsifiable.
            @test (nm, gate_changes_values(j)) == (nm, true)
        end
    end

    # ---- switches, declines and counters ----

    @testset "the interpreter gates the dense sweep per tuple, never drives" begin
        rhs = EA.expression_from_json(A_IJ)
        _, counts = EA.Internal.counting() do
            EA._with_compiler_plan(EA._compiler_plan(:interpreter)) do
                EA._materialize_geom_array(rhs, copy(ENV0), nothing, IDX, SHAPES)
            end
        end
        dd, dg, dn = _drives(counts)
        @test dd == 0
        @test dg == 1   # resolved, tested per tuple
        @test dn == 0
    end

    @testset "a shape the planner declines is GATED, not driven" begin
        # Both gated symbols contracted, with an unrelated output index: the
        # planner offers `:pairs`, which the contracting sweep cannot express,
        # so the gate falls back to a per-tuple membership test. Same admitted
        # set, full-product cost — and the values must still match the gated
        # meaning, so compare against the DRIVEN A_ij row-sum rather than the
        # ungated sweep.
        j = _agg(
            ["k"], ["i" => "S", "j" => "T", "k" => "K"],
            jop(
                "*", _pia(jidx("src_poly", "i"), jidx("tgt_poly", "j")),
                jidx("kk", "k")
            );
            join = _ovj(["src_poly"], ["tgt_poly"])
        )
        rhs = EA.expression_from_json(j)
        got, counts = EA.Internal.counting() do
            EA._materialize_geom_array(rhs, copy(ENV0), nothing, IDX, SHAPES)
        end
        @test _drives(counts)[1] == 0
        @test _drives(counts)[2] == 1
        # Total overlap area is 4 × 0.04; scaled by kk = [1,2,3].
        total = sum(
            EA._materialize_geom_array(
                EA.expression_from_json(A_IJ),
                copy(ENV0), nothing, IDX, SHAPES
            )
        )
        @test all(k -> isapprox(got[k], total * ENV0["kk"][k]; atol = 1.0e-12), 1:3)
        @test length(unique(got)) > 1
    end

    @testset "unresolvable overlap clauses raise a coded error" begin
        body = _pia(jidx("src_poly", "i"), jidx("tgt_poly", "j"))
        bad_buffer = merge(ENV0, Dict{String, Any}("src_poly" => [1.0, 2.0, 3.0]))
        for (name, env, sh, detail) in [
                ("not_a_factor", ENV0, SHAPES, "not_a_factor"),
                ("kk", ENV0, merge(SHAPES, Dict("kk" => ["K", "verts", "xy"])), "position axis 'K'"),
                ("src_poly", bad_buffer, SHAPES, "expected rank 3"),
            ]
            j = _agg(
                ["i", "j"], ["i" => "S", "j" => "T"], body;
                join = _ovj([name], ["tgt_poly"])
            )
            failure = try
                EA._materialize_geom_array(EA.expression_from_json(j), copy(env), nothing, IDX, sh)
                nothing
            catch err
                err
            end
            @test failure isa EA.TreeWalkError
            @test failure.code == "E_TREEWALK_JOIN_OVERLAP"
            @test occursin(detail, sprint(showerror, failure))
        end
    end

    @testset "nested overlap reductions visit candidate pairs" begin
        inner = _agg(
            String[], ["i" => "S", "j" => "T"], 1.0;
            join = _ovj(["src_poly"], ["tgt_poly"])
        )
        outer = _agg(["k"], ["k" => "K"], inner)
        rhs = EA.expression_from_json(outer)
        idx = merge(IDX, Dict("K" => 65))
        got, counts = EA.Internal.counting() do
            EA._materialize_geom_array(rhs, copy(ENV0), nothing, idx, SHAPES)
        end
        ref, dense_counts = EA.Internal.counting() do
            EA._with_compiler_plan(EA._compiler_plan(:interpreter)) do
                EA._materialize_geom_array(rhs, copy(ENV0), nothing, idx, SHAPES)
            end
        end
        @test got == ref == fill(4.0, 65)
        @test counts[:geom_nested_overlap_visits] == 4 * 65
        @test dense_counts[:geom_nested_overlap_visits] == 8 * 65
    end

    @testset "a driver still applies subsequent overlap gates" begin
        env = merge(ENV0, Dict{String, Any}("shifted_tgt" => ENV0["tgt_poly"] .+ 20.0))
        sh = merge(SHAPES, Dict("shifted_tgt" => SHAPES["tgt_poly"]))
        joins = vcat(_ovj(["src_poly"], ["tgt_poly"]), _ovj(["src_poly"], ["shifted_tgt"]))
        body = _agg(["i", "j"], ["i" => "S", "j" => "T"], 7.0; join = joins, reduce = "prod")
        got = EA._materialize_geom_array(EA.expression_from_json(body), env, nothing, IDX, sh)
        @test all(==(1.0), got)
    end

    @testset "a document with no overlap clause is untouched" begin
        j = _agg(
            ["i", "j"], ["i" => "S", "j" => "T"],
            _pia(jidx("src_poly", "i"), jidx("tgt_poly", "j"))
        )
        got, ref, dd, dg, dn = both_ways(j)
        @test (dd, dg, dn) == (0, 0, 1)   # resolution declines before it starts
        @test bitsame(got, ref)
        @test length(unique(got)) > 1
    end

    @testset "the candidate index is memoized per setup pass" begin
        # `_geo_overlap_index` must hand the SAME `_OverlapIndex` back for a
        # repeated clause — that is what stops a six-species regrid from
        # rebuilding the candidate set (and its adjacency views) six times.
        clause = EA.expression_from_json(A_IJ).join[1]
        cache = Dict{Tuple{Vector{String}, Vector{String}, Float64}, EA._OverlapIndex}()
        a = EA._geo_overlap_index(clause, ENV0, cache)
        b = EA._geo_overlap_index(clause, ENV0, cache)
        @test a === b
        @test length(cache) == 1
        @test length(a) == 4                     # exactly the 4 containing pairs
        # ... and with no cache it still resolves, just freshly each time.
        c = EA._geo_overlap_index(clause, ENV0, nothing)
        @test !(c === a)
        @test c.pairs == a.pairs
    end

end
