# The affine tier's run-time contraction fold (`_AffineReduce` /
# `_NK_AREDUCE`, stencil_affine.jl + access_kernel.jl + codegen_kernel.jl).
#
# A constant-bound contraction is not UNROLLED by the affine tier (one term per
# contracted index in every kernel body would make the emitted code and its
# first-call compile grow with the contraction length): it is compiled with its
# contracted indices kept symbolic as extra loop dims of the box, and the kernel folds the
# body over them at run time. This pins:
#
#   * BIT-IDENTITY, `===` per element, against `compiler=:interpreter` (which
#     turns the affine tier off and unrolls each output cell's reduction), over
#     data with no exact zeros and no integers, so a fold-order difference shows
#     in the last bit: the four ⊕, a filter, two contracted indices (the first
#     varies fastest), and a contraction whose output is rank 3 (so the fold
#     binds a fourth loop dim);
#   * the emitted code is the same size at every contraction length;
#   * ForwardDiff through the fold;
#   * the unroll is still what a contraction the loop form declines gets (a
#     ghost along the contracted axis cuts it).

using Test
using ForwardDiff
include("testutils.jl")
include("dual_testutils.jl")

const _AR = EarthSciAST

_ar_lhs(v, idxs, ranges) = Dict(
    "op" => "faq", "args" => Any[], "output_idx" => Any[idxs...],
    "ranges" => Dict(k => Any[r...] for (k, r) in ranges),
    "expr" => Dict(
        "op" => "D", "args" => Any[
            Dict("op" => "index", "args" => Any[v, idxs...]),
        ], "wrt" => "t"
    )
)

# D(y[i…]) = ⊕_{k…} body, with the source `e` a state decaying at a unit rate.
function _ar_doc(
        out_idx, out_ranges, cnames, cranges, body; red = "+", filter = nothing,
        evars = Dict{String, Any}()
    )
    agg = Dict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => Any[out_idx...],
        "ranges" => merge(
            Dict(k => Any[r...] for (k, r) in zip(out_idx, out_ranges)),
            Dict(k => Any[r...] for (k, r) in zip(cnames, cranges))
        ),
        "reduce" => red, "expr" => body
    )
    filter === nothing || (agg["filter"] = filter)
    vars = Dict{String, Any}("y" => Dict("type" => "unknown", "shape" => Any[out_idx...]))
    merge!(vars, evars)
    eqs = Any[Dict("lhs" => _ar_lhs("y", out_idx, zip(out_idx, out_ranges)), "rhs" => agg)]
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "ar"),
        "models" => Dict("R" => Dict{String, Any}("variables" => vars, "equations" => eqs))
    )
end

# The document's one component is `R`; the build takes and returns its names
# qualified.
function _ar_build(doc, ics; compiler = :native)
    f!, u0, p, _, vm, rep = _AR.Internal.build(
        doc; initial_conditions = Dict("R.$k" => v for (k, v) in ics), compiler = compiler
    )
    return f!, u0, p, vm, rep.counts
end

# A perturbed state with no exact zeros and no integers.
_ar_u(u0) = Float64[u0[i] + 0.37 + 0.013 * sin(1.7i) for i in eachindex(u0)]

function _ar_du(f!, u, p)
    du = similar(u)
    fill!(du, NaN)
    f!(du, u, p, 0.25)
    return du
end

# du under native and the interpreter, matched by state name.
function _ar_agree(doc, ics)
    fn, un, pn, vn, tally = _ar_build(doc, ics)
    fi, ui, pi_, vi, _ = _ar_build(doc, ics; compiler = :interpreter)
    u = _ar_u(un)
    ui2 = similar(ui)
    for (k, j) in vi
        ui2[j] = u[vn[k]]
    end
    dn = _ar_du(fn, u, pn)
    di = _ar_du(fi, ui2, pi_)
    same = all(dn[vn[k]] === di[j] for (k, j) in vi)
    return same, tally, (fn, u, pn, vn), (fi, ui2, pi_, vi)
end

_ar_emitted_nodes(f!) = begin
    ks = f!.state.kernels
    cgf = getfield(ks, :cgf)
    ex = _AR.RuntimeGeneratedFunctions.get_expression(cgf)
    sz(e) = e isa Expr ? 1 + sum(sz, e.args; init = 0) : 1
    sz(ex)
end

# A dense, non-uniform, non-integer coefficient of the loop indices, written
# into the document (the scaling tier's source-receptor K is the same kind of
# thing): the kernel evaluates it from the loop indices at every term, so its
# reduction-dim reads are the loop-index leaf of the fold's bound dims.
_ar_w(i, k) = jop(
    "+",
    jop(
        "*", 0.001, jop(
            "+", 1, jop(
                "sin",
                jop("+", jop("*", 0.7, i, k), 0.3)
            )
        )
    ),
    jop("/", 0.25, jop("+", i, k))
)

# The dense source-receptor shape: y[i] = Σ_k W(i,k)·e[k].
function _ar_sr_doc(n, m; red = "+", filter = nothing, body = nothing)
    b = body === nothing ? jop("*", _ar_w("i", "k"), jidx("e", "k")) : body
    doc = _ar_doc(
        ["i"], [(1, n)], ["k"], [(1, m)], b; red = red, filter = filter,
        evars = Dict("e" => Dict("type" => "unknown", "shape" => Any["k"]))
    )
    push!(
        doc["models"]["R"]["equations"], Dict(
            "lhs" => _ar_lhs("e", ["k"], [("k", (1, m))]),
            "rhs" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any["k"],
                "ranges" => Dict("k" => Any[1, m]),
                "expr" => jop("-", jidx("e", "k"))
            )
        )
    )
    return doc
end
_ar_sr_ics(n, m) = merge(
    Dict{String, Any}("y[$i]" => 0.1 * i for i in 1:n),
    Dict{String, Any}("e[$k]" => 1.0 + 0.01 * k for k in 1:m)
)

@testset "affine run-time contraction fold" begin

    @testset "source-receptor ⊕=$red" for red in ("+", "*", "max", "min")
        same, tally, _, _ = _ar_agree(_ar_sr_doc(12, 40; red = red), _ar_sr_ics(12, 40))
        @test same
        @test get(tally, :affine_reduce, 0) >= 1
        @test get(tally, :array_contraction_codegen, 0) == 0
    end

    @testset "filter (the unroll's per-term ifelse guard)" begin
        filt = jop(">", _ar_w("i", "k"), 0.02)
        same, tally, _, _ = _ar_agree(_ar_sr_doc(12, 40; filter = filt), _ar_sr_ics(12, 40))
        @test same
        @test get(tally, :affine_reduce, 0) >= 1
    end

    @testset "emitted code is flat in the contraction length" begin
        sizes = Int[]
        for m in (16, 64, 256)
            f!, _, _, _, tally = _ar_build(_ar_sr_doc(12, m), _ar_sr_ics(12, m))
            @test get(tally, :affine_reduce, 0) >= 1
            push!(sizes, _ar_emitted_nodes(f!))
        end
        @test allequal(sizes)
    end

    @testset "two contracted indices, the first fastest" begin
        n, m1, m2 = 5, 7, 6
        body = jop(
            "*", _ar_w("i", "k"), jop("+", 1, jop("*", 0.1, "l")),
            jop("+", jidx("e", "k"), jop("*", 0.5, jidx("g", "l")))
        )
        doc = _ar_doc(
            ["i"], [(1, n)], ["k", "l"], [(1, m1), (1, m2)], body;
            evars = Dict(
                "e" => Dict("type" => "unknown", "shape" => Any["k"]),
                "g" => Dict("type" => "unknown", "shape" => Any["l"])
            )
        )
        for (name, axis, extent) in (("e", "k", m1), ("g", "l", m2))
            push!(
                doc["models"]["R"]["equations"],
                Dict("lhs" => _ar_lhs(name, [axis], [(axis, (1, extent))]), "rhs" => 0.0)
            )
        end
        ics = merge(
            Dict{String, Any}("y[$i]" => 0.0 for i in 1:n),
            Dict{String, Any}("e[$k]" => 1.0 + 0.01k for k in 1:m1),
            Dict{String, Any}("g[$l]" => 2.0 - 0.03l for l in 1:m2)
        )
        same, tally, _, _ = _ar_agree(doc, ics)
        @test same
        @test get(tally, :affine_reduce, 0) >= 1
    end

    @testset "rank-3 output: the fold binds a fourth loop dim" begin
        ni, nj, nk, m = 3, 4, 2, 9
        body = jop(
            "*", _ar_w(jop("+", "i", "j"), "q"),
            jop("+", 1, jop("*", 0.1, "k")), jidx("e", "q")
        )
        doc = _ar_doc(
            ["i", "j", "k"], [(1, ni), (1, nj), (1, nk)], ["q"], [(1, m)], body;
            evars = Dict("e" => Dict("type" => "unknown", "shape" => Any["q"]))
        )
        push!(
            doc["models"]["R"]["equations"],
            Dict("lhs" => _ar_lhs("e", ["q"], [("q", (1, m))]), "rhs" => 0.0)
        )
        ics = merge(
            Dict{String, Any}(
                "y[$i,$j,$k]" => 0.0
                    for i in 1:ni, j in 1:nj, k in 1:nk
            ),
            Dict{String, Any}("e[$q]" => 1.0 + 0.02q for q in 1:m)
        )
        same, tally, _, _ = _ar_agree(doc, ics)
        @test same
        @test get(tally, :affine_reduce, 0) >= 1
    end

    # y[i] = ⊕_k K[i,k]·e[k] over a STATE matrix K: K's column-major block is
    # contiguous along i and strided along k, so the kernel runs the
    # interchanged nest (cells innermost) at Float64 and the per-cell nest
    # under a dual number; both must be bitwise the interpreter's.
    @testset "strided operand: interchanged nest ⊕=$red" for red in ("+", "*", "max", "min")
        n, m = 13, 29
        doc = _ar_sr_doc(
            n, m; red = red,
            body = jop("*", jidx("K", "i", "k"), jidx("e", "k"))
        )
        doc["models"]["R"]["variables"]["K"] =
            Dict("type" => "unknown", "shape" => Any["i", "k"])
        push!(
            doc["models"]["R"]["equations"], Dict(
                "lhs" => _ar_lhs("K", ["i", "k"], [("i", (1, n)), ("k", (1, m))]),
                "rhs" => Dict(
                    "op" => "faq", "args" => Any[], "output_idx" => Any["i", "k"],
                    "ranges" => Dict("i" => Any[1, n], "k" => Any[1, m]),
                    "expr" => jop("*", -0.5, jidx("K", "i", "k"))
                )
            )
        )
        ics = merge(
            _ar_sr_ics(n, m),
            Dict{String, Any}(
                "K[$i,$k]" => 0.001 * (1 + sin(0.7 * i * k + 0.3))
                    for i in 1:n, k in 1:m
            )
        )
        same, tally, (fn, u, pn, vn), (fi, ui, pi_, vi) = _ar_agree(doc, ics)
        @test same
        @test get(tally, :affine_reduce, 0) >= 1
        ex = _AR.RuntimeGeneratedFunctions.get_expression(
            getfield(fn.state.kernels, :cgf)
        )
        @test occursin("eltype(du) === Float64", string(ex))
        seed = Float64[0.3 + 0.01 * sin(i) for i in eachindex(u)]
        seedi = similar(seed)
        for (k, j) in vi
            seedi[j] = seed[vn[k]]
        end
        gn = dual_derivative(s -> _ar_du(fn, u .+ s .* seed, pn), 0.0)
        gi = dual_derivative(s -> _ar_du(fi, ui .+ s .* seedi, pi_), 0.0)
        @test all(gn[vn[k]] === gi[j] for (k, j) in vi)
    end

    @testset "ForwardDiff through the fold" begin
        same, _, (fn, u, pn, vn), (fi, ui, pi_, vi) =
            _ar_agree(_ar_sr_doc(10, 30), _ar_sr_ics(10, 30))
        @test same
        seed = Float64[0.3 + 0.01 * sin(i) for i in eachindex(u)]
        seedi = similar(seed)
        for (k, j) in vi
            seedi[j] = seed[vn[k]]
        end
        gn = dual_derivative(s -> _ar_du(fn, u .+ s .* seed, pn), 0.0)
        gi = dual_derivative(s -> _ar_du(fi, ui .+ s .* seedi, pi_), 0.0)
        @test all(gn[vn[k]] == gi[j] for (k, j) in vi)
    end

    @testset "zero allocations per call" begin
        fn, u0, p, _, _ = _ar_build(_ar_sr_doc(12, 64), _ar_sr_ics(12, 64))
        du = similar(u0)
        fn(du, u0, p, 0.0)
        # Julia >= 1.12 only: older versions box across RuntimeGeneratedFunction inner functions and @testset-scope reads.
        if VERSION >= v"1.12"
            @test (@allocated fn(du, u0, p, 0.0)) == 0
        end
    end

    @testset "a ghost along the contracted axis keeps the unroll" begin
        # y[i] = Σ_k w[k]·e[i+k-2]: the source is a ghost past either end, so the
        # contracted axis is cut and the loop form declines.
        n = 10
        body = jop(
            "*", jop("+", 0.25, jop("*", 0.1, "k")),
            jidx("e", jop("-", jop("+", "i", "k"), 2))
        )
        doc = _ar_doc(
            ["i"], [(1, n)], ["k"], [(1, 3)], body;
            evars = Dict("e" => Dict("type" => "unknown", "shape" => Any["i"]))
        )
        push!(
            doc["models"]["R"]["equations"], Dict(
                "lhs" => _ar_lhs("e", ["i"], [("i", (1, n))]),
                "rhs" => Dict(
                    "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
                    "ranges" => Dict("i" => Any[1, n]),
                    "expr" => jop("-", jidx("e", "i"))
                )
            )
        )
        ics = merge(
            Dict{String, Any}("y[$i]" => 0.0 for i in 1:n),
            Dict{String, Any}("e[$i]" => 1.0 + 0.1i for i in 1:n)
        )
        same, tally, _, _ = _ar_agree(doc, ics)
        @test same
        @test get(tally, :affine_reduce, 0) == 0
        @test get(tally, :affine, 0) >= 1
    end
end
