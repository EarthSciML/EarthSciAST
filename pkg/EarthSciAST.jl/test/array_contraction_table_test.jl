# The whole-array contraction nest's general form (array_contraction.jl,
# `_ACTable`; build_array_equation.jl `_try_compile_array_contraction`): the contractions that
# otherwise took the per-cell build — one resolve and compile per output cell.
#
#   * a JOIN-GATED contraction and a RAGGED (per-cell bound) one compile to ONE
#     symbolic term plus data: each output cell's admitted contracted tuples, in
#     the per-cell expansion's order, as a table the emitted fold walks;
#   * a FILTER is the expansion's `ifelse(filter, term, 0̄)` guard, kept symbolic;
#   * a join-gated producer behind a materialized observed (a regrid's apply
#     step) is unwrapped onto that path too.
#
# Each is BIT-IDENTICAL (`===`) to `compiler=:interpreter`, which turns the nest
# off and expands every cell, and none of them reaches the per-cell build.

using Test
using ForwardDiff
using JSON3
include("testutils.jl")

const _ACT = EarthSciAST
const _ACT_REPO = normpath(joinpath(@__DIR__, "..", "..", ".."))

function _act_problem(file, compiler, u0)
    return _ACT.Internal.counting() do
        _ACT.esm_problem(file, (0.0, 1.0); compiler = compiler, u0 = u0)
    end
end

function _act_du(prob, u)
    du = similar(u)
    fill!(du, NaN)
    prob.f!(du, u, prob.p, 0.3)
    return du
end

# du under native and the interpreter, at a state perturbed off the initial one
# (no exact zeros), matched by state name.
function _act_agree(path)
    file = _ACT.load_path(path)
    # The starting values the documents' ODE states leave to the harness
    # (esm-spec §11.4).
    u0 = harness_u0(path)
    pn, tally = _act_problem(file, :native, u0)
    pi_, _ = _act_problem(file, :interpreter, u0)
    u = Float64[pn.u0[i] + 0.41 + 0.017 * sin(1.3i) for i in eachindex(pn.u0)]
    ui = similar(pi_.u0)
    for (k, j) in pi_.var_map
        ui[j] = u[pn.var_map[k]]
    end
    dn = _act_du(pn, u)
    di = _act_du(pi_, ui)
    same = all(dn[pn.var_map[k]] === di[j] for (k, j) in pi_.var_map)
    tiers = Dict(_ACT.tier_histogram(_ACT.compiler_report(pn)))
    return same, tally, tiers, (pn, u), (pi_, ui)
end

_act_fixture(rel) = joinpath(_ACT_REPO, rel)

# The derivative of `f` at `x`, at one dual-number type for the whole file, so
# each right-hand side compiles once for it.
_act_derivative(f, x) = ForwardDiff.partials.(f(ForwardDiff.Dual{Nothing}(x, 1.0)), 1)

# The steady call's allocation, behind a function barrier so the testset's
# own scope (variables a closure captures) cannot box its arguments.
function _act_steady_alloc(prob, u)
    du = similar(u)
    prob.f!(du, u, prob.p, 0.0)
    return @allocated prob.f!(du, u, prob.p, 0.0)
end

# Expression nodes of every distinct generated function reachable from `root`
# (the scaling tier's code-size measure, less the walked trees).
function _act_emitted(root)
    RGF = _ACT.RuntimeGeneratedFunctions
    sz(e) = e isa Expr ? 1 + sum(sz, e.args; init = 0) : 1
    seen = IdDict{Any, Nothing}(); ids = Set{Any}(); total = 0
    stack = Any[root]
    while !isempty(stack)
        x = pop!(stack)
        T = typeof(x)
        (isbitstype(T) || x isa AbstractString || x isa Symbol || x isa Module) && continue
        if ismutable(x)
            haskey(seen, x) && continue
            seen[x] = nothing
        end
        if x isa RGF.RuntimeGeneratedFunction
            id = T.parameters[4]
            id in ids || (push!(ids, id); total += sz(RGF.get_expression(x)))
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
    return total
end

@testset "whole-array contraction nest: gated, ragged and filtered" begin

    @testset "$(basename(rel))" for rel in (
            "tests/valid/faq/join_moves_running_exhaust.esm",   # join gate
            "tests/valid/faq/ragged_member_gather.esm",         # ragged bound
            "tests/valid/geometry/conservative_regrid_assembly.esm",
        )  # join + filter
        same, tally, tiers, _, _ = _act_agree(_act_fixture(rel))
        @test same
        @test get(tally, :array_contraction_codegen, 0) >= 1
        @test get(tally, :percell_acc, 0) == 0
        @test !haskey(tiers, :percell_build)
    end

    # Both regrid cases use the same native and interpreter builds.
    regrid = _act_agree(_act_fixture("tests/conformance/scaling/fixtures/regrid/regrid_N100.esm"))

    @testset "a materialized observed over a join-gated producer" begin
        same, tally, tiers, (pn, u), (pi_, ui) = regrid
        @test same
        @test get(tally, :percell_acc, 0) == 0
        @test !haskey(tiers, :percell_build)
        du = similar(u)
        pn.f!(du, u, pn.p, 0.0)
        # Julia >= 1.12 only: older versions box across RuntimeGeneratedFunction inner functions and @testset-scope reads.
        if VERSION >= v"1.12"
            @test (@allocated pn.f!(du, u, pn.p, 0.0)) == 0
        end
        seed = Float64[0.2 + 0.01 * cos(i) for i in eachindex(u)]
        seedi = similar(seed)
        for (k, j) in pi_.var_map
            seedi[j] = seed[pn.var_map[k]]
        end
        gn = _act_derivative(s -> _act_du(pn, u .+ s .* seed), 0.0)
        gi = _act_derivative(s -> _act_du(pi_, ui .+ s .* seedi), 0.0)
        @test all(gn[pn.var_map[k]] == gi[j] for (k, j) in pi_.var_map)
    end

    @testset "a parameter gate folds only the entries it admits, refilled when p moves" begin
        # The regrid's apply folds W[i,j]·F_src[i] under the gate A_ij > atol,
        # which reads only a build constant and a parameter: the nest folds the
        # entries the gate admits at the current `p`, and D(F_tgt) is computed
        # in the same pass from the value it stores.
        _, tally, _, (pn, u), (pi_, ui) = regrid
        @test get(tally, :array_contraction_consumer, 0) == 1
        f = pn.f!
        # The observed fill stages the right-hand side runs before its state stage.
        levels = f.observed.levels
        gens = levels[1].contractions.gens
        @test length(gens) == 1 && gens[1].mask !== nothing
        # No contraction the right-hand side keeps holds its re-emission closure.
        @test all(g -> g.remit === nothing, (g for lvl in levels for g in lvl.contractions.gens))
        # Every parameter value takes the interpreter's result bit for bit,
        # through each refill and back: atol past the half-overlaps closes
        # their gates, a negative atol opens the zero-overlap ones too.
        key = Symbol("Regrid.atol")
        for atol in (0.6, -1.0, pn.p[key], 0.6)
            pn2 = merge(pn.p, NamedTuple{(key,)}((atol,)))
            pi2 = merge(pi_.p, NamedTuple{(key,)}((atol,)))
            dn = similar(u); fill!(dn, NaN); f(dn, u, pn2, 0.3)
            di = similar(ui); fill!(di, NaN); pi_.f!(di, ui, pi2, 0.3)
            @test all(dn[pn.var_map[k]] === di[j] for (k, j) in pi_.var_map)
        end
        # A derivative through the parameters (a dual-valued `p`).
        kd = Symbol("Regrid.kd")
        dk(prob, uu) = _act_derivative(
            x -> (
                d = zeros(typeof(x), length(uu));
                prob.f!(d, uu, merge(prob.p, NamedTuple{(kd,)}((x,))), 0.3); d
            ),
            prob.p[kd]
        )
        gn, gi = dk(pn, u), dk(pi_, ui)
        @test all(gn[pn.var_map[k]] === gi[j] for (k, j) in pi_.var_map)
        # A solver differentiating through `p` alternates Float64 and dual-valued
        # calls at one primal; the gate's admitted entries are the same for
        # both, so the mask is filled once and kept across the alternation, and
        # each call still takes the interpreter's result.
        mask = gens[1].mask
        pd = merge(pn.p, NamedTuple{(kd,)}((ForwardDiff.Dual(pn.p[kd], 1.0),)))
        pdi = merge(pi_.p, NamedTuple{(kd,)}((ForwardDiff.Dual(pi_.p[kd], 1.0),)))
        dref = similar(ui); fill!(dref, NaN); pi_.f!(dref, ui, pi_.p, 0.3)
        ddref = zeros(eltype(pdi[kd]), length(ui)); pi_.f!(ddref, ui, pdi, 0.3)
        f(similar(u), u, pn.p, 0.3)
        fills = mask.fills
        for _ in 1:3
            dn = similar(u); fill!(dn, NaN); f(dn, u, pn.p, 0.3)
            @test all(dn[pn.var_map[k]] === dref[j] for (k, j) in pi_.var_map)
            dd = zeros(eltype(pd[kd]), length(u)); f(dd, u, pd, 0.3)
            @test all(dd[pn.var_map[k]] == ddref[j] for (k, j) in pi_.var_map)
        end
        @test mask.fills == fills
        # A move of the primal still refills.
        f(similar(u), u, merge(pn.p, NamedTuple{(key,)}((0.6,))), 0.3)
        @test mask.fills == fills + 1
    end

    @testset "two contracted indices fold into one accumulator ($(tier))" for
        (asc, tier) in ((false, :array_contraction_codegen), (true, :affine_reduce))
        # Non-integer data, so the association of the fold shows in the last
        # bit: the expansion's fold is ((0̄ ⊕ t₁₁) ⊕ t₂₁) ⊕ …, one accumulator
        # over the whole (k, l) product, never a sum of per-l partial folds.
        # Walked descending, the contraction is the nest's (the affine tier's
        # run-time fold walks ascending unit-step ranges only); ascending, it is
        # that fold's, which holds the same one accumulator.
        n, m1, m2 = 5, 7, 6
        w(i, k, l) = (0.001 * (1 + sin(0.7i * k + 0.3)) + 0.25 / (i + k)) * (1 + 0.1l)
        W = [[[w(i, k, l) for l in 1:m2] for k in 1:m1] for i in 1:n]
        idx(v, a...) = Dict("op" => "index", "args" => Any[v, a...])
        op(o, a...) = Dict("op" => o, "args" => Any[a...])
        body = op(
            "*", idx(Dict("op" => "const", "args" => Any[], "value" => W), "i", "k", "l"),
            op("+", idx("e", "k"), op("*", 0.5, idx("g", "l")))
        )
        dlhs(v, i, n) = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[i],
            "ranges" => Dict(i => Any[1, n]),
            "expr" => Dict("op" => "D", "args" => Any[idx(v, i)], "wrt" => "t")
        )
        decay(v, i, n) = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[i],
            "ranges" => Dict(i => Any[1, n]), "expr" => op("*", -0.2, idx(v, i))
        )
        doc = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "act_two"),
            "models" => Dict(
                "M" => Dict{String, Any}(
                    "variables" => Dict(
                        "y" => Dict("type" => "unknown", "shape" => Any["i"]),
                        "e" => Dict("type" => "unknown", "shape" => Any["k"]),
                        "g" => Dict("type" => "unknown", "shape" => Any["l"])
                    ),
                    "equations" => Any[
                        Dict("lhs" => dlhs("e", "k", m1), "rhs" => decay("e", "k", m1)),
                        Dict("lhs" => dlhs("g", "l", m2), "rhs" => decay("g", "l", m2)),
                        Dict(
                            "lhs" => dlhs("y", "i", n),
                            "rhs" => Dict(
                                "op" => "faq", "args" => Any[], "reduce" => "+",
                                "output_idx" => Any["i"],
                                "ranges" => Dict(
                                    "i" => Any[1, n],
                                    "k" => asc ? Any[1, m1] : Any[m1, -1, 1],
                                    "l" => asc ? Any[1, m2] : Any[m2, -1, 1]
                                ),
                                "expr" => body
                            )
                        ),
                    ]
                )
            )
        )
        path = joinpath(mktempdir(), "act_two.esm")
        open(io -> JSON3.write(io, doc), path, "w")
        same, tally, tiers, _, _ = _act_agree(path)
        @test same
        @test get(tally, tier, 0) == 1
        @test !haskey(tiers, :percell_build)
    end

    @testset "the table holds the admitted tuples, not code" begin
        # The same ragged document at two member counts: the emitted nest is
        # the same size, and each cell's entries are its own members, in order.
        mk(sizes) = begin
            n = length(sizes)
            mx = maximum(sizes)
            members = [
                vcat(
                    collect(sum(sizes[1:(i - 1)]; init = 0) .+ (1:sizes[i])),
                    zeros(Int, mx - sizes[i])
                ) for i in 1:n
            ]
            flat = [10.0 + 0.5k + 0.01k^2 for k in 1:sum(sizes)]
            Dict{String, Any}(
                "esm" => "2.0.0", "metadata" => Dict("name" => "act_ragged"),
                "index_sets" => Dict(
                    "parents" => Dict("kind" => "interval", "size" => n),
                    "maxm" => Dict("kind" => "interval", "size" => mx),
                    "flat" => Dict("kind" => "interval", "size" => sum(sizes)),
                    "mop" => Dict(
                        "kind" => "ragged", "of" => Any["parents"],
                        "offsets" => "cnt", "values" => "mem"
                    )
                ),
                "models" => Dict(
                    "M" => Dict{String, Any}(
                        "variables" => Dict(
                            "cnt" => Dict("type" => "unknown", "shape" => Any["parents"]),
                            "mem" => Dict("type" => "unknown", "shape" => Any["parents", "maxm"]),
                            "x" => Dict("type" => "unknown", "shape" => Any["flat"]),
                            "tot" => Dict("type" => "unknown", "shape" => Any["parents"])
                        ),
                        "equations" => Any[
                            Dict(
                                "lhs" => "cnt", "rhs" => Dict(
                                    "op" => "const", "args" => Any[],
                                    "value" => sizes
                                )
                            ),
                            Dict(
                                "lhs" => "mem", "rhs" => Dict(
                                    "op" => "const", "args" => Any[],
                                    "value" => members
                                )
                            ),
                            Dict(
                                "lhs" => Dict(
                                    "op" => "faq", "args" => Any[],
                                    "output_idx" => Any["k"], "ranges" => Dict("k" => Dict("from" => "flat")),
                                    "expr" => Dict(
                                        "op" => "D", "args" => Any[
                                            Dict("op" => "index", "args" => Any["x", "k"]),
                                        ], "wrt" => "t"
                                    )
                                ),
                                "rhs" => Dict(
                                    "op" => "faq", "args" => Any[],
                                    "output_idx" => Any["k"], "ranges" => Dict("k" => Dict("from" => "flat")),
                                    "expr" => Dict(
                                        "op" => "*", "args" => Any[
                                            -0.1,
                                            Dict("op" => "index", "args" => Any["x", "k"]),
                                        ]
                                    )
                                )
                            ),
                            Dict(
                                "lhs" => Dict(
                                    "op" => "faq", "args" => Any[],
                                    "output_idx" => Any["i"], "ranges" => Dict("i" => Dict("from" => "parents")),
                                    "expr" => Dict(
                                        "op" => "D", "args" => Any[
                                            Dict("op" => "index", "args" => Any["tot", "i"]),
                                        ], "wrt" => "t"
                                    )
                                ),
                                "rhs" => Dict(
                                    "op" => "faq", "args" => Any[], "semiring" => "sum_product",
                                    "output_idx" => Any["i"],
                                    "ranges" => Dict(
                                        "i" => Dict("from" => "parents"),
                                        "j" => Dict("from" => "mop", "of" => Any["i"])
                                    ),
                                    "expr" => Dict(
                                        "op" => "*", "args" => Any[
                                            Dict(
                                                "op" => "index", "args" => Any[
                                                    "x",
                                                    Dict("op" => "index", "args" => Any["mem", "i", "j"]),
                                                ]
                                            ),
                                            Dict("op" => "+", "args" => Any["j", 0.5]),
                                        ]
                                    )
                                )
                            ),
                        ]
                    )
                )
            )
        end
        nodes = Int[]
        for sizes in ([1, 3, 2, 0, 4], [2, 1, 5, 3, 0, 1, 6, 2])
            doc = mk(sizes)
            path = joinpath(mktempdir(), "act_ragged.esm")
            open(io -> JSON3.write(io, doc), path, "w")
            same, tally, tiers, (pn, _), _ = _act_agree(path)
            @test same
            @test get(tally, :array_contraction_codegen, 0) == 1
            @test !haskey(tiers, :percell_build)
            push!(nodes, _act_emitted(pn.f!))
        end
        @test allequal(nodes)
    end

    @testset "a gather of bare loop counters is resolved per table entry" begin
        # At a table entry every loop counter has one value, so a gather whose
        # subscripts are all counters reads a per-entry column built once:
        # `mem[i, j]` (a const gather of an output and a contracted counter)
        # and `y[j]` (a state gather that is out of `y`'s range, the zero
        # ghost, at the longest parent's last member). Bit-identical to the
        # interpreter; the gathers do not resolve subscripts per term.
        # `C[j]` past its end is the run's error under both compilers.
        sizes = [1, 3, 2, 0, 4]
        n, mx, nf = length(sizes), maximum(sizes), sum(sizes)
        members = [
            vcat(
                collect(sum(sizes[1:(i - 1)]; init = 0) .+ (1:sizes[i])),
                zeros(Int, mx - sizes[i])
            ) for i in 1:n
        ]
        idx(v, a...) = Dict("op" => "index", "args" => Any[v, a...])
        op(o, a...) = Dict("op" => o, "args" => Any[a...])
        cst(v) = Dict("op" => "const", "args" => Any[], "value" => v)
        dlhs(v, i, set) = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[i],
            "ranges" => Dict(i => Dict("from" => set)),
            "expr" => Dict("op" => "D", "args" => Any[idx(v, i)], "wrt" => "t")
        )
        decay(v, i, set) = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[i],
            "ranges" => Dict(i => Dict("from" => set)), "expr" => op("*", -0.1, idx(v, i))
        )
        mk(term) = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "act_entry"),
            "index_sets" => Dict(
                "parents" => Dict("kind" => "interval", "size" => n),
                "maxm" => Dict("kind" => "interval", "size" => mx),
                "short" => Dict("kind" => "interval", "size" => mx - 1),
                "flat" => Dict("kind" => "interval", "size" => nf),
                "mop" => Dict(
                    "kind" => "ragged", "of" => Any["parents"],
                    "offsets" => "cnt", "values" => "mem"
                )
            ),
            "models" => Dict(
                "M" => Dict{String, Any}(
                    "variables" => Dict(
                        "cnt" => Dict("type" => "unknown", "shape" => Any["parents"]),
                        "mem" => Dict("type" => "unknown", "shape" => Any["parents", "maxm"]),
                        "C" => Dict("type" => "unknown", "shape" => Any["short"]),
                        "x" => Dict("type" => "unknown", "shape" => Any["flat"]),
                        "y" => Dict("type" => "unknown", "shape" => Any["short"]),
                        "tot" => Dict("type" => "unknown", "shape" => Any["parents"])
                    ),
                    "equations" => Any[
                        Dict("lhs" => "cnt", "rhs" => cst(sizes)),
                        Dict("lhs" => "mem", "rhs" => cst(members)),
                        Dict("lhs" => "C", "rhs" => cst([1.5 + 0.25k for k in 1:(mx - 1)])),
                        Dict("lhs" => dlhs("x", "k", "flat"), "rhs" => decay("x", "k", "flat")),
                        Dict("lhs" => dlhs("y", "k", "short"), "rhs" => decay("y", "k", "short")),
                        Dict(
                            "lhs" => dlhs("tot", "i", "parents"),
                            "rhs" => Dict(
                                "op" => "faq", "args" => Any[], "semiring" => "sum_product",
                                "output_idx" => Any["i"],
                                "ranges" => Dict(
                                    "i" => Dict("from" => "parents"),
                                    "j" => Dict("from" => "mop", "of" => Any["i"])
                                ),
                                "expr" => term
                            )
                        ),
                    ]
                )
            )
        )
        good = op(
            "+", op("*", idx("x", idx("mem", "i", "j")), op("+", "j", 0.5)),
            op("*", idx("y", "j"), op("+", idx("mem", "i", "j"), 0.25))
        )
        path = joinpath(mktempdir(), "act_entry.esm")
        open(io -> JSON3.write(io, mk(good)), path, "w")
        same, tally, tiers, (pn, u), _ = _act_agree(path)
        @test same
        @test get(tally, :array_contraction_codegen, 0) == 1
        @test !haskey(tiers, :percell_build)
        RGF = _ACT.RuntimeGeneratedFunctions
        src = Ref("")
        seen = IdDict{Any, Nothing}()
        walk(x) = begin
            T = typeof(x)
            (isbitstype(T) || x isa AbstractString || x isa Symbol || x isa Module) && return
            if ismutable(x)
                haskey(seen, x) && return
                seen[x] = nothing
            end
            if x isa _ACT._ArrayContraction
                src[] *= string(RGF.get_expression(x.f))
            elseif x isa Array
                eltype(x) <: Number && return
                for i in eachindex(x)
                    isassigned(x, i) && walk(x[i])
                end
            elseif !(x isa AbstractDict)
                for i in 1:nfields(x)
                    isdefined(x, i) && walk(getfield(x, i))
                end
            end
        end
        walk(pn.f!)
        @test occursin("_cgent", src[])
        @test !occursin("_const_gather_sub", src[])
        bad = op("+", good, idx("C", "j"))
        path = joinpath(mktempdir(), "act_entry_oob.esm")
        open(io -> JSON3.write(io, mk(bad)), path, "w")
        for c in (:native, :interpreter)
            err = try
                pr, _ = _act_problem(path, c, harness_u0(path))
                _act_du(pr, pr.u0 .+ 0.5)
                nothing
            catch e
                e
            end
            @test err isa _ACT.TreeWalkError && err.code == "E_TREEWALK_CONSTARRAY_OOB"
        end
    end

    # A FILTER with no contracted index: each output cell is one combination,
    # 0̄ where the predicate is false (esm-schema `filter`). The array-equation
    # path puts it on the term as the same `ifelse` guard, ahead of every tier,
    # so every tier and the interpreter compute it. The conformance fixture filters an equation's own right-hand
    # side and, through a materialized observed, an identity gather.
    @testset "a pointwise filter, with no contracted index" begin
        same, _, tiers, (pn, u), _ = _act_agree(
            _act_fixture(
                "tests/conformance/faq_pointwise_filter/fixtures/pointwise_filter.esm"
            )
        )
        @test same
        @test !haskey(tiers, :percell_build)
        du = _act_du(pn, u)
        rd(v) = [du[pn.var_map["pointwise_filter.$v[$i]"]] for i in 1:5]
        @test rd("a") == [0.0, 0.0, 7.0, 9.0, 11.0]
        @test rd("b") == [10.0, 20.0, 0.0, 0.0, 0.0]
        # A state-reading `max_sum` body (0̄ = -Inf, so a filtered cell read as
        # 0.0 would show) over a live forcing buffer.
        n = 8
        idx(v, a...) = Dict("op" => "index", "args" => Any[v, a...])
        doc = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "act_pf"),
            "models" => Dict(
                "M" => Dict{String, Any}(
                    "variables" => Dict{String, Any}(
                        "u" => Dict("type" => "unknown", "shape" => Any["i"]),
                        "c" => Dict("type" => "parameter", "shape" => Any["i"])
                    ),
                    "equations" => Any[
                        Dict(
                            "lhs" => Dict(
                                "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
                                "ranges" => Dict("i" => Any[1, n]),
                                "expr" => Dict("op" => "D", "args" => Any[idx("u", "i")], "wrt" => "t")
                            ),
                            "rhs" => Dict(
                                "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
                                "ranges" => Dict("i" => Any[1, n]), "semiring" => "max_sum",
                                "expr" => Dict(
                                    "op" => "+", "args" => Any[
                                        Dict("op" => "*", "args" => Any[-0.5, idx("u", "i")]), idx("c", "i"),
                                    ]
                                ),
                                "filter" => Dict(
                                    "op" => "and", "args" => Any[
                                        Dict("op" => ">=", "args" => Any["i", 3]),
                                        Dict("op" => "<=", "args" => Any["i", n - 2]),
                                    ]
                                )
                            )
                        ),
                    ]
                )
            )
        )
        function pf_du(c)
            f!, u0, p, _, vm = _ACT.Internal.build(
                doc; compiler = c,
                initial_conditions = Dict("M.u[$i]" => 0.1i + 0.3 for i in 1:n),
                param_arrays = Dict("M.c" => collect(1.0:n))
            )
            d = similar(u0); f!(d, u0, p, 0.0)
            [d[vm["M.u[$i]"]] for i in 1:n]
        end
        dn, di = pf_du(:native), pf_du(:interpreter)
        @test all(isequal.(dn, di))
        @test di == [i in 3:(n - 2) ? -0.5 * (0.1i + 0.3) + i : -Inf for i in 1:n]
    end

    # A ragged contraction READ IN EXPRESSION POSITION (issue #534): the MPAS
    # divergence `D(u) = -div(F)` lowers to `-(faq)` over a ragged
    # `edges_of_cell` range, which the pointwise lift reads as
    # `-(index(faq, i))`. With `i` a loop counter of the nest, each cell folds
    # its own row through a run-time bound (`_NK_RAGGED_LOOP`), seeded from 0̄
    # like the per-cell expansion; the code is the same at every mesh
    # size, and no cell reaches the per-cell build.
    @testset "a gather of a ragged contraction, MPAS-shaped" begin
        idx(v, a...) = Dict("op" => "index", "args" => Any[v, a...])
        op(o, a...) = Dict("op" => o, "args" => Any[a...])
        cst(v) = Dict("op" => "const", "args" => Any[], "value" => v)
        ragged(expr, reduce = "+") = Dict{String, Any}(
            "op" => "faq", "args" => Any[],
            "output_idx" => Any["i"], "reduce" => reduce,
            "ranges" => Dict(
                "i" => Dict("from" => "cells"),
                "k" => Dict("from" => "edges_of_cell", "of" => Any["i"])
            ),
            "expr" => expr
        )
        # Rows of 5..7 edges like an MPAS mesh, one empty row, the edge ids a
        # permutation-like scatter so neighbouring cells read distant edges.
        function mesh_doc(n; shifted = false)
            lens = [i == 2 ? 0 : 5 + mod(i, 3) for i in 1:n]
            mx, ne = 7, 3n
            eoc = [[k <= lens[i] ? 1 + mod(7i + 13k, ne) : 0 for k in 1:mx] for i in 1:n]
            sgn = [
                [k <= lens[i] ? (isodd(i + k) ? 1.0 : -1.0) : 0.0 for k in 1:mx]
                    for i in 1:n
            ]
            term = op(
                "/", op("*", idx("sgn", "i", "k"), idx("F", idx("eoc", "i", "k"))),
                op("+", 1.0, op("*", 0.1, "i"))
            )
            Dict{String, Any}(
                "esm" => "2.0.0", "metadata" => Dict("name" => "act_mpas"),
                "index_sets" => Dict(
                    "cells" => Dict("kind" => "interval", "size" => n),
                    "edges" => Dict("kind" => "interval", "size" => ne),
                    "maxe" => Dict("kind" => "interval", "size" => mx),
                    "edges_of_cell" => Dict(
                        "kind" => "ragged", "of" => Any["cells"],
                        "offsets" => "nE", "values" => "eoc"
                    )
                ),
                "models" => Dict(
                    "M" => Dict{String, Any}(
                        "variables" => Dict(
                            "nE" => Dict("type" => "unknown", "shape" => Any["cells"]),
                            "eoc" => Dict("type" => "unknown", "shape" => Any["cells", "maxe"]),
                            "sgn" => Dict("type" => "unknown", "shape" => Any["cells", "maxe"]),
                            "F" => Dict("type" => "unknown", "shape" => Any["edges"]),
                            "u" => Dict("type" => "unknown", "shape" => Any["cells"]),
                            "v" => Dict("type" => "unknown", "shape" => Any["cells"])
                        ),
                        "equations" => Any[
                            Dict("lhs" => "nE", "rhs" => cst(lens)),
                            Dict("lhs" => "eoc", "rhs" => cst(eoc)),
                            Dict("lhs" => "sgn", "rhs" => cst(sgn)),
                            Dict("lhs" => op("D", "F"), "rhs" => op("*", -0.1, "F")),
                            # The divergence, negated outside the sum.
                            Dict("lhs" => op("D", "u"), "rhs" => op("-", ragged(term))),
                            # A max over the row, scaled and combined outside it.
                            shifted ?
                                # The row's gather inside another ragged fold's term:
                                # that fold's entries are the table's, and the inner
                                # row keeps its per-call bounds.
                                Dict(
                                    "lhs" => op("D", "v"),
                                    "rhs" => Dict(
                                        "op" => "faq", "args" => Any[],
                                        "output_idx" => Any["i"],
                                        "ranges" => Dict(
                                            "i" => Dict("from" => "cells"),
                                            "m" => Dict("from" => "edges_of_cell", "of" => Any["i"])
                                        ),
                                        "expr" => op(
                                            "*", idx("sgn", "i", "m"),
                                            idx(ragged(term), "i")
                                        )
                                    )
                                ) :
                                Dict(
                                    "lhs" => op("D", "v"),
                                    "rhs" => op(
                                        "+", op("*", 0.3, ragged(term, "max")),
                                        op("*", -0.2, "v")
                                    )
                                ),
                        ]
                    )
                )
            )
        end
        function rgens(f)
            out = Any[]
            seen = IdDict{Any, Nothing}()
            walk(x) = begin
                T = typeof(x)
                (isbitstype(T) || x isa AbstractString || x isa Symbol || x isa Module) &&
                    return
                if ismutable(x)
                    haskey(seen, x) && return
                    seen[x] = nothing
                end
                if x isa _ACT._ArrayContraction
                    push!(out, x)
                elseif x isa Array
                    eltype(x) <: Number && return
                    for i in eachindex(x)
                        isassigned(x, i) && walk(x[i])
                    end
                elseif !(x isa AbstractDict)
                    for i in 1:nfields(x)
                        isdefined(x, i) && walk(getfield(x, i))
                    end
                end
            end
            walk(f)
            return out
        end
        nodes = Int[]
        for n in (9, 23)
            path = joinpath(mktempdir(), "act_mpas.esm")
            open(io -> JSON3.write(io, mesh_doc(n)), path, "w")
            same, tally, tiers, (pn, u), (pi_, ui) = _act_agree(path)
            @test same
            @test get(tally, :array_contraction_codegen, 0) == 2
            @test !haskey(tiers, :percell_build)
            push!(nodes, _act_emitted(pn.f!))
            if VERSION >= v"1.12"
                @test _act_steady_alloc(pn, u) == 0
            end
            # The empty row is 0̄: `-(0.0)` for the sum, and the scaled -Inf
            # of `max` plus the decay for the other.
            du = _act_du(pn, u)
            @test du[pn.var_map["M.u[2]"]] === -0.0
            @test du[pn.var_map["M.v[2]"]] == -Inf
            # Signed zeros: at F = 0 every term is ±0.0, and both compilers
            # fold them from the 0̄ seed (esm-spec §4.3.1).
            z = copy(u); zi = copy(ui)
            for (k, j) in pi_.var_map
                startswith(k, "M.F[") && (z[pn.var_map[k]] = 0.0; zi[j] = 0.0)
            end
            dz, dzi = _act_du(pn, z), _act_du(pi_, zi)
            @test all(dz[pn.var_map[k]] === dzi[j] for (k, j) in pi_.var_map)
            # The rows are laid out as entries at build: the call reads each
            # gather of the row from a per-entry column.
            src = join(
                (
                    string(_ACT.RuntimeGeneratedFunctions.get_expression(g.f))
                        for g in rgens(pn.f!)
                ), "\n"
            )
            @test occursin("_cgrent", src)
            @test !occursin("_const_gather_sub", src)
            # Each contraction's cell chunks reproduce its serial pass.
            for g in rgens(pn.f!)
                ds = fill(NaN, length(u)); g.f(ds, u, pn.p, 0.3, g.tabs, 1, 1)
                dc = fill(NaN, length(u))
                for c in 1:3
                    g.f(dc, u, pn.p, 0.3, g.tabs, c, 3)
                end
                @test all(ds .=== dc)
            end
            seed = Float64[0.2 + 0.01 * cos(i) for i in eachindex(u)]
            seedi = similar(seed)
            for (k, j) in pi_.var_map
                seedi[j] = seed[pn.var_map[k]]
            end
            gn = _act_derivative(s -> _act_du(pn, u .+ s .* seed), 0.0)
            gi = _act_derivative(s -> _act_du(pi_, ui .+ s .* seedi), 0.0)
            @test all(gn[pn.var_map[k]] == gi[j] for (k, j) in pi_.var_map)
        end
        @test allequal(nodes)
        path = joinpath(mktempdir(), "act_mpas_shift.esm")
        open(io -> JSON3.write(io, mesh_doc(9; shifted = true)), path, "w")
        same, tally, tiers, (pn, u), _ = _act_agree(path)
        @test same
        @test get(tally, :array_contraction_codegen, 0) == 2
        @test !haskey(tiers, :percell_build)
    end

    # A ragged range whose parent is itself contracted (esm-spec §4.3.1 "Ragged
    # ranges"): `tot[d] = Σ_a Σ_{j ∈ mop(a)} x[mem[a, j]] · w[d]`, `a` outer to
    # `j` although `a` sorts first, each row's members ascending. No filter.
    @testset "a ragged range whose parent is contracted folds the parent outer" begin
        sizes = [2, 0, 3, 1]
        mem = [[4, 1, 0], [0, 0, 0], [2, 5, 3], [3, 0, 0]]
        w = [1.0, -0.5]
        idx(a...) = Dict("op" => "index", "args" => Any[a...])
        cst(v) = Dict("op" => "const", "args" => Any[], "value" => v)
        dlhs(v, i, set) = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[i],
            "ranges" => Dict(i => Dict("from" => set)),
            "expr" => Dict("op" => "D", "args" => Any[idx(v, i)], "wrt" => "t")
        )
        doc = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "act_ragged_contracted_parent"),
            "index_sets" => Dict(
                "parents" => Dict("kind" => "interval", "size" => 4),
                "maxm" => Dict("kind" => "interval", "size" => 3),
                "flat" => Dict("kind" => "interval", "size" => 5),
                "dd" => Dict("kind" => "interval", "size" => 2),
                "mop" => Dict(
                    "kind" => "ragged", "of" => Any["parents"],
                    "offsets" => "cnt", "values" => "mem"
                )
            ),
            "models" => Dict(
                "M" => Dict{String, Any}(
                    "variables" => Dict(
                        "cnt" => Dict("type" => "unknown", "shape" => Any["parents"]),
                        "mem" => Dict("type" => "unknown", "shape" => Any["parents", "maxm"]),
                        "w" => Dict("type" => "unknown", "shape" => Any["dd"]),
                        "x" => Dict("type" => "unknown", "shape" => Any["flat"]),
                        "tot" => Dict("type" => "unknown", "shape" => Any["dd"])
                    ),
                    "equations" => Any[
                        Dict("lhs" => "cnt", "rhs" => cst(sizes)),
                        Dict("lhs" => "mem", "rhs" => cst(mem)),
                        Dict("lhs" => "w", "rhs" => cst(w)),
                        Dict(
                            "lhs" => dlhs("x", "k", "flat"),
                            "rhs" => Dict(
                                "op" => "faq", "args" => Any[], "output_idx" => Any["k"],
                                "ranges" => Dict("k" => Dict("from" => "flat")),
                                "expr" => Dict("op" => "*", "args" => Any[-0.1, idx("x", "k")])
                            )
                        ),
                        Dict(
                            "lhs" => dlhs("tot", "d", "dd"),
                            "rhs" => Dict(
                                "op" => "faq", "args" => Any[], "output_idx" => Any["d"],
                                "ranges" => Dict(
                                    "d" => Dict("from" => "dd"),
                                    "a" => Dict("from" => "parents"),
                                    "j" => Dict("from" => "mop", "of" => Any["a"])
                                ),
                                "expr" => Dict(
                                    "op" => "*", "args" => Any[
                                        idx("x", idx("mem", "a", "j")), idx("w", "d"),
                                    ]
                                )
                            )
                        ),
                    ]
                )
            )
        )
        path = joinpath(mktempdir(), "act_ragged_contracted_parent.esm")
        open(io -> JSON3.write(io, doc), path, "w")
        same, _, _, (pn, u), _ = _act_agree(path)
        @test same
        du = _act_du(pn, u)
        x = [u[pn.var_map["M.x[$m]"]] for m in 1:5]
        for d in 1:2
            acc = 0.0
            for a in 1:4, j in 1:sizes[a]
                acc += x[mem[a][j]] * w[d]
            end
            @test du[pn.var_map["M.tot[$d]"]] === acc
        end
    end
end
