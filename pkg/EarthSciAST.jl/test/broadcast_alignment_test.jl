# `broadcast` (esm-spec §4.3.4) + name-based operand alignment.
#
# Two semantics land here, both pinned against the SAME oracle: the explicit
# `faq` spelling with per-cell `index` gathers, which this binding has
# always evaluated correctly.
#
#  1. `broadcast(fn=F, args)` ≡ `{"op":F,"args":args}`. The build lowers the node
#     to its `fn` op, so the identity holds by construction; the `fn` contract
#     (missing / unknown / structural / wrong arity) is a HARD error from both
#     `validate()` and the build.
#  2. An element-wise array operand aligns with the result by index-set NAME:
#     a lower-rank operand broadcasts along the missing axes, a name-PERMUTED
#     operand transposes (it is not reinterpreted positionally), and an operand
#     naming an axis the result does not have is a hard error.
#
# Anonymous shapes (a `makearray`, or a `faq` whose output indices range over
# inline intervals) keep POSITIONAL semantics. A `faq` whose output indices
# range `{"from": X}` names its index sets, and is placed by them (the last
# testset below).
using Test
using JSON3
import OrdinaryDiffEqTsit5
import EarthSciAST as ESS
const E = ESS
include("testutils.jl")

# ---------------------------------------------------------------------------
# Wire-form builders (these documents are authored as JSON, like the bug
# reproducers, so the whole load → flatten → build path is exercised).
# ---------------------------------------------------------------------------
_bc_op(o, a...) = Dict{String, Any}("op" => o, "args" => collect(Any, a))
_bc_idx(a...) = _bc_op("index", a...)
_bc_bcast(fn, a...) = fn === nothing ?
    Dict{String, Any}("op" => "broadcast", "args" => collect(Any, a)) :
    Dict{String, Any}("op" => "broadcast", "fn" => fn, "args" => collect(Any, a))
_bc_agg(out, ranges, body) = Dict{String, Any}(
    "op" => "faq", "output_idx" => collect(Any, out),
    "ranges" => Dict{String, Any}(
        k => Dict{String, Any}("from" => v)
            for (k, v) in ranges
    ),
    "args" => Any[], "expr" => body
)
_bc_D(v) = Dict{String, Any}("op" => "D", "wrt" => "t", "args" => Any[v])
_bc_eq(lhs, rhs) = Dict{String, Any}("lhs" => lhs, "rhs" => rhs)

const _BC_SETS = ("lon" => 3, "lat" => 2, "lev" => 2)

# esm 1.0.0: an observed unknown is DEFINED BY A BARE-VARIABLE-LHS EQUATION, not
# by a field on its declaration (esm-spec §6.3.1). `_bc_obs` declares one and
# stashes its defining RHS under a private key; `_bc_doc` lifts every such key
# into the model's `equations` in sorted name order, so the builders below stay
# as compact as they were while the emitted document is 1.0.0-shaped and
# deterministic.
const _BC_DEFKEY = "__defining_rhs__"

_bc_obs(shape, expr; units = "1") = shape === nothing ?
    Dict{String, Any}("type" => "unknown", "units" => units, _BC_DEFKEY => expr) :
    Dict{String, Any}(
        "type" => "unknown", "units" => units,
        "shape" => Any[shape...], _BC_DEFKEY => expr
    )

function _bc_doc(name, vars, eqs; sets = _BC_SETS)
    vars = Dict{String, Any}(k => copy(v) for (k, v) in vars)
    eqs = Any[eqs...]
    for vn in sort!(collect(String.(keys(vars))))
        v = vars[vn]
        haskey(v, _BC_DEFKEY) || continue
        push!(eqs, _bc_eq(vn, pop!(v, _BC_DEFKEY)))
    end
    return Dict{String, Any}(
        "esm" => E.SCHEMA_VERSION,
        "metadata" => Dict{String, Any}("name" => name),
        "index_sets" => Dict{String, Any}(
            k => Dict{String, Any}("kind" => "interval", "size" => v) for (k, v) in sets
        ),
        "models" => Dict{String, Any}(
            name => Dict{String, Any}(
                "variables" => vars, "equations" => eqs
            )
        )
    )
end

# RHS at t = 0 from the built evaluator, as a (qualified) name → value map.
function _bc_rhs(doc::AbstractDict)
    f!, u0, p, _t, vm = E.Internal.build(doc)
    du = similar(u0)
    f!(du, u0, p, 0.0)
    return Dict{String, Float64}(k => du[i] for (k, i) in vm)
end

_bc_validate(doc::AbstractDict) = E.validate(E.coerce_esm_file(JSON3.read(JSON3.write(doc))))
_bc_types(res) = sort!(String[e.error_type for e in res.structural_errors])

# The §4.3.4 fixture family from GitHub #100: a 3×2×2 `[lon,lat,lev]` state fed
# by lower-rank observeds. `w1[lat] = 10j`, `w2[lon,lat] = i + 10j`,
# `z1[lev] = 100k`, and `wT[lat,lon] = i + 10j` — the SAME field as `w2` with its
# axes declared in the opposite order.
function _bc_vars()
    return Dict{String, Any}(
        "dp" => Dict{String, Any}(
            "type" => "unknown", "units" => "1",
            "shape" => Any["lon", "lat", "lev"], "default" => 0
        ),
        "w1" => _bc_obs(
            ("lat",),
            _bc_agg(("j",), ("j" => "lat",), _bc_op("*", 10, "j"))
        ),
        "w2" => _bc_obs(
            ("lon", "lat"),
            _bc_agg(
                ("i", "j"), ("i" => "lon", "j" => "lat"),
                _bc_op("+", "i", _bc_op("*", 10, "j"))
            )
        ),
        "wT" => _bc_obs(
            ("lat", "lon"),
            _bc_agg(
                ("j", "i"), ("i" => "lon", "j" => "lat"),
                _bc_op("+", "i", _bc_op("*", 10, "j"))
            )
        ),
        "z1" => _bc_obs(
            ("lev",),
            _bc_agg(("k",), ("k" => "lev",), _bc_op("*", 100, "k"))
        )
    )
end

# `D(dp) = <rhs>` over the #100 variable set, under a given model name.
_bc_model(name, rhs) = _bc_doc(name, _bc_vars(), Any[_bc_eq(_bc_D("dp"), rhs)])

# The explicit per-cell oracle: `faq` over (i,j,k) with `body` written in
# those index symbols.
_bc_oracle(name, body) = _bc_model(
    name, _bc_agg(
        ("i", "j", "k"),
        ("i" => "lon", "j" => "lat", "k" => "lev"), body
    )
)

@testset "broadcast + name-based operand alignment (esm-spec §4.3.4)" begin
    @testset "constant aliases keep their own named axis order" begin
        vars = Dict{String, Any}(
            "matrix" => _bc_obs(
                ("lat", "lon"),
                Dict{String, Any}("op" => "const", "args" => [], "value" => [[1, 2, 3], [4, 5, 6]])
            ),
            "permuted" => _bc_obs(("lon", "lat"), "matrix"),
            "alias" => _bc_obs(("lon", "lat"), "permuted"),
            "restored" => _bc_obs(("lat", "lon"), "alias"),
            "gathered" => _bc_obs(nothing, _bc_idx("alias", 2, 1))
        )
        doc = _bc_doc("M", vars, Any[])
        prob = E.esm_problem(doc, (0.0, 1.0); compiler = :native)
        @test E.observed_field(prob, "M.matrix") == [1 2 3; 4 5 6]
        @test E.observed_field(prob, "M.permuted") == [1 4; 2 5; 3 6]
        @test E.observed_field(prob, "M.alias") == [1 4; 2 5; 3 6]
        @test E.observed_field(prob, "M.restored") == [1 2 3; 4 5 6]
        @test E.observed_field(prob, "M.gathered") == 2

        # Equal extents still need the name-based permutation.
        doc["index_sets"]["lon"]["size"] = 2
        matrix = only(eq for eq in doc["models"]["M"]["equations"] if eq["lhs"] == "matrix")
        matrix["rhs"]["value"] = [[1, 2], [3, 4]]
        square = E.esm_problem(doc, (0.0, 1.0); compiler = :native)
        @test E.observed_field(square, "M.permuted") == [1 3; 2 4]
    end

    @testset "bare transpose of an inline constant array" begin
        matrix = jconst([[1, 2, 3], [4, 5, 6]])
        vars = Dict{String, Any}(
            "transposed" => _bc_obs(("lon", "lat"), _bc_op("transpose", matrix)),
            "gathered" => _bc_obs(nothing, _bc_idx("transposed", 3, 2))
        )
        prob = E.esm_problem(_bc_doc("M", vars, Any[]), (0.0, 1.0); compiler = :native)
        @test E.observed_field(prob, "M.transposed") == [1 4; 2 5; 3 6]
        @test E.observed_field(prob, "M.gathered") == 6
    end

    @testset "unary broadcast(fn=F,[x]) ≡ F(x)" begin
        # Scalar model: the identity is about the OPERATOR, so pin it on the
        # cheapest carrier, over every unary op the issue enumerates.
        for f in [
                "-", "neg", "log", "exp", "sqrt", "abs", "sin", "cos", "tanh",
                "log10", "sign", "floor", "ceil",
            ]
            vars = Dict{String, Any}(
                "x" => Dict{String, Any}("type" => "unknown", "units" => "1", "default" => 0.7)
            )
            plain = _bc_doc("P", vars, Any[_bc_eq(_bc_D("x"), _bc_op(f, "x"))])
            bcast = _bc_doc("P", vars, Any[_bc_eq(_bc_D("x"), _bc_bcast(f, "x"))])
            @test _bc_rhs(bcast)["P.x"] === _bc_rhs(plain)["P.x"]
        end
        # #101 end to end: `dp' = broadcast(fn="-",[div_h])` with `div_h = a*dp`,
        # a = -0.3 — the case Rust/Python answered with exp(-0.3). The RHS at t=0
        # must be `+0.3·dp`, i.e. the NEGATION of div_h, not div_h itself.
        vars = Dict{String, Any}(
            "dp" => Dict{String, Any}(
                "type" => "unknown", "units" => "1",
                "shape" => Any["lon", "lat", "lev"], "default" => 1
            ),
            "a" => Dict{String, Any}("type" => "parameter", "units" => "1", "default" => -0.3),
            "div_h" => _bc_obs(("lon", "lat", "lev"), _bc_op("*", "a", "dp"))
        )
        bc = _bc_rhs(_bc_doc("N", vars, Any[_bc_eq(_bc_D("dp"), _bc_bcast("-", "div_h"))]))
        pl = _bc_rhs(_bc_doc("N", vars, Any[_bc_eq(_bc_D("dp"), _bc_op("-", "div_h"))]))
        @test bc == pl
        @test bc["N.dp[1,1,1]"] ≈ 0.3
        @test bc["N.dp[3,2,2]"] ≈ 0.3
    end

    @testset "n-ary broadcast ≡ the same n-ary scalar op" begin
        vars = Dict{String, Any}(
            "x" => Dict{String, Any}("type" => "unknown", "units" => "1", "default" => 0.7),
            "b" => Dict{String, Any}("type" => "parameter", "units" => "1", "default" => 2.5),
            "c" => Dict{String, Any}("type" => "parameter", "units" => "1", "default" => 4.0)
        )
        for (f, args) in [
                ("*", Any["x", "b"]), ("-", Any["x", "b"]),
                ("+", Any["x", "b", "c"]), ("/", Any["x", "b"]),
                ("max", Any["x", "b"]), ("min", Any["x", "b", "c"]),
                ("atan2", Any["x", "b"]), ("ifelse", Any["x", "b", "c"]),
                # The degenerate 1-operand n-ary forms: legal exactly
                # because `{op:"+",args:[x]}` is, and equal to it (the
                # identity). The shared property corpus emits this node.
                ("+", Any["x"]), ("*", Any["x"]),
            ]
            plain = _bc_doc("P", vars, Any[_bc_eq(_bc_D("x"), _bc_op(f, args...))])
            bcast = _bc_doc("P", vars, Any[_bc_eq(_bc_D("x"), _bc_bcast(f, args...))])
            @test _bc_rhs(bcast)["P.x"] === _bc_rhs(plain)["P.x"]
        end
        # `broadcast(fn:"+",[1])` — the exact shape of tests/property_corpus/
        # expressions/expr_039.json — lowers to `+(1)` and validates clean.
        lit = E.OpExpr("broadcast", E.ASTExpr[E.IntExpr(1)]; fn = "+")
        low = E._lower_broadcast(lit)
        @test low isa E.OpExpr && low.op == "+" && length(low.args) == 1
        @test E._broadcast_fn_problem("+", 1) === nothing
        @test E._broadcast_fn_problem("*", 1) === nothing
    end

    @testset "multi-operand broadcast over NAME-ALIGNED array operands" begin
        # `broadcast(fn="*", [w2[lon,lat], z1[lev]])` in a [lon,lat,lev] result must
        # equal the explicit aggregate — case B of #100 through the broadcast door.
        oracle = _bc_rhs(
            _bc_oracle(
                "B", _bc_op(
                    "*", _bc_idx("w2", "i", "j"),
                    _bc_idx("z1", "k")
                )
            )
        )
        got = _bc_rhs(_bc_model("B", _bc_bcast("*", "w2", "z1")))
        @test got == oracle
    end

    @testset "case A: [lat] operand replicates over lon and lev" begin
        oracle = _bc_rhs(_bc_oracle("A", _bc_idx("w1", "j")))
        bare = _bc_rhs(_bc_model("A", "w1"))
        @test bare == oracle
        # dp[i,j,k] = 10·j for every i,k (the values Rust reports as correct).
        for i in 1:3, k in 1:2
            @test bare["A.dp[$i,1,$k]"] ≈ 10.0
            @test bare["A.dp[$i,2,$k]"] ≈ 20.0
        end
    end

    @testset "case B: [lon,lat] × [lev] broadcast over the missing axes" begin
        oracle = _bc_rhs(
            _bc_oracle(
                "B", _bc_op(
                    "*", _bc_idx("w2", "i", "j"),
                    _bc_idx("z1", "k")
                )
            )
        )
        bare = _bc_rhs(_bc_model("B", _bc_op("*", "w2", "z1")))
        @test bare == oracle
        # (i + 10j)·100k — the reference values Rust and Python also produce.
        @test bare["B.dp[1,1,1]"] ≈ 1100.0
        @test bare["B.dp[2,1,1]"] ≈ 1200.0
        @test bare["B.dp[3,1,1]"] ≈ 1300.0
        @test bare["B.dp[1,2,1]"] ≈ 2100.0
        @test bare["B.dp[2,2,1]"] ≈ 2200.0
        @test bare["B.dp[3,2,1]"] ≈ 2300.0
        @test bare["B.dp[1,1,2]"] ≈ 2200.0
        @test bare["B.dp[2,1,2]"] ≈ 2400.0
        @test bare["B.dp[3,1,2]"] ≈ 2600.0
    end

    @testset "case C: equal-rank NAME-PERMUTED operand transposes, not reinterprets" begin
        # `wT` is declared [lat,lon]; the result is [lon,lat,lev]. Both ranks and
        # both name SETS overlap, so every rank guard passes — this is the silent
        # transpose. The oracle indexes wT by NAME order: index(wT, j, i).
        oracle = _bc_rhs(_bc_oracle("C", _bc_idx("wT", "j", "i")))
        bare = _bc_rhs(_bc_model("C", "wT"))
        @test bare == oracle
        # wT[j,i] = i + 10j, so dp[i,j,k] = i + 10j. Under the OLD positional
        # gather dp[2,1,k] would have read wT[2,1] = 1 + 20 = 21.
        @test bare["C.dp[2,1,1]"] ≈ 12.0
        @test bare["C.dp[3,1,2]"] ≈ 13.0
        @test bare["C.dp[1,2,1]"] ≈ 21.0
    end

    @testset "operand over an index set ABSENT from the result is a hard error" begin
        vars = _bc_vars()
        vars["wq"] = _bc_obs(
            ("qux",),
            _bc_agg(("q",), ("q" => "qux",), _bc_op("*", 7, "q"))
        )
        doc = _bc_doc(
            "X", vars, Any[_bc_eq(_bc_D("dp"), _bc_op("*", "w1", "wq"))];
            sets = (_BC_SETS..., "qux" => 4)
        )

        res = _bc_validate(doc)
        @test !res.is_valid
        @test "array_shape_mismatch" in _bc_types(res)
        hit = only(
            [
                e for e in res.structural_errors
                    if e.error_type == "array_shape_mismatch"
            ]
        )
        @test hit.details["variable"] == "wq"
        @test hit.details["index_set"] == "qux"
        @test hit.path == "/models/X/equations/0/rhs"

        err = caught(() -> E.Internal.build(doc))
        @test err isa E.TreeWalkError
        @test err.code == "E_TREEWALK_ARRAY_SHAPE_MISMATCH"
    end

    @testset "broadcast `fn` contract — validate() findings" begin
        mk(node) = _bc_doc(
            "F", Dict{String, Any}(
                "x" => Dict{String, Any}("type" => "unknown", "units" => "1", "default" => 0.7)
            ),
            Any[_bc_eq(_bc_D("x"), node)]
        )

        # ONE cross-binding diagnostic code — `invalid_broadcast_fn`, registered in
        # esm-spec §9.6.6 — for all four defects; `details["reason"]` distinguishes.
        cases = [
            (_bc_bcast("not_a_real_op", "x"), "unknown"),
            (_bc_bcast(nothing, "x"), "missing"),
            (_bc_bcast("faq", "x"), "non_scalar"),
            (_bc_bcast("index", "x"), "non_scalar"),
            (_bc_bcast("makearray", "x"), "non_scalar"),
            (_bc_bcast("D", "x"), "non_scalar"),
            # An ordinary user op name is not in the registry at all.
            (_bc_bcast("grad", "x"), "unknown"),
            (_bc_bcast("sin", "x", "x"), "arity"),
            (_bc_bcast("/", "x"), "arity"),
            (_bc_bcast("ifelse", "x", "x"), "arity"),
            (_bc_bcast("pi", "x"), "arity"),
            # esm-spec §4.2: a binding MUST reject `min`/`max` below two arguments,
            # and `broadcast` inherits that floor from the registry arity.
            (_bc_bcast("min", "x"), "arity"),
            (_bc_bcast("max", "x"), "arity"),
        ]
        for (node, reason) in cases
            res = _bc_validate(mk(node))
            @test !res.is_valid
            hits = [
                e for e in res.structural_errors
                    if e.error_type == "invalid_broadcast_fn"
            ]
            @test length(hits) == 1
            @test hits[1].details["reason"] == reason
            @test hits[1].path == "/models/F/equations/0/rhs"
        end
        # A well-formed broadcast produces no finding at all — INCLUDING the
        # degenerate 1-operand `+`/`*`, which is legal precisely because
        # `{op:"+",args:[x]}` is (the shared property corpus emits it).
        for node in [
                _bc_bcast("-", "x"), _bc_bcast("+", "x"), _bc_bcast("*", "x"),
                _bc_bcast("min", "x", "x"), _bc_bcast("+", "x", "x", "x"),
            ]
            @test isempty(
                [
                    e for e in _bc_validate(mk(node)).structural_errors
                        if e.error_type == "invalid_broadcast_fn"
                ]
            )
        end
        # The contract is enforced in NESTED positions too. From esm 1.0.0 an
        # observed unknown's body IS an equation, so the finding is reported at that
        # equation's RHS. `_bc_doc` appends the lifted definition after the authored
        # equations, so it is equations/1.
        nested = _bc_doc(
            "F", Dict{String, Any}(
                "x" => Dict{String, Any}("type" => "unknown", "units" => "1", "default" => 0.7),
                "y" => _bc_obs(nothing, _bc_op("+", 1, _bc_bcast("nope", "x")))
            ),
            Any[_bc_eq(_bc_D("x"), "y")]
        )
        res = _bc_validate(nested)
        hits = [e for e in res.structural_errors if e.error_type == "invalid_broadcast_fn"]
        @test length(hits) == 1
        @test hits[1].path == "/models/F/equations/1/rhs"
    end

    @testset "broadcast `fn` contract — build-time rejection" begin
        mk(node) = _bc_doc(
            "F", Dict{String, Any}(
                "x" => Dict{String, Any}("type" => "unknown", "units" => "1", "default" => 0.7)
            ),
            Any[_bc_eq(_bc_D("x"), node)]
        )
        for (node, code) in [
                (_bc_bcast("not_a_real_op", "x"), "E_TREEWALK_BROADCAST_FN"),
                (_bc_bcast(nothing, "x"), "E_TREEWALK_BROADCAST_FN"),
                (_bc_bcast("faq", "x"), "E_TREEWALK_BROADCAST_FN"),
                (_bc_bcast("sin", "x", "x"), "E_TREEWALK_BROADCAST_FN"),
                (_bc_bcast("/", "x"), "E_TREEWALK_BROADCAST_FN"),
                (_bc_bcast("min", "x"), "E_TREEWALK_BROADCAST_FN"),
            ]
            # Coerced without the loader's schema check, which would refuse
            # most of these first: the subject is the build's own refusal.
            err = caught(() -> E.Internal.build(E.coerce_esm_file(mk(node))))
            @test err isa E.TreeWalkError
            @test err.code == code
        end
    end

    # The "anonymous shapes keep POSITIONAL semantics" testset moved to
    # `tests/conformance/broadcast_alignment/fixtures/anonymous_shape_positional.esm`
    # (CONFORMANCE_SPEC §5.45.3). That fixture carries all four of its assertions —
    # dp[2,1,2] = 212, dp[3,2,1] = 123, and the same two multiplied by the
    # NAME-aligned `w1` — at a TIGHTER band than the `≈` default used here, plus
    # four more cells, and `scripts/test-conformance.sh` runs it for julia, rust and
    # python under both `interpreter` and `native`. The scope BOUNDARY of §4.3.4 is
    # exactly the kind of rule that should not be pinned in one binding alone.

    @testset "reshape / transpose / concat are refused with unevaluable_operator" begin
        vars = Dict("u" => ESS.ModelVariable(ESS.UnknownVariable))
        ics = Dict("M.u" => 1.0)
        for node in [
                _op("reshape", _v("u"); shape = Any[1, 1]),
                _op("transpose", _v("u"); perm = Any[0]),
                _op("concat", _v("u"), _v("u"); axis = 0),
            ]
            m = ESS.Model(vars, [ESS.Equation(_D("u"), node)])
            err = caught(() -> E.Internal.build(m; initial_conditions = ics))
            @test err isa E.TreeWalkError
            @test err.code == "unevaluable_operator"
        end
        # …while a typed `broadcast` node with a legal `fn` now LOWERS and runs.
        m = ESS.Model(vars, [ESS.Equation(_D("u"), _op("broadcast", _v("u"); fn = "-"))])
        f!, u0, p, _t, vm = E.Internal.build(m; initial_conditions = ics)
        du = similar(u0); f!(du, u0, p, 0.0)
        @test du[vm["M.u"]] == -1.0
    end

    @testset "explicit over-subscription still hits the ndim guard" begin
        # Name-based alignment fixes what the LIFT generates; an EXPLICIT gather
        # with the wrong number of subscripts is still a hard error (the guards were
        # narrowed to their real job, not widened into acceptance).
        doc = _bc_oracle("G", _bc_idx("w1", "i", "j", "k"))   # 3 subscripts into 1-D w1
        err = caught(() -> E.Internal.build(doc))
        @test err isa E.TreeWalkError
        @test err.code == "E_TREEWALK_INDEX_NDIM"
    end

    @testset "the element-wise descent set is the non-structural half of the registry" begin
        # `_is_scalar_op` IS the descent predicate for name-based alignment, in both
        # the build rewrite (`_wrap_bare_array_refs`) and `validate()`
        # (`_check_broadcast_axes!`). Rust's `is_elementwise_op` and Python's
        # scalar-fn category derivation cover the same vocabulary; the ops below are
        # the ones every binding must REFUSE to descend through, because each
        # consumes its operands whole under its own contract.
        for n in [
                "faq", "faq", "index", "makearray", "broadcast",
                "reshape", "transpose", "concat",
                "D", "ic", "call",
                "const", "enum", "some_open_tier_user_op",
            ]
            @test !E._is_scalar_op(n)
        end
        # A non-element-wise consumer's operand is NOT axis-checked: an open-tier
        # op consumes its operands under its own contract, not as a broadcast,
        # and must stay valid.
        vars = Dict{String, Any}(
            "dp" => Dict{String, Any}(
                "type" => "unknown", "units" => "1",
                "shape" => Any["lon", "lat", "lev"], "default" => 0
            ),
            "src" => Dict{String, Any}(
                "type" => "parameter", "units" => "1",
                "shape" => Any["qux"]
            )
        )
        doc = _bc_doc(
            "K", vars,
            Any[_bc_eq(_bc_D("dp"), _bc_op("some_open_tier_user_op", "src"))];
            sets = (_BC_SETS..., "qux" => 4)
        )
        @test isempty(
            [
                e for e in _bc_validate(doc).structural_errors
                    if e.error_type == "array_shape_mismatch"
            ]
        )
    end

    @testset "op registry: the scalar-operator predicate behind `fn`" begin
        for n in [
                "+", "-", "*", "/", "^", "neg", "pow", "sin", "log", "min", "max",
                "<", "==", "and", "not", "ifelse", "pi",
            ]
            @test E._is_scalar_op(n)
        end
        for n in [
                "faq", "faq", "index", "makearray", "broadcast",
                "reshape", "transpose", "concat", "D", "ic", "call", "const", "enum",
                "definitely_not_an_op",
            ]
            @test !E._is_scalar_op(n)
        end
        @test E._broadcast_fn_problem("-", 1) === nothing
        @test E._broadcast_fn_problem("-", 2) === nothing
        # `-` is n-ary (esm-spec §4.2): three operands are its left fold.
        @test E._broadcast_fn_problem("-", 3) === nothing
        @test E._broadcast_fn_problem("/", 3).kind === :arity
        @test E._broadcast_fn_problem(nothing, 1).kind === :missing
        @test E._broadcast_fn_problem("", 1).kind === :missing
        @test E._broadcast_fn_problem("zzz", 1).kind === :unknown
        @test E._broadcast_fn_problem("faq", 1).kind === :non_scalar
    end

end

# esm-spec §4.3.4, "An undeclared result takes the union": a `faq` over
# `{from: lat}` contributes `lat` as a variable's whole definition (`w`),
# nested under an elementwise operator (`v = k * faq`), or as an operand of the
# result itself (`zi`). With `c` over `lon`, every sum spans [lat, lon] — not a
# scalar, not a [lat] field — and a declared result places each operand by
# NAME (`zt` over [lon, lat] transposes). Unequal extents keep a positional
# reading from passing by accident.
@testset "undeclared result spans the union with a faq producer (esm-spec §4.3.4)" begin
    faq = () -> _bc_agg(("i",), ("i" => "lat",), _bc_idx("q", "i"))
    param(shape, v) = Dict{String, Any}(
        "type" => "parameter", "units" => "1", "default" => v,
        (shape === nothing ? () : ("shape" => Any[shape...],))...
    )
    vars = Dict{String, Any}(
        "q" => param(("lat",), [5, 8]),
        "c" => param(("lon",), [3, 10, 20]),
        "k" => param(nothing, 2),
        "w" => _bc_obs(nothing, faq()),
        "v" => _bc_obs(nothing, _bc_op("*", "k", faq())),
        "zw" => _bc_obs(nothing, _bc_op("+", "w", "c")),
        "zv" => _bc_obs(nothing, _bc_op("+", "v", "c")),
        "zi" => _bc_obs(nothing, _bc_op("+", _bc_op("*", "k", faq()), "c")),
        "zd" => _bc_obs(("lat", "lon"), _bc_op("+", "v", "c")),
        "zt" => _bc_obs(("lon", "lat"), _bc_op("+", "w", "c")),
    )
    doc = _bc_doc("Union", vars, Any[]; sets = ("lat" => 2, "lon" => 3))
    q, c = [5, 8], [3, 10, 20]
    assertions = Any[]
    for i in 1:2, j in 1:3
        push!(assertions, Dict("variable" => "zw[$i,$j]", "time" => 0, "expected" => q[i] + c[j]))
        push!(assertions, Dict("variable" => "zv[$i,$j]", "time" => 0, "expected" => 2q[i] + c[j]))
        push!(assertions, Dict("variable" => "zi[$i,$j]", "time" => 0, "expected" => 2q[i] + c[j]))
        push!(
            assertions, Dict(
                "variable" => "zd", "time" => 0, "expected" => 2q[i] + c[j],
                "coords" => Dict("lat" => i, "lon" => j)
            )
        )
        push!(
            assertions, Dict(
                "variable" => "zt", "time" => 0, "expected" => q[i] + c[j],
                "coords" => Dict("lon" => j, "lat" => i)
            )
        )
    end
    doc["models"]["Union"]["tests"] = Any[
        Dict(
            "id" => "union", "time_span" => Dict("start" => 0, "end" => 1),
            "assertions" => assertions
        ),
    ]
    file = E.load_string(JSON3.write(doc))
    for c in (:interpreter, :native)
        results = E.run_inline_tests(file; compiler = c, alg = OrdinaryDiffEqTsit5.Tsit5())
        @test length(results) == length(assertions)
        @test all(r -> r.passed, results)
    end
end

# The assertion-time fallback that evaluates an observed's own authored
# equation (`_authored_observed_body`): a producer whose NAME has no index sets
# (`wa`, a `faq` over an inline interval, esm-spec §4.3.4 rule 2) is read
# positionally at the cell, and one whose name has index sets (`w`, a `faq`
# over `{from: lat}`) by them. Without a build context the shape of an
# undeclared result is the one its definition spans, as the build infers it.
@testset "authored observed body reads named and anonymous producers" begin
    inline = Dict{String, Any}(
        "op" => "faq", "output_idx" => Any["p"],
        "ranges" => Dict{String, Any}("p" => Any[1, 3]),
        "args" => Any[], "expr" => _bc_idx("c", "p")
    )
    param(shape, v) = Dict{String, Any}(
        "type" => "parameter", "units" => "1", "default" => v, "shape" => Any[shape...]
    )
    vars = Dict{String, Any}(
        "q" => param(("lat",), [5, 8]),
        "c" => param(("lon",), [3, 10, 20]),
        "w" => _bc_obs(nothing, _bc_agg(("i",), ("i" => "lat",), _bc_idx("q", "i"))),
        "wa" => _bc_obs(nothing, inline),
        "za" => _bc_obs(("lon",), _bc_op("+", "wa", "c")),
        "zw" => _bc_obs(nothing, _bc_op("+", "w", "c")),
    )
    file = E.load_string(JSON3.write(_bc_doc("Anon", vars, Any[]; sets = ("lat" => 2, "lon" => 3))))
    model = file.models["Anon"]
    @test E._observed_shape(model, model.variables["zw"], nothing, "Anon", "zw") == ["lat", "lon"]
    @test E._observed_shape(model, model.variables["wa"], nothing, "Anon", "wa") == String[]
    insp = E.esm_problem(file, (0.0, 1.0); compiler = :interpreter).build.products
    read(name, exts) = E.evaluate_cellwise(
        E._authored_observed_body(insp, file, model, "Anon", name, exts),
        E._row_major_cells(exts);
        const_arrays = insp.const_arrays,
        params = E._param_scope_with_aliases(insp.params, "Anon")
    )
    @test read("za", [3]) == [6.0, 20.0, 40.0]
    @test read("zw", [2, 3]) == [8.0, 15.0, 25.0, 11.0, 18.0, 28.0]
end

# A definition's `faq` over `{"from": X}` sets is placed by those names through
# the reference to it, which stays a reference. The values are in
# tests/conformance/broadcast_alignment (`reference_axes_permuted`).
@testset "a reference is placed by the index sets of its definition's arrays" begin
    call(name, b...) = Dict{String, Any}(
        "op" => "apply_operator", "args" => Any[], "name" => name,
        "bindings" => Dict{String, Any}(b...)
    )
    table(out...) = _bc_agg(out, ("s" => "sp", "k" => "lev"), _bc_op("+", _bc_op("*", 10, "k"), "s"))
    defs(body, params...) = Dict{String, Any}("params" => Any[params...], "body" => body)
    vars = Dict{String, Any}(
        n => _bc_obs(("lev", "sp"), rhs) for (n, rhs) in (
                "permuted" => call("across"), "aligned" => call("along"),
                "bound" => call("twice", "v" => call("across")),
            )
    )
    doc = _bc_doc("M", vars, Any[]; sets = ("lev" => 3, "sp" => 2))
    doc["models"]["M"]["operators"] = Dict{String, Any}(
        "across" => defs(table("s", "k")), "along" => defs(table("k", "s")),
        "twice" => defs(_bc_op("*", 2, "v"), "v")
    )
    flat = E.promote_downstream_shapes(E.flatten(E.load_string(JSON3.write(doc))))
    rhs(n) = only(eq.rhs for eq in flat.equations if eq.lhs == E.VarExpr("M." * n))
    refs(e) = (e isa E.OpExpr && e.op == "apply_operator") ? 1 : 0
    over(e) = E._producer_index_sets(e)
    @test over(rhs("permuted")) == ["lev", "sp"]
    @test refs(rhs("permuted").expr_body) == 1
    @test refs(rhs("aligned")) == 1            # already in the target's order
    @test over(rhs("bound")) == ["lev", "sp"]
    v = rhs("bound").expr_body.bindings["v"]
    @test v.op == "index" && over(v.args[1]) == ["lev", "sp"]
    @test refs(v.args[1].expr_body) == 1
    @testset "shared definitions cache each axis order once" begin
        registry = Dict{String, Any}("f0" => defs(table("k", "s")))
        for i in 1:8
            prev = call("f$(i - 1)")
            registry["f$i"] = defs(_bc_op("+", prev, prev))
        end
        ctx = E._ElementwiseContext(registry)
        memo = Dict{String, Vector{Vector{String}}}()
        expr = E.expression_from_json(call("f8"))
        @test E._computed_axes!(Vector{String}[], expr, ctx, memo) == [["lev", "sp"]]
        @test all(length(v) == 1 for v in values(memo))
    end
    # An array argument in another order, beside an array the definition computes.
    vars = Dict{String, Any}(
        "w" => _bc_obs(("sp", "lev"), table("s", "k")),
        "x" => _bc_obs(("lev", "sp"), call("plus", "v" => "w")),
        "q" => Dict{String, Any}(
            "type" => "unknown", "units" => "1", "shape" => Any["lev", "sp"], "default" => 0
        )
    )
    doc = _bc_doc("M", vars, Any[_bc_eq(_bc_D("q"), "x")]; sets = ("lev" => 3, "sp" => 2))
    doc["models"]["M"]["operators"] = Dict{String, Any}(
        "plus" => defs(_bc_op("+", "v", table("k", "s")), "v")
    )
    du = _bc_rhs(doc)
    @test [du["M.q[$k,$s]"] for k in 1:3, s in 1:2] == [2.0 * (10 * k + s) for k in 1:3, s in 1:2]
end

@testset "Named derivative axes transpose even when inline extents match" begin
    vars = Dict("q" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "y"], "default" => 0))
    lhs = _bc_agg(("i", "j"), (), _bc_D(_bc_idx("q", "i", "j")))
    lhs["ranges"] = Dict("i" => [1, 2], "j" => [1, 2])
    rhs = _bc_agg(
        ("i", "j"), ("i" => "y", "j" => "x"),
        _bc_op("+", _bc_op("*", 10, "i"), "j")
    )
    du = _bc_rhs(_bc_doc("M", vars, [_bc_eq(lhs, rhs)]; sets = ("x" => 2, "y" => 2)))
    @test [du["M.q[$i,$j]"] for i in 1:2, j in 1:2] == [11 21; 12 22]
end
