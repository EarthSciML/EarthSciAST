# The operands of an elementwise array definition `a = 2 * X` (esm-spec §4.3.4):
# a named axis is read by its index set; one without a name (a literal, an
# aggregation over an inline interval, a shape operator, a state its derivative
# sizes) by position, where one element repeats; a scalar repeats everywhere.
# What does not fit is refused.
using Test
using EarthSciAST

include("testutils.jl")

const _EOA_IS = Dict("k" => Dict("from" => "nodes"), "j" => Dict("from" => "lev"))

# `D(u) = a` over `shape`, with `a = 2 * operand`, or `a = def`.
function _eoa_doc(operand, shape; vars = Dict(), eqs = [], operators = nothing, def = jop("*", 2, operand))
    ids = length(shape) == 1 ? ["k"] : ["k", "j"]
    ranges = Dict(i => Dict("from" => s) for (i, s) in zip(ids, shape))
    all_vars = merge(
        Dict{String, Any}(
            "u" => Dict("type" => "unknown", "shape" => shape, "default" => 1.0),
            "a" => Dict("type" => "unknown", "shape" => shape),
            "q" => Dict("type" => "parameter", "shape" => ["nodes"], "default" => [1.0, 2.0, 3.0, 4.0]),
            "s" => Dict(
                "type" => "parameter", "shape" => ["nodes", "lev"], "default" => [[10.0 * i + j for j in 1:3] for i in 1:4]
            ),
        ), vars
    )
    all_eqs = Any[
        eqs...,
        Dict("lhs" => "a", "rhs" => def),
        Dict("lhs" => jfaq(jD(jidx("u", ids...)), ids, ranges), "rhs" => jfaq(jidx("a", ids...), ids, ranges)),
    ]
    sets = Dict("nodes" => Dict("kind" => "interval", "size" => 4), "lev" => Dict("kind" => "interval", "size" => 3))
    doc = jdoc(all_vars, all_eqs; index_sets = sets)
    operators === nothing || (doc["models"]["M"]["operators"] = operators)
    return doc
end

function _eoa_du(doc, compiler)
    b = EarthSciAST.Internal.build(doc; compiler)
    du = similar(b.u0)
    b.f!(du, b.u0, b.p, 0.0)
    at(i...) = du[b.var_map["M.u[$(join(i, ","))]"]]
    return haskey(b.var_map, "M.u[1]") ? [at(k) for k in 1:4] : [at(k, j) for k in 1:4, j in 1:3]
end

_eoa_lit(v) = Dict("op" => "const", "args" => Any[], "value" => v)
_eoa_call(name, b...) = Dict("op" => "apply_operator", "args" => Any[], "name" => name, "bindings" => Dict(b...))

@testset "operands of an elementwise array definition ($compiler)" for compiler in (:interpreter, :native)
    du(operand, shape; kw...) = _eoa_du(_eoa_doc(operand, shape; kw...), compiler)
    N, NL = ["nodes"], ["nodes", "lev"]
    col = [2.0, 4.0, 6.0, 8.0]
    @testset "a literal, by position" begin
        @test du(_eoa_lit([1.0, 2.0, 3.0, 4.0]), N) == col
        @test du(_eoa_lit([7.0]), N) == fill(14.0, 4)
        @test du(_eoa_lit([[7.0]]), NL) == fill(14.0, 4, 3)
        @test du(_eoa_lit([1.0, 2.0, 3.0, 4.0]), NL) == repeat(col, 1, 3)
        @test du(_eoa_lit([[1.0], [2.0], [3.0], [4.0]]), NL) == repeat(col, 1, 3)
        @test du(_eoa_lit([[1.0, 2.0, 3.0]]), NL) == repeat([2.0 4.0 6.0], 4, 1)
        tbl = Dict("tbl" => Dict("params" => [], "body" => _eoa_lit([1.0, 2.0, 3.0, 4.0])))
        @test du(_eoa_call("tbl"), NL; operators = tbl) == repeat(col, 1, 3)
        scaled = Dict("scaled" => Dict("params" => ["factor"], "body" => jop("*", "factor", _eoa_lit([1, 2, 3, 4]))))
        @test du(_eoa_call("scaled", "factor" => 3), NL; operators = scaled) == repeat(3 .* col, 1, 3)
    end
    @testset "other axes without a name" begin
        u = Dict("w" => Dict("type" => "unknown"))
        inline = [Dict("lhs" => "w", "rhs" => jfaq(jidx("q", "p"), ["p"], Dict("p" => [1, 4])))]
        @test du("w", N; vars = u, eqs = inline) == col
        @test du("w", NL; vars = u, eqs = inline) == repeat(col, 1, 3)
        # An axis over a range has one element per value of the range, numbered
        # from 1 (esm-spec §4.3.1).
        for (range, values) in ([1, 2, 7] => 1:2:7, [5, 8] => 5:8, [7, -2, 1] => 7:-2:1)
            over = jfaq(jop("*", 10.0, "p"), ["p"], Dict("p" => range))
            @test du(over, N) == 20.0 .* values
            @test du("w", NL; vars = u, eqs = [Dict("lhs" => "w", "rhs" => over)]) == repeat(20.0 .* values, 1, 3)
        end
        # One element repeats, with the range's own value.
        boxes = [jfaq(jop("*", 10.0, "j"), ["k", "j"], Dict("k" => _EOA_IS["k"], "j" => [n, n])) for n in 1:3]
        @test du(jop("+", boxes...), NL) == fill(120.0, 4, 3)
        transposed = Dict("op" => "transpose", "args" => Any["s"], "perm" => [1, 0])
        @test du(Dict("op" => "transpose", "args" => Any[transposed]), NL) == [2 * (10.0 * i + j) for i in 1:4, j in 1:3]
        state = Dict("w" => Dict("type" => "unknown", "default" => 1.5))
        ranges = Dict("i" => [1, 4])
        rate = [Dict("lhs" => jfaq(jD(jidx("w", "i")), ["i"], ranges), "rhs" => jfaq(jop("*", 0.0, jidx("q", "i")), ["i"], ranges))]
        @test du("w", N; vars = state, eqs = rate) == fill(3.0, 4)
    end
    @testset "offset state positions" begin
        ranges = Dict("i" => [5, 8])
        rate = Dict(
            "lhs" => jfaq(jD(jidx("w", "i")), ["i"], ranges),
            "rhs" => jfaq(jop("*", 0.0, "i"), ["i"], ranges)
        )
        state = Dict("w" => Dict("type" => "unknown", "default" => 1.0))
        b = EarthSciAST.Internal.build(_eoa_doc("w", N; vars = state, eqs = [rate]); compiler)
        for i in 5:8
            b.u0[b.var_map["M.w[$i]"]] = i
        end
        out = similar(b.u0)
        b.f!(out, b.u0, b.p, 0.0)
        @test [out[b.var_map["M.u[$k]"]] for k in 1:4] == 2 .* (5:8)
    end
    @testset "initial conditions use the same operand positions" begin
        ic = Dict("lhs" => jop("ic", "u"), "rhs" => "a")
        over = jfaq("p", ["p"], Dict("p" => [1, 4]))
        lev = jfaq("j", ["j"], Dict("j" => _EOA_IS["j"]))
        operand = jop("+", _eoa_lit([7.0]), over, lev)
        b = EarthSciAST.Internal.build(_eoa_doc(operand, NL; eqs = [ic]); compiler)
        @test [b.u0[b.var_map["M.u[$i,$j]"]] for i in 1:4, j in 1:3] ==
            [2 * (7 + i + j) for i in 1:4, j in 1:3]
    end
    @testset "named axes" begin
        @test du("q", NL) == repeat(col, 1, 3)
        @test du(jfaq(jidx("s", "k", "j"), ["j", "k"], _EOA_IS), NL) == [2 * (10.0 * i + j) for i in 1:4, j in 1:3]
        m = Dict("m" => Dict("type" => "parameter", "shape" => ["nodes", "nodes"], "default" => [[10.0 * i + j for j in 1:4] for i in 1:4]))
        eq = Dict("lhs" => "b", "rhs" => jop("+", 1, "m"))
        b = Dict("b" => Dict("type" => "unknown", "shape" => ["nodes", "nodes"]))
        @test du(jidx("b", 3, 2), N; vars = merge(m, b), eqs = [eq]) == fill(66.0, 4)
    end
    @testset "a scalar" begin
        total = jfaq(jidx("q", "k"), [], Dict("k" => Dict("from" => "nodes")))
        @test du(total, N) == fill(20.0, 4)
        @test du(jidx("q", 3), NL) == fill(6.0, 4, 3)
        sq = Dict("sq" => Dict("params" => ["x"], "body" => jop("*", "x", "x")))
        @test du(_eoa_call("sq", "x" => 3.0), N; operators = sq) == fill(18.0, 4)
        # As the whole definition, too.
        whole(def, shape; kw...) = du(nothing, shape; def, kw...)
        @test whole(total, NL) == fill(10.0, 4, 3)
        @test whole(jidx("q", 3), NL) == fill(3.0, 4, 3)
        @test whole(_eoa_call("sq", "x" => 3.0), N; operators = sq) == fill(9.0, 4)
    end
    @testset "`1.0 * q[2]` and `2.0 * q[2]` both fill the declared shape" begin
        for factor in (1.0, 2.0), shape in (N, NL)
            sz = shape == N ? (4,) : (4, 3)
            @test du(nothing, shape; def = jop("*", factor, jidx("q", 2))) == fill(2.0 * factor, sz)
        end
    end
    @testset "every scalar operator may be at the top" begin
        x = [1.5, 2.0, 2.5, 3.0]
        for (def, f) in (
                (jop("acosh", "x"), acosh), (jop("asinh", "x"), asinh), (jop("atan2", "x", 2.0), v -> atan(v, 2.0)),
                (jop(">", "x", 2.0), v -> Float64(v > 2)), (jop("not", jop(">", "x", 2.0)), v -> Float64(v <= 2)),
                (jop("and", jop(">", "x", 1.7), jop("<", "x", 2.7)), v -> Float64(1.7 < v < 2.7)),
            )
            v = Dict("x" => Dict("type" => "parameter", "shape" => N, "default" => x))
            @test du(nothing, N; vars = v, def) ≈ f.(x)
        end
    end
    @testset "a scalar definition a start value reads" begin
        total = jfaq(jidx("q", "k"), [], Dict("k" => Dict("from" => "nodes")))
        for (def, value) in ((total, 10.0), (jidx("q", 3), 3.0))
            start = Dict("lhs" => Dict("op" => "ic", "args" => Any["u"]), "rhs" => "a")
            b = EarthSciAST.Internal.build(_eoa_doc(nothing, NL; def, eqs = [start]); compiler)
            @test all(==(value), b.u0)
        end
    end
    @testset "an alias of a scalar definition is stored (scalar_rhs_broadcast)" begin
        # `chain = literal`, `literal = 1.5`: a definition too, which the build
        # neither drops nor takes for data.
        v = Dict(n => Dict("type" => "unknown", "shape" => ["nodes"]) for n in ("literal", "chain"))
        eqs = [Dict("lhs" => "chain", "rhs" => "literal"), Dict("lhs" => "literal", "rhs" => 1.5)]
        @test du("chain", N; vars = v, eqs = eqs) == fill(3.0, 4)
        path = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "conformance", "shaped_observed_scalar_broadcast", "fixtures",
            "scalar_rhs_broadcast.esm"
        )
        @test EarthSciAST.Internal.build(path; compiler) !== nothing
    end
    @testset "a nested operator broadcasts its inline array by position" begin
        profile = jop("ifelse", jop(">", "c", 0), _eoa_lit([10, 20, 30, 40]), "other")
        inner = _eoa_call("profile_or_number", "c" => "c", "other" => "other")
        operators = Dict(
            "profile_or_number" => Dict("params" => ["c", "other"], "body" => profile),
            "shifted" => Dict("params" => ["c", "other"], "body" => jop("+", inner, 1)),
        )
        shifted(c) = _eoa_call("shifted", "c" => c, "other" => 5)
        @test du(shifted(1), NL; operators) == repeat([22.0, 42.0, 62.0, 82.0], 1, 3)
        @test du(shifted(0), NL; operators) == fill(12.0, 4, 3)
        @test_throws "array_shape_mismatch" du(shifted(1), ["lev"]; operators)
    end
    @testset "what cannot be read there" begin
        for (operand, shape, code) in (
                (_eoa_lit([1.0, 2.0, 3.0]), N, "array_shape_mismatch"),
                (_eoa_lit([1.0, 2.0, 3.0, 4.0, 5.0]), N, "array_shape_mismatch"),
                (jidx("s", 2), ["lev"], "E_TREEWALK_UNSUPPORTED_SHAPE"),
                (jidx("q", "q"), N, "E_TREEWALK_UNSUPPORTED_SHAPE"),
            )
            err = try
                du(operand, shape)
                nothing
            catch e
                sprint(showerror, e)
            end
            @test err !== nothing && occursin(code, err)
        end
    end
end

# `a` over the nodes is a scalar reduction, or arithmetic on one. The native
# compiler folds it once unless a condition selects it per cell; the interpreter
# evaluates it as written.
const _EOA_NODES = Dict("i" => Dict("from" => "nodes"))

_eoa_vars() = EarthSciAST.OrderedDict(
    "u" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; shape = ["nodes"], default = 1.0),
    "a" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; shape = ["nodes"]),
)
_eoa_sets() = EarthSciAST.OrderedDict("nodes" => EarthSciAST.IndexSet("interval"; size = 4))
function _eoa_lifted(def)
    model = EarthSciAST.Model(_eoa_vars(), [EarthSciAST.Equation(VarExpr("a"), def)])
    return EarthSciAST._hoist_nested_reductions(model, _eoa_sets())[3]
end

@testset "a scalar reduction that fills an array ($compiler)" for compiler in (:interpreter, :native)
    total = jfaq(jop("*", jidx("u", "i"), jidx("q", "i")), [], _EOA_NODES)     # 10 at u = 1
    fault = jfaq(jidx("q", jop("+", "i", "n")), [], _EOA_NODES)                # outside q
    n = Dict("n" => Dict("type" => "parameter", "default" => 2.0))
    some, none = jop(">", "q", 1.5), jop(">", "q", 9.0)
    for (def, want) in (
            (total, fill(10.0, 4)),
            (jop("*", 2, total), fill(20.0, 4)),
            (jop("+", "q", total), [11.0, 12.0, 13.0, 14.0]),
            (jop("ifelse", some, total, 0.0), [0.0, 10.0, 10.0, 10.0]),
            (jop("ifelse", none, total, "q"), [1.0, 2.0, 3.0, 4.0]),
            (jop("ifelse", jop(">", total, 9.0), "q", 0.0), [1.0, 2.0, 3.0, 4.0]),
            (jop("ifelse", jop("and", some, jop(">", total, 9.0)), 1.0, 0.0), [0.0, 1.0, 1.0, 1.0]),
            (jop("ifelse", jop("or", some, jop(">", total, 11.0)), 1.0, 0.0), [0.0, 1.0, 1.0, 1.0]),
            (jop("ifelse", none, fault, 3.0), fill(3.0, 4)),
        )
        @test _eoa_du(_eoa_doc(nothing, ["nodes"]; vars = n, def), compiler) == want
    end
    @testset "logical operands change the result and stop before a fault" begin
        for op in ("and", "or")
            # The second operand decides the selected cells. The remaining
            # cells stop at the first operand, so none reach the bad index.
            second = jop(">", total, op == "and" ? 11.0 : 9.0)
            for logic in (jop(op, some, second), jop(op, some, second, jop(">", fault, 0)))
                def = jop("ifelse", logic, 1.0, 0.0)
                @test _eoa_du(_eoa_doc(nothing, ["nodes"]; vars = n, def), compiler) ==
                    fill(op == "and" ? 0.0 : 1.0, 4)
            end
            first = op == "and" ? none : jop("not", none)
            def = jop("ifelse", jop(op, first, jop(">", fault, 0)), 1.0, 0.0)
            @test _eoa_du(_eoa_doc(nothing, ["nodes"]; vars = n, def), compiler) ==
                fill(op == "and" ? 0.0 : 1.0, 4)
        end
    end
    for def in (fault, jop("*", 2, fault), jop("ifelse", some, fault, 0.0))
        @test_throws EarthSciAST.TreeWalkError _eoa_du(_eoa_doc(nothing, ["nodes"]; vars = n, def), compiler)
    end
end

@testset "the interpreter folds the reduction in every cell, as written" begin
    has_exp(node) = node.op === :exp || any(has_exp, node.children)
    total = jfaq(jop("exp", jidx("u", "i")), [], _EOA_NODES)
    for def in (total, jop("*", 2, total))
        b = EarthSciAST.Internal.build(_eoa_doc(nothing, ["nodes"]; def); compiler = :interpreter)
        fills = [entry[2] for level in b.f!.observed.levels for entry in level.scalars]
        @test count(has_exp, fills) == 4
    end
end

@testset "what is lifted from the definition of an array" begin
    op(o, args...) = OpExpr(o, ASTExpr[args...])
    total = OpExpr(
        "faq", ASTExpr[]; output_idx = Any[], ranges = Dict{String, Any}("i" => EarthSciAST.IndexSetRef("nodes")),
        expr_body = op("index", VarExpr("u"), VarExpr("i"))
    )
    cond(k) = op(">", VarExpr("u"), NumExpr(Float64(k)))
    @test length(_eoa_lifted(total)) == 1
    @test length(_eoa_lifted(op("*", NumExpr(2.0), total))) == 1
    # One node read twice is folded once.
    @test length(_eoa_lifted(op("+", total, op("*", NumExpr(2.0), total)))) == 1
    # Nothing is lifted from a lazy operand, however often its node is shared.
    for name in ("ifelse", "and", "or"), depth in (1, 20, 60)
        e = total
        for k in 1:depth
            e = op(name, cond(k), e, e)
        end
        @test isempty(_eoa_lifted(op("*", NumExpr(1.0), e)))
    end
    # The producer stored for the definition shares the nodes the definition does.
    function count_nodes!(seen, e)
        e isa OpExpr && !haskey(seen, e) || return length(seen)
        seen[e] = nothing
        foreach(a -> count_nodes!(seen, a), e.args)
        return length(seen)
    end
    stored = map((10, 20)) do depth
        e = total
        for k in 1:depth
            e = op("ifelse", cond(k), e, e)
        end
        model = EarthSciAST.Model(_eoa_vars(), [EarthSciAST.Equation(VarExpr("a"), e)])
        scope = EarthSciAST._AxisScope(model, Dict{String, ASTExpr}("a" => e); index_sets = _eoa_sets())
        @test EarthSciAST._operand_axes(scope, e) == ["nodes"]
        producer = EarthSciAST._lift_elementwise_array_def("a", e, ["nodes"], scope)
        count_nodes!(IdDict{OpExpr, Nothing}(), producer.expr_body)
    end
    # Each level adds its `ifelse`, its condition and the read of `u` there.
    @test stored[2] - stored[1] == 3 * 10
end
