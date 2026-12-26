# Regression tests for issue #175 — an ELEMENTWISE-defined array observed that is
# reached ONLY through an `index(…)` gather inside a `faq` body.
#
# `_fold_elementwise_array_observeds` stores an observed whose body is
# elementwise (`f = 1 + cos(pi*zc)`) as the `faq` over its declared shape it
# denotes, each array leaf read at the output indices. A gather of an
# elementwise expression can still be written directly,
#
#     index(1 + cos(pi*zc), j)
#
# and `_resolve_indices_op`'s push-down branch has to distribute that gather over
# the elementwise combination. Testing only the IMMEDIATE operands for
# array-ness is not enough: `1` is a literal and `cos(pi*zc)` is neither a
# producer node nor a variable, so nothing would be wrapped, the gather would be
# dropped, and the array leaf `zc` would reach `_compile` bare as
# `E_TREEWALK_UNBOUND_VARIABLE: zc`. The operand test (`_index_pushdown_arrayish`)
# looks THROUGH nested elementwise ops, so the gather lands on the leaves:
# `1 + cos(pi*index(zc, j))`.
#
# The two spellings the issue reports as already working — the same body written
# as an explicit `aggregate(i from lev; … index(zc, i) …)` gather, and the same
# elementwise body consumed directly in a state RHS rather than through a gather
# — are pinned here alongside, and must agree with it value-for-value.

using Test
using EarthSciAST

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const ESM_EOG = EarthSciAST

@testset "elementwise array observed reached via an aggregate gather (#175)" begin

    zc = [0.125, 0.375, 0.625, 0.875]
    fvals = 1 .+ cos.(pi .* zc)          # the observed `f`, per level
    u0val = 2.0
    hvals = u0val .* fvals               # `h = u * f` at the default state

    fixture = joinpath(
        TESTUTILS_REPO_ROOT, "pkg", "EarthSciAST.jl", "test",
        "fixtures", "elementwise_obs_gather.esm"
    )

    @testset "fixture builds and evaluates" begin
        @test isfile(fixture)
        f!, u0, p, _, vmap = EarthSciAST.Internal.build(fixture)
        du = similar(u0)
        f!(du, u0, p, 0.0)

        # `colsum[i] = Σ_{j<=i} h[j]` — a cumulative column integral over an
        # elementwise-defined array observed reached only through `index(h, j)`.
        expected = cumsum(hvals)
        for i in 1:4
            @test du[vmap["Column.u[$(i)]"]] ≈ expected[i]
        end
        # `total = Σ_j f[j]` — the same shape through a SCALAR reduction, whose
        # only reference to `f` is the gather (so `zc` is reachable no other way).
        @test du[vmap["Column.s"]] ≈ sum(fvals)
    end

    # ---- The two working spellings the issue names, as differential oracles ----
    #
    # Same numbers three ways: the elementwise observed read through a gather
    # (above), the explicit `faq` gather spelling, and the elementwise body
    # consumed directly in a state RHS.
    function _column_model(f_rhs)
        vars = Dict{String, ModelVariable}(
            "zc" => ModelVariable(UnknownVariable; shape = ["lev"]),
            "f" => ModelVariable(UnknownVariable; shape = ["lev"]),
            "s" => ModelVariable(UnknownVariable; default = 0.0),
        )
        eqs = Equation[
            Equation(
                OpExpr("D", ASTExpr[VarExpr("s")]; wrt = "t"),
                OpExpr(
                    "faq", ASTExpr[VarExpr("f")];
                    semiring = "sum_product", output_idx = Any[],
                    ranges = Dict{String, Any}("j" => Any[1, 4]),
                    expr_body = OpExpr("index", ASTExpr[VarExpr("f"), VarExpr("j")])
                )
            ),
            Equation(
                VarExpr("zc"),
                OpExpr("const", ASTExpr[]; value = zc)
            ),
            Equation(VarExpr("f"), f_rhs),
        ]
        return ESM_EOG.Model(vars, eqs)
    end

    _pi = 3.141592653589793

    @testset "explicit-gather spelling agrees" begin
        # f = aggregate(i from lev; 1 + cos(pi*index(zc, i)))
        body = OpExpr(
            "+", ASTExpr[
                NumExpr(1.0),
                OpExpr(
                    "cos", ASTExpr[
                        OpExpr(
                            "*", ASTExpr[
                                NumExpr(_pi),
                                OpExpr("index", ASTExpr[VarExpr("zc"), VarExpr("i")]),
                            ]
                        ),
                    ]
                ),
            ]
        )
        model = _column_model(
            OpExpr(
                "faq", ASTExpr[VarExpr("zc")];
                semiring = "sum_product", output_idx = Any["i"],
                ranges = Dict{String, Any}("i" => Any[1, 4]),
                expr_body = body
            )
        )
        f!, u0, p, _, vmap = EarthSciAST.Internal.build(model)
        du = similar(u0); f!(du, u0, p, 0.0)
        @test du[vmap["M.s"]] ≈ sum(fvals)
    end

    @testset "elementwise spelling agrees" begin
        # f = 1 + cos(pi*zc), read only through `index(f, j)` — the #175 shape.
        body = OpExpr(
            "+", ASTExpr[
                NumExpr(1.0),
                OpExpr(
                    "cos", ASTExpr[
                        OpExpr(
                            "*", ASTExpr[
                                NumExpr(_pi),
                                VarExpr("zc"),
                            ]
                        ),
                    ]
                ),
            ]
        )
        model = _column_model(body)
        index_sets = Dict("lev" => ESM_EOG.IndexSet("interval"; size = 4))
        f!, u0, p, _, vmap = EarthSciAST.Internal.build(model; index_sets)
        du = similar(u0); f!(du, u0, p, 0.0)
        @test du[vmap["M.s"]] ≈ sum(fvals)
    end

    # ---- The predicate itself -------------------------------------------------
    @testset "_index_pushdown_arrayish looks through elementwise ops" begin
        is_arr = n -> n == "zc"
        A(e) = ESM_EOG._index_pushdown_arrayish(e, is_arr)

        @test A(VarExpr("zc"))
        @test !A(VarExpr("k"))
        @test !A(NumExpr(1.0))
        # nested elementwise: the whole point of the fix
        nested = OpExpr(
            "+", ASTExpr[
                NumExpr(1.0),
                OpExpr(
                    "cos", ASTExpr[
                        OpExpr(
                            "*", ASTExpr[
                                NumExpr(_pi),
                                VarExpr("zc"),
                            ]
                        ),
                    ]
                ),
            ]
        )
        @test A(nested)
        # elementwise over scalars only stays scalar
        @test !A(
            OpExpr(
                "+", ASTExpr[
                    NumExpr(1.0),
                    OpExpr("cos", ASTExpr[VarExpr("k")]),
                ]
            )
        )
        # a producer node is array-valued; a SCALAR reduction is not
        @test A(OpExpr("makearray", ASTExpr[]))
        @test A(
            OpExpr(
                "faq", ASTExpr[]; output_idx = Any["i"],
                ranges = Dict{String, Any}("i" => Any[1, 4]),
                expr_body = NumExpr(1.0)
            )
        )
        @test !A(
            OpExpr(
                "faq", ASTExpr[]; output_idx = Any[],
                ranges = Dict{String, Any}("j" => Any[1, 4]),
                expr_body = OpExpr("index", ASTExpr[VarExpr("zc"), VarExpr("j")])
            )
        )
        # an already-gathered leaf is scalar — `index` is not an elementwise op,
        # so the walk does not descend into it and re-wrap the gather.
        @test !A(
            OpExpr(
                "+", ASTExpr[
                    NumExpr(1.0),
                    OpExpr("index", ASTExpr[VarExpr("zc"), VarExpr("j")]),
                ]
            )
        )
    end

    @testset "a one-element const field is a SCALAR, not a gatherable array" begin
        # `_resolve_indices(::VarExpr)` const-folds a bare reference to a
        # one-element const-array entry (a 0-D loader field, RFC
        # pure-io-data-loaders §4.3) to its literal value, so the push-down's leaf
        # test must leave it alone: wrapping it would gather a 1-element array at
        # the enclosing loop's subscript and read out of range past the first cell.
        @test ESM_EOG._is_scalar_const_field([3.5])
        @test ESM_EOG._is_scalar_const_field(fill(3.5))          # 0-D
        @test !ESM_EOG._is_scalar_const_field([1.0, 2.0])
        @test !ESM_EOG._is_scalar_const_field(3.5)               # not an array at all
    end
end

# Over index sets of size 1, an elementwise observed over shaped parameters
# (`leg = ifelse(h > 0.5 * h2, 1, 0)`, `h` and `h2` over `[lev, bin]`) read as
# `leg[k, b]`: each parameter is a one-element const array, which the push-down
# reads as a scalar, so the gather found no array operand and was left over a
# scalar expression ("index reached _compile unresolved"). Read directly and
# through an operator reference's value binding, which stays a call.
function _eog_size1_doc(nlev, nbin, h; call)
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["k", "b"],
        "ranges" => Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin")), "expr" => e
    )
    read = call ? Dict(
            "op" => "apply_operator", "name" => "pick", "args" => Any[],
            "bindings" => Dict{String, Any}("x" => ix("leg", "k", "b"), "y" => ix("aw", "k", "b"))
        ) : op("+", op("*", 2, ix("leg", "k", "b")), ix("aw", "k", "b"))
    return Dict{String, Any}(
        "esm" => "2.5.0", "metadata" => Dict("name" => "m"),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => nlev),
            "bin" => Dict("kind" => "interval", "size" => nbin)
        ),
        "models" => Dict(
            "P" => Dict(
                "operators" => Dict("pick" => Dict("params" => ["x", "y"], "body" => op("+", op("*", 2, "x"), "y"))),
                "variables" => Dict(
                    "aw" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 0.5),
                    "out" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
                    "leg" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
                    "h" => Dict("type" => "parameter", "shape" => ["lev", "bin"], "default" => h),
                    "h2" => Dict("type" => "parameter", "shape" => ["lev", "bin"], "default" => 0.75)
                ),
                "equations" => Any[
                    Dict("lhs" => "out", "rhs" => faq(read)),
                    Dict("lhs" => "leg", "rhs" => op("ifelse", op(">", "h", op("*", 0.5, "h2")), 1, 0)),
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => ["aw"], "wrt" => "t"),
                        "rhs" => faq(op("-", ix("out", "k", "b"), ix("aw", "k", "b")))
                    ),
                ]
            )
        )
    )
end

@testset "a gather of an elementwise observed over size-1 shaped parameters" begin
    # leg = 1 when h = 1 > 0.5 * 0.75 and 0 when h = 0.25; du = 2 leg + aw - aw.
    for (nlev, nbin) in ((1, 1), (2, 3)), (h, want) in ((1.0, 2.0), (0.25, 0.0)),
            call in (true, false), program_build in (false, true)
        (prob, counts) = EarthSciAST._with_counts(
            () -> esm_problem(
                _eog_size1_doc(nlev, nbin, h; call), (0.0, 1.0);
                compiler = :native, program_build = program_build
            )
        )
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        @test du == fill(want, nlev * nbin)
        call && @test get(counts, :call_targets, 0) >= 1
    end
end

# A gather of an elementwise observed whose operand spans fewer index sets
# (`nxt = aw0 / kel`, `aw0 = rh * c`, `rh` over `[lev]`, `nxt` and `kel` over
# `[lev, bin]`), read as `nxt[k, b]`: the gather reads `rh` at `k` alone. It
# used to push both subscripts into `rh` ("const array is 1D but got 2
# indices") at every size but 1×1.
function _eog_bcast_doc(nlev, nbin)
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    return Dict{String, Any}(
        "esm" => "2.5.0", "metadata" => Dict("name" => "m"),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => nlev),
            "bin" => Dict("kind" => "interval", "size" => nbin)
        ),
        "models" => Dict(
            "P" => Dict(
                "variables" => Dict(
                    "aw" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 0.5),
                    "aw0" => Dict("type" => "unknown", "shape" => ["lev"]),
                    "nxt" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
                    "rh" => Dict("type" => "parameter", "shape" => ["lev"], "default" => collect(1.0:nlev)),
                    "kel" => Dict("type" => "parameter", "shape" => ["lev", "bin"], "default" => 2.0),
                    "c" => Dict("type" => "parameter", "default" => 0.5)
                ),
                "equations" => Any[
                    Dict("lhs" => "aw0", "rhs" => op("*", "rh", "c")),
                    Dict("lhs" => "nxt", "rhs" => op("/", "aw0", "kel")),
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => ["aw"], "wrt" => "t"),
                        "rhs" => Dict(
                            "op" => "faq", "args" => Any[], "output_idx" => Any["k", "b"],
                            "ranges" => Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin")),
                            "expr" => op("-", ix("nxt", "k", "b"), ix("aw", "k", "b"))
                        )
                    ),
                ]
            )
        )
    )
end

@testset "a gather of an elementwise observed whose operand broadcasts" begin
    for (nlev, nbin) in ((1, 1), (2, 3)), program_build in (false, true)
        prob = esm_problem(
            _eog_bcast_doc(nlev, nbin), (0.0, 1.0); compiler = :native, program_build = program_build
        )
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        # Column-major over [lev, bin]: lev fastest.
        @test du == repeat(collect(1.0:nlev) .* 0.5 ./ 2.0 .- 0.5, nbin)
    end
end

# The producer an elementwise definition denotes (`_lift_elementwise_array_def`)
# is written only for an elementwise definition: `Pre` is a `:control` op but
# reads the value before an event, not a cell (esm-spec §4.3.4), so
# `y = Pre(x) * c` is refused. And only a full gather, one scalar subscript
# per axis, reads the producer: a partial gather `index(f, k)` of `f` over
# `[lev, bin]` keeps the gather of the body, or it would index a two-axis
# `faq` with one subscript.
@testset "the producer of a gathered elementwise observed" begin
    V, O = ESM_EOG.VarExpr, ESM_EOG.OpExpr
    vars = Dict{String, ModelVariable}(
        "x" => ModelVariable(UnknownVariable; shape = ["lev"]),
        "y" => ModelVariable(UnknownVariable; shape = ["lev"]),
        "c" => ModelVariable(ParameterVariable; default = 2.0),
        "rh" => ModelVariable(ParameterVariable; shape = ["lev"]),
        "f" => ModelVariable(UnknownVariable; shape = ["lev", "bin"]),
        "m" => ModelVariable(ParameterVariable; shape = ["lev"]),
    )
    model = ESM_EOG.Model(vars, Equation[])
    scope(m) = ESM_EOG._AxisScope(
        m, Dict{String, ASTExpr}(eq.lhs.name => eq.rhs for eq in m.equations);
        index_sets = Dict(n => ESM_EOG.IndexSet("interval"; size = k) for (n, k) in ("lev" => 4, "bin" => 3))
    )
    lift(rhs, shape, m = model) = ESM_EOG._lift_elementwise_array_def("y", rhs, shape, scope(m))
    code(f) = try
        f()
        nothing
    catch e
        e.code
    end
    @test code(() -> lift(O("*", ASTExpr[O("Pre", ASTExpr[V("x")]), V("c")]), ["lev"])) == "E_TREEWALK_UNSUPPORTED_SHAPE"
    @test lift(O("*", ASTExpr[V("x"), V("c")]), ["lev"]) isa O
    p = lift(O("*", ASTExpr[V("rh"), V("c")]), ["lev", "bin"])
    @test p isa O
    producers = Dict{String, ASTExpr}("f" => p)
    gather(args...) = ESM_EOG._gather_producers(O("index", ASTExpr[V("f"), args...]), producers, model)
    full = gather(V("k"), V("b"))
    @test full.args[1] === p
    @test gather(V("k")).args[1] == V("f")                         # partial
    @test gather(O("+", ASTExpr[V("k"), ESM_EOG.IntExpr(1)]), V("b")).args[1] === p
    @test gather(V("m"), V("b")).args[1] == V("f")                 # array subscript
    # An operand declared without a `shape` has the axes of its definition
    # (`h` spans `[lev]`, `s` is a scalar).
    vars["h"] = ModelVariable(UnknownVariable)
    vars["s"] = ModelVariable(UnknownVariable)
    model = ESM_EOG.Model(
        vars, Equation[
            Equation(V("h"), O("*", ASTExpr[V("rh"), ESM_EOG.NumExpr(2.0)])),
            Equation(V("s"), O("*", ASTExpr[V("c"), ESM_EOG.NumExpr(2.0)])),
        ]
    )
    reads_h = lift(O("+", ASTExpr[V("h"), V("x")]), ["lev", "bin"], model)
    @test reads_h.expr_body.args[1].args == [V("h"), V(reads_h.output_idx[1])]
    reads_s = lift(O("+", ASTExpr[V("s"), V("x")]), ["lev"], model)
    @test reads_s.expr_body.args[1] == V("s")
    # A literal names no axes: it is read by position, one element repeats.
    lit(v) = O("const", ASTExpr[]; value = v)
    at(rhs, shape) = lift(O("+", ASTExpr[rhs, V("c")]), shape, model).expr_body.args[1].args[2:end]
    @test [x.name for x in at(lit([1.0, 2.0, 3.0, 4.0]), ["lev", "bin"])] == ["__esm_lift_1"]
    @test at(lit([7.0]), ["lev"]) == [ESM_EOG.IntExpr(1)]
    @test at(lit([[1.0, 2.0, 3.0]]), ["lev", "bin"]) == [ESM_EOG.IntExpr(1), V("__esm_lift_2")]
    # What does not fit is refused, and so is a gather that is no element.
    for (operand, shape) in (
            (lit([1.0, 2.0, 3.0]), ["lev"]), (lit([1.0, 2.0, 3.0, 4.0, 5.0]), ["lev"]),
            (lit([[1.0], [2.0], [3.0], [4.0]]), ["lev"]), (V("f"), ["lev"]),
        )
        @test code(() -> lift(O("*", ASTExpr[V("c"), operand]), shape)) == "array_shape_mismatch"
    end
    for operand in (O("index", ASTExpr[V("f"), ESM_EOG.IntExpr(1)]), O("index", ASTExpr[V("x"), V("m")]))
        @test code(() -> lift(O("*", ASTExpr[V("c"), operand]), ["lev"])) == "E_TREEWALK_UNSUPPORTED_SHAPE"
    end
end

# A gather of an elementwise observed `g = F * 2` over `[cell]` whose operand
# declares no `shape` and holds an array: a parameter fed three values
# (`const_arrays`), or an unknown `h = rh * 2` over the shaped `rh`. Read as
# `g[k]`, each cell reads its own element.
function _eog_undeclared_doc(vars, eqs)
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    vars = merge(
        Dict{String, Any}(
            "u" => Dict("type" => "unknown", "shape" => ["cell"], "default" => 0.0),
            "g" => Dict("type" => "unknown", "shape" => ["cell"])
        ), vars
    )
    eqs = Any[
        eqs...,
        Dict(
            "lhs" => Dict("op" => "D", "args" => ["u"], "wrt" => "t"),
            "rhs" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any["k"],
                "ranges" => Dict("k" => Dict("from" => "cell")),
                "expr" => op("-", ix("g", "k"), ix("u", "k"))
            )
        ),
    ]
    return Dict{String, Any}(
        "esm" => "2.5.0", "metadata" => Dict("name" => "m"),
        "index_sets" => Dict("cell" => Dict("kind" => "interval", "size" => 3)),
        "models" => Dict("P" => Dict("variables" => vars, "equations" => eqs))
    )
end

@testset "a gather of an elementwise observed over an operand with no declared shape" begin
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    fed = _eog_undeclared_doc(
        Dict("F" => Dict("type" => "parameter")), [Dict("lhs" => "g", "rhs" => op("*", "F", 2))]
    )
    defined = _eog_undeclared_doc(
        Dict(
            "rh" => Dict("type" => "parameter", "shape" => ["cell"], "default" => [1.0, 2.0, 3.0]),
            "h" => Dict("type" => "unknown")
        ),
        [Dict("lhs" => "h", "rhs" => op("*", "rh", 2)), Dict("lhs" => "g", "rhs" => op("+", "h", 0))]
    )
    for program_build in (false, true), (doc, kw) in (
                (fed, (; const_arrays = Dict("P.F" => [1.0, 2.0, 3.0]))), (defined, (;)),
            )
        prob = esm_problem(doc, (0.0, 1.0); compiler = :native, program_build = program_build, kw...)
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        @test du == [2.0, 4.0, 6.0]
    end
end
