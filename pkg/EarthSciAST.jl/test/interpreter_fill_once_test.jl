# The interpreter fills an arrayed observed over its whole range (esm-spec
# §4.3.3) from one compiled body, walked at each cell. Built per cell, a fill
# kept one compiled tree per cell, so the interpreter's memory grew with the
# cells times the size of the definition. This document is shaped like the
# two-stream radiative transfer: several arrayed observeds over a 2-D range,
# each a long expression of the state and the cell's indices, reading one
# another at shifted cells, read by the right-hand side's fills and by more
# than one observed program.
using Test
using EarthSciAST
const ESM_IFO = EarthSciAST

_ifo_idx(v, is...) = Dict{String, Any}("op" => "index", "args" => Any[v, is...])
_ifo_op(op, args...) = Dict{String, Any}("op" => op, "args" => Any[args...])
_ifo_faq(body) = Dict{String, Any}(
    "op" => "faq", "args" => Any[], "output_idx" => Any["i", "k"],
    "ranges" => Dict{String, Any}("i" => Dict("from" => "lev"), "k" => Dict("from" => "bin")),
    "expr" => body
)
# A long expression of `x` and the cell's indices: twenty terms.
_ifo_long(x) = foldl(
    (acc, j) -> _ifo_op(
        "+", acc,
        _ifo_op("/", _ifo_op("*", x, _ifo_op("+", "i", j)), _ifo_op("+", "k", _ifo_op("*", 0.5, j)))
    ),
    1:20; init = 0.0
)

function _ifo_doc(n::Int)
    vars = Dict{String, Any}(
        "x" => Dict{String, Any}("type" => "unknown", "default" => 1.0),
        "a1" => Dict{String, Any}("type" => "unknown", "shape" => Any["lev", "bin"]),
        "a2" => Dict{String, Any}("type" => "unknown", "shape" => Any["lev", "bin"]),
        "a3" => Dict{String, Any}("type" => "unknown", "shape" => Any["lev", "bin"]),
        "b" => Dict{String, Any}("type" => "unknown", "shape" => Any["lev", "bin"]),
    )
    a2 = _ifo_op(
        "ifelse", _ifo_op("<", "i", n),
        _ifo_op("-", _ifo_idx("a1", _ifo_op("+", "i", 1), "k"), _ifo_idx("a1", "i", "k")),
        _ifo_op("*", _ifo_long("x"), _ifo_idx("a1", "i", "k"))
    )
    a3 = _ifo_op(
        "+", _ifo_idx("a2", _ifo_op("-", n + 1, "i"), "k"),
        _ifo_op("exp", _ifo_op("-", _ifo_op("/", _ifo_idx("a1", "i", "k"), 1000.0)))
    )
    b = _ifo_op("*", _ifo_idx("a3", "i", "k"), _ifo_long(_ifo_idx("a2", "i", "k")))
    eqs = Any[
        Dict{String, Any}("lhs" => "a1", "rhs" => _ifo_faq(_ifo_long("x"))),
        Dict{String, Any}("lhs" => "a2", "rhs" => _ifo_faq(a2)),
        Dict{String, Any}("lhs" => "a3", "rhs" => _ifo_faq(a3)),
        Dict{String, Any}("lhs" => "b", "rhs" => _ifo_faq(b)),
        Dict{String, Any}(
            "lhs" => _ifo_op("D", "x") |> d -> (d["wrt"] = "t"; d),
            "rhs" => _ifo_op("+", _ifo_op("-", "x"), _ifo_op("*", 1.0e-6, _ifo_idx("b", 1, 1)))
        ),
    ]
    return Dict{String, Any}(
        "esm" => "2.4.0",
        "metadata" => Dict{String, Any}("name" => "interpreter_fill_once", "authors" => Any["EarthSciML Authors and Contributors"]),
        "index_sets" => Dict{String, Any}(
            "lev" => Dict{String, Any}("kind" => "interval", "size" => n),
            "bin" => Dict{String, Any}("kind" => "interval", "size" => 3)
        ),
        "models" => Dict{String, Any}("M" => Dict{String, Any}("variables" => vars, "equations" => eqs))
    )
end

_ifo_count(c, k) = get(c, k, 0)

# The build at `n` levels: its counts, the size it keeps, and each observed
# program's counts.
function _ifo_build(n::Int)
    doc = _ifo_doc(n)
    b = ESM_IFO.Internal.build(doc; compiler = :interpreter)
    du = similar(b.u0)
    b.f!(du, b.u0, b.p, 0.0)
    prob = ESM_IFO.esm_problem(doc, (0.0, 1.0); compiler = :interpreter)
    progs = Dict{String, Any}()
    vals = Dict{String, Any}()
    for name in ("b", "a3")
        v, c = ESM_IFO.Internal.counting(
            () -> ESM_IFO.observed_field(prob, "M." * name; u = prob.u0, t = 0.0)
        )
        progs[name] = c
        vals[name] = v
    end
    return (tally = b.report.tally, kept = Base.summarysize(b), mat = b.report.stats.n_mat_array_obs, progs, vals, prob)
end

@testset "the interpreter compiles each fill once" begin
    n = 8
    small = _ifo_build(n)
    large = _ifo_build(4n)
    cells = (4n - n) * 3
    @testset "right-hand side" begin
        for r in (small, large)
            # The right-hand side fills the four observeds, each compiled once.
            @test r.mat == 4
            @test _ifo_count(r.tally, :fill_once) == 4
            @test _ifo_count(r.tally, :percell_disabled) == 0
        end
        # What the build keeps grows by the buffers and one small node per
        # filled cell: at most 1 KiB per cell for the four observeds together
        # (about 800 bytes measured, against about 55 KB when each cell kept
        # its own tree).
        @test large.kept - small.kept <= 1024 * cells
    end
    @testset "observed programs" begin
        for name in ("b", "a3")
            cs, cl = small.progs[name], large.progs[name]
            @test _ifo_count(cs, :fill_once) >= 1
            @test _ifo_count(cs, :fill_percell) == 0
            @test _ifo_count(cl, :fill_percell) == 0
            @test _ifo_count(cl, :compile_calls) == _ifo_count(cs, :compile_calls)
        end
    end
    @testset "values" begin
        # The native compiler's values, to rounding.
        for name in ("b", "a3")
            prob = ESM_IFO.esm_problem(_ifo_doc(n), (0.0, 1.0); compiler = :native)
            ref = ESM_IFO.observed_field(prob, "M." * name; u = prob.u0, t = 0.0)
            @test size(small.vals[name]) == size(ref)
            @test isapprox(small.vals[name], ref; rtol = 1.0e-13)
        end
    end
end

# A scalar observed inlines as one shared node at its two reads in the next
# observed. The nodes grow linearly while the paths to the seed double.
function _ifo_chain(depth; lookup_subscript, rounded = false)
    vars = Dict{String, Any}(
        "x" => Dict{String, Any}("type" => "unknown", "default" => 1.0),
        "a" => Dict{String, Any}("type" => "unknown", "shape" => Any["lev", "bin"])
    )
    table = Dict("op" => "const", "args" => Any[], "value" => [1.25, 2.0, 5.0, 7.0])
    seed = lookup_subscript ? "x" : _ifo_idx(table, "x")
    eqs = Any[]
    for j in 1:depth
        vars["s$j"] = Dict{String, Any}("type" => "unknown")
        read = j == 1 ? seed : "s$(j - 1)"
        doubled = _ifo_op("+", read, read)
        rhs = lookup_subscript ? _ifo_op("min", 4, doubled) : _ifo_op("*", 0.5, doubled)
        push!(eqs, Dict{String, Any}("lhs" => "s$j", "rhs" => rhs))
    end
    subscript = "s$depth"
    # The rounding the lowering of a strided element read writes.
    rounded && (subscript = _ifo_op("floor", _ifo_op("/", _ifo_op("+", _ifo_op("*", 2, subscript), 1), 2)))
    value = lookup_subscript ? _ifo_idx(table, subscript) : subscript
    push!(
        eqs, Dict{String, Any}("lhs" => "a", "rhs" => _ifo_faq(_ifo_op("*", value, _ifo_op("+", "i", "k")))),
        Dict{String, Any}(
            "lhs" => _ifo_op("D", "x") |> d -> (d["wrt"] = "t"; d),
            "rhs" => _ifo_idx("a", 1, 1)
        )
    )
    doc = _ifo_doc(4)
    doc["models"]["M"] = Dict{String, Any}("variables" => vars, "equations" => eqs)
    return doc
end

_ifo_build_bytes(doc) = @allocated ESM_IFO.Internal.build(doc; compiler = :interpreter)

@testset "a fill's shared sub-expressions are compiled once" begin
    @testset "$case" for (case, lookup_subscript, rounded, expected) in (
            ("scalar body", false, false, 2.5), ("lookup subscript", true, false, 14.0),
            ("rounded lookup subscript", true, true, 14.0),
        )
        sizes = map((8, 16)) do depth
            doc = _ifo_chain(depth; lookup_subscript, rounded)
            b = ESM_IFO.Internal.build(doc; compiler = :interpreter)
            @test _ifo_count(b.report.tally, :fill_once) == 1
            du = similar(b.u0)
            b.f!(du, b.u0, b.p, 0.0)
            @test du == [expected]
            return (kept = Base.summarysize(b), allocated = _ifo_build_bytes(doc))
        end
        small, large = sizes
        @test large.kept <= 3 * small.kept
        # The body case resolves a lookup at the seed, so without the resolver
        # memo it rebuilds the ancestors on each path even with a compiler memo.
        # The subscript case allocates per path during normalization without
        # the subscript memo, even though the normalized nodes are unchanged.
        @test large.allocated <= 3 * small.allocated
    end
    @testset "the checks of a subscript visit a shared node once" begin
        chain(depth) = foldl(1:depth; init = ESM_IFO.VarExpr("i")) do s, _
            ESM_IFO.OpExpr("min", ESM_IFO.ASTExpr[ESM_IFO.IntExpr(4), ESM_IFO.OpExpr("+", ESM_IFO.ASTExpr[s, s])])
        end
        depth = 20
        shared = chain(depth)
        # A vector keeps every name the check meets, so its length counts the
        # visits of the seed: its two reads in the innermost sum.
        met = String[]
        @test ESM_IFO._exact_int_value(shared, met)
        @test met == ["i", "i"]
        build = ESM_IFO._new_build_ctx(ESM_IFO._compiler_plan(:interpreter), nothing)
        build.state.calls = ESM_IFO._CallTable(
            Dict(
                "add" => Dict("params" => ["x", "y"], "body" => _ifo_op("+", "x", "y"))
            )
        )
        ESM_IFO._with_build_ctx(build) do
            calls = foldl(1:depth; init = ESM_IFO.VarExpr("i")) do s, _
                ESM_IFO.OpExpr(
                    "apply_operator", ESM_IFO.ASTExpr[]; name = "add",
                    bindings = Dict{String, ESM_IFO.ASTExpr}("x" => s, "y" => s)
                )
            end
            empty!(met)
            @test ESM_IFO._exact_int_value(calls, met)
            @test met == ["i", "i"]
        end
        visits = Ref(0)
        @test !ESM_IFO._args_any(_ -> (visits[] += 1; false), shared)
        # The seed twice, the literal and the two operations of each link.
        @test visits[] == 3 * depth + 2
        # This check allocates at every node it visits.
        runtime_bytes(e, names) = @allocated ESM_IFO._subscript_is_runtime(e, names)
        bound = Set(["i"])
        runtime_bytes(shared, bound)
        @test !ESM_IFO._subscript_is_runtime(shared, bound)
        @test ESM_IFO._subscript_is_runtime(shared, Set(["j"]))
        @test runtime_bytes(shared, bound) <= 4 * runtime_bytes(chain(10), bound)
        reductions(n) = foldl(1:n; init = ESM_IFO.VarExpr("i")) do s, _
            ESM_IFO.OpExpr("faq", ESM_IFO.ASTExpr[]; reduce = "+", expr_body = s, filter = s)
        end
        @test !ESM_IFO._subscript_is_runtime(reductions(depth), bound)
        @test runtime_bytes(reductions(depth), bound) <= 4 * runtime_bytes(reductions(10), bound)
        # Every path is still searched for a name that is there.
        @test ESM_IFO._ast_reads(shared, "i")
        inexact = ESM_IFO.OpExpr("+", ESM_IFO.ASTExpr[shared, ESM_IFO.OpExpr("/", ESM_IFO.ASTExpr[shared, ESM_IFO.IntExpr(2)])])
        @test !ESM_IFO._exact_int_value(inexact, nothing)
    end
end
