# Template references the build compiles as calls (no expansion) in shapes
# EarthSciDiscretizations problems use, each of which the build refused or
# mis-read after references stopped being expanded (#754):
#   * validation reading a reference's bindings through a SHARED frame (two
#     callers whose bindings have one key share the callee's frame);
#   * a makearray region whose value is a PARAMETER bound to an array-valued
#     reference (read through that reference's own view);
#   * an aggregate body with a literal output index (`output_idx: [1, "s"]`);
#   * an elementwise array observed (`K = 1 + ze`) bound by name to an array
#     parameter (materialized, passed as an array);
#   * a parameterless template whose body is a literal table, read in a body
#     under the native emitter.
# Under both compilers the right-hand side must be bit for bit the build of the
# expanded document's, and no reference may be expanded.

using Test
using JSON3
using EarthSciAST
const _TC = EarthSciAST

_tc_d(p...) = Dict{String, Any}(p...)
_tc_op(o, a...; kw...) = _tc_d("op" => o, "args" => Any[a...], (String(k) => v for (k, v) in kw)...)
_tc_ix(a, s...) = _tc_op("index", a, s...)
_tc_ref(n; b...) = _tc_d(
    "op" => "apply_operator", "args" => Any[], "name" => n,
    "bindings" => _tc_d((String(k) => v for (k, v) in b)...)
)
_tc_tpl(params, body) = _tc_d("params" => Any[params...], "body" => body)
_tc_D(x) = _tc_d("op" => "D", "args" => Any[x], "wrt" => "t")

function _tc_doc(vars, eqs, templates, sets)
    return _tc_d(
        "esm" => "2.3.0", "metadata" => _tc_d("name" => "tc"),
        "index_sets" => _tc_d((k => _tc_d("kind" => "interval", "size" => n) for (k, n) in sets)...),
        "models" => _tc_d("M" => _tc_d("variables" => vars, "equations" => eqs, "operators" => templates))
    )
end
function _tc_path(doc)
    path = joinpath(mktempdir(), "doc.esm")
    write(path, JSON3.write(doc))
    return path
end
function _tc_du(path, compiler)
    (prob, c) = _TC.Internal.counting(() -> _TC.esm_problem(path, (0.0, 1.0); compiler = compiler))
    u = copy(prob.u0) .+ 0.01 .* (1:length(prob.u0))
    d = similar(u); fill!(d, NaN)
    prob.f!(d, u, prob.p, 0.3)
    return d, c
end
# Native, interpreter and the expanded document's native build agree bit for
# bit; the build expands nothing.
# `ref`: the document whose native build is the reference (default: the
# expanded document).
function _tc_check(doc; ref = nothing)
    path = _tc_path(doc)
    a, ca = _tc_du(path, :native)
    b, cb = _tc_du(path, :interpreter)
    exp = ref === nothing ?
        _tc_path(JSON3.read(JSON3.write(_TC.serialize_esm_file(_TC.expand_document(_TC.load_path(path)))), Dict{String, Any})) :
        _tc_path(ref)
    e, _ = _tc_du(exp, :native)
    @test all(isfinite, a)
    @test all(a .=== b)
    @test all(a .=== e)
    @test get(ca, :tpl_expanded, 0) == 0
    @test get(cb, :tpl_expanded, 0) == 0
    return a
end

@testset "a reference's bindings are read in its own caller's frame" begin
    # Q's frame is shared by V's and W's calls (their bindings have one key);
    # each call's binding names its own caller's parameter.
    T = _tc_d(
        "P" => _tc_tpl(["s"], _tc_op("*", "s", "s")),
        "E" => _tc_tpl(["kn"], _tc_op("+", "kn", 1)),
        "Q" => _tc_tpl(["s"], _tc_ref("P"; s = "s")),
        "V" => _tc_tpl(["j"], _tc_op("-", _tc_ref("Q"; s = _tc_ref("E"; kn = "j")), _tc_ref("Q"; s = _tc_ref("E"; kn = _tc_op("-", "j", 1))))),
        "W" => _tc_tpl(["k"], _tc_ref("Q"; s = _tc_ref("E"; kn = _tc_op("-", "k", 1)))),
    )
    vars = _tc_d(
        "y" => _tc_d("type" => "unknown", "default" => 1.0, "units" => "1"),
        "x" => _tc_d("type" => "unknown", "units" => "1"),
    )
    eqs = Any[
        _tc_d("lhs" => "x", "rhs" => _tc_op("+", _tc_ref("V"; j = 3), _tc_ref("W"; k = 3))),
        _tc_d("lhs" => _tc_D("y"), "rhs" => _tc_op("*", "x", "y")),
    ]
    doc = _tc_doc(vars, eqs, T, Dict{String, Int}())
    @test isempty(_TC.validate_structural(_TC.load_path(_tc_path(doc))))
    _tc_check(doc)
end

@testset "a makearray region whose value is a parameter bound to an array-valued reference" begin
    N = 8
    T = _tc_d(
        "interior" => _tc_tpl(
            ["u"], _tc_op(
                "faq", "u"; output_idx = Any["i"], ranges = _tc_d("i" => Any[2, N - 1]),
                expr = _tc_op("-", _tc_op("+", _tc_ix("u", _tc_op("-", "i", 1)), _tc_ix("u", _tc_op("+", "i", 1))), _tc_op("*", 2, _tc_ix("u", "i")))
            )
        ),
        "frame" => _tc_tpl(
            ["u", "inner"], _tc_d(
                "op" => "makearray", "args" => Any[],
                "regions" => Any[Any[Any[2, N - 1]], Any[Any[1, 1]], Any[Any[N, N]]],
                "values" => Any["inner", _tc_op("-", _tc_ix("u", 1)), _tc_op("-", _tc_ix("u", N))]
            )
        ),
        "op" => _tc_tpl(["u"], _tc_ref("frame"; u = "u", inner = _tc_ref("interior"; u = "u"))),
    )
    vars = _tc_d("u" => _tc_d("type" => "unknown", "shape" => Any["x"], "default" => 1.0))
    eqs = Any[_tc_d("lhs" => _tc_D("u"), "rhs" => _tc_ref("op"; u = "u"))]
    _tc_check(_tc_doc(vars, eqs, T, Dict("x" => N)))
end

@testset "an aggregate body with a literal output index" begin
    N, S = 6, 3
    T = _tc_d(
        "lap_s" => _tc_tpl(
            ["u"], _tc_d(
                "op" => "makearray", "args" => Any[],
                "regions" => Any[Any[Any[2, N], Any[1, S]], Any[Any[1, 1], Any[1, S]]],
                "values" => Any[
                    _tc_op(
                        "faq", "u"; output_idx = Any["i", "s"], ranges = _tc_d("i" => Any[2, N], "s" => _tc_d("from" => "tr")),
                        expr = _tc_op("-", _tc_ix("u", _tc_op("-", "i", 1), "s"), _tc_ix("u", "i", "s"))
                    ),
                    _tc_op(
                        "faq", "u"; output_idx = Any[1, "s"], ranges = _tc_d("s" => _tc_d("from" => "tr")),
                        expr = _tc_op("-", _tc_op("*", 0.5, _tc_ix("u", 1, "s")))
                    ),
                ]
            )
        ),
    )
    vars = _tc_d("u" => _tc_d("type" => "unknown", "shape" => Any["x", "tr"], "default" => 1.0))
    eqs = Any[_tc_d("lhs" => _tc_D("u"), "rhs" => _tc_ref("lap_s"; u = "u"))]
    _tc_check(_tc_doc(vars, eqs, T, Dict("x" => N, "tr" => S)))
end

@testset "an array argument with a literal output slot" begin
    T = _tc_d(
        "row" => _tc_tpl(
            ["u"], _tc_op(
                "faq", "u"; output_idx = Any[1, "s"], ranges = _tc_d("s" => [1, 3]),
                expr = _tc_ix("u", "s")
            )
        ),
        "sample" => _tc_tpl(["a", "s"], _tc_ix("a", 1, "s")),
    )
    vars = _tc_d("u" => _tc_d("type" => "unknown", "shape" => ["x"], "default" => 1.0))
    rhs = _tc_op(
        "faq"; output_idx = ["i"], ranges = _tc_d("i" => [1, 3]),
        expr = _tc_ref("sample"; a = _tc_ref("row"; u = "u"), s = "i")
    )
    eqs = [_tc_d("lhs" => _tc_D("u"), "rhs" => rhs)]
    path = _tc_path(_tc_doc(vars, eqs, T, Dict("x" => 3)))
    @test first(_tc_du(path, :native)) == first(_tc_du(path, :interpreter)) == [1.01, 1.02, 1.03]
end

@testset "a buffered nested FAQ exposes its forward scan" begin
    T = _tc_d(
        "prefix" => _tc_tpl(
            ["u"], _tc_op(
                "faq", "u"; output_idx = ["i"], ranges = _tc_d("i" => [1, 4]),
                expr = _tc_op(
                    "faq", "u"; output_idx = [], ranges = _tc_d("j" => [1, 4]),
                    filter = _tc_op("<=", "j", "i"), expr = _tc_ix("u", "j"), reduce = "+"
                )
            )
        ),
        "sample" => _tc_tpl(["a", "s"], _tc_ix("a", "s")),
    )
    vars = _tc_d("u" => _tc_d("type" => "unknown", "shape" => ["x"], "default" => 1.0))
    rhs = _tc_op(
        "faq"; output_idx = ["i"], ranges = _tc_d("i" => [1, 4]),
        expr = _tc_ref("sample"; a = _tc_ref("prefix"; u = "u"), s = "i")
    )
    doc = _tc_doc(vars, [_tc_d("lhs" => _tc_D("u"), "rhs" => rhs)], T, Dict("x" => 4))
    for (comparison, expected, scans) in (
            ("<=", [1.0e16, 0.0, 1.0, 1.0], 1),
            ("<", [0.0, 1.0e16, 0.0, 1.0], 0),
            (">=", [1.0, -1.0e16, 1.0, 0.0], 0),
        )
        T["prefix"]["body"]["expr"]["filter"]["op"] = comparison
        build = _TC.Internal.build(_TC.load_document(doc))
        u = [1.0e16, -1.0e16, 1.0, 0.0]
        du = similar(u)
        build.f!(du, u, build.p, 0.0)
        @test du == expected
        @test build.report.stats.n_scan_folds == scans
    end
end

@testset "a buffered nested FAQ scans from centres to nodes" begin
    T = _tc_d(
        "prefix" => _tc_tpl(
            ["u"], _tc_op(
                "faq", "u"; output_idx = ["i"], ranges = _tc_d("i" => _tc_d("from" => "nodes")),
                expr = _tc_op(
                    "faq", "u"; output_idx = [], ranges = _tc_d("j" => _tc_d("from" => "centres")),
                    filter = _tc_op("<", "j", "i"), expr = _tc_ix("u", "j"), reduce = "+"
                )
            )
        ),
        "sample" => _tc_tpl(["a", "s"], _tc_ix("a", "s")),
    )
    vars = _tc_d(
        "u" => _tc_d("type" => "unknown", "shape" => ["centres"], "default" => 1.0),
        "p" => _tc_d("type" => "unknown", "shape" => ["nodes"], "default" => 0.0),
    )
    rhs = _tc_op(
        "faq"; output_idx = ["i"], ranges = _tc_d("i" => _tc_d("from" => "nodes")),
        expr = _tc_ref("sample"; a = _tc_ref("prefix"; u = "u"), s = "i")
    )
    eqs = [_tc_d("lhs" => _tc_D("u"), "rhs" => 0.0), _tc_d("lhs" => _tc_D("p"), "rhs" => rhs)]
    doc = _tc_doc(vars, eqs, T, Dict("centres" => 3, "nodes" => 4))
    inner = T["prefix"]["body"]["expr"]
    for (cmp, a, b) in (("<", "j", "i"), (">", "i", "j")),
            centres in (_tc_d("from" => "centres"), [1, 1, 3])
        inner["filter"] = _tc_op(cmp, a, b)
        inner["ranges"]["j"] = centres
        build = _TC.Internal.build(_TC.load_document(doc))
        u = copy(build.u0)
        u[[build.var_map["M.u[$j]"] for j in 1:3]] .= [1.0e16, -1.0e16, 1.0]
        du = similar(u)
        build.f!(du, u, build.p, 0.0)
        @test [du[build.var_map["M.p[$i]"]] for i in 1:4] == [0.0, 1.0e16, 0.0, 1.0]
        @test build.report.stats.n_scan_folds == 1
    end
    @testset "scalar Boolean prefix" begin
        inner["filter"] = _tc_op("<", "j", "i")
        inner["ranges"]["j"] = _tc_d("from" => "centres")
        delete!(inner, "reduce")
        inner["semiring"] = "bool_and_or"
        for compiler in (:native, :interpreter)
            build = _TC.Internal.build(_TC.load_document(doc); compiler)
            u = copy(build.u0)
            u[[build.var_map["M.u[$j]"] for j in 1:3]] .= [0.0, -2.0, 0.0]
            du = similar(u)
            build.f!(du, u, build.p, 0.0)
            @test [du[build.var_map["M.p[$i]"]] for i in 1:4] == [0.0, 0.0, 1.0, 1.0]
            @test build.report.stats.n_scan_folds == 0
        end
    end
end

@testset "whole-array call buffers follow RHS reachability" begin
    T = _tc_d(
        "total" => _tc_tpl(
            ["a"], _tc_op(
                "faq", "a"; output_idx = [], ranges = _tc_d("j" => [1, 3]),
                expr = _tc_ix("a", "j"), reduce = "+"
            )
        ),
    )
    vars = _tc_d(
        "u" => _tc_d("type" => "unknown", "shape" => ["x"], "default" => 1.0),
        "a" => _tc_d("type" => "unknown", "shape" => ["x"]),
        "diagnostic" => _tc_d("type" => "unknown"),
    )
    density = _tc_op(
        "faq", "u"; output_idx = ["i"],
        ranges = _tc_d("i" => [1, 3], "j" => [1, 3]), reduce = "+",
        expr = _tc_op("exp", _tc_op("-", _tc_op("^", _tc_op("-", _tc_ix("u", "i"), _tc_ix("u", "j")), 2)))
    )
    eqs = [
        _tc_d("lhs" => "a", "rhs" => density),
        _tc_d("lhs" => "diagnostic", "rhs" => _tc_ref("total"; a = "a")),
        _tc_d("lhs" => _tc_D("u"), "rhs" => _tc_op("-", "u")),
    ]
    doc = _tc_doc(vars, eqs, T, Dict("x" => 3))
    for (rhs, fills, expected) in ((_tc_op("-", "u"), 0, -1.0), ("diagnostic", 1, 9.0))
        eqs[3]["rhs"] = rhs
        path = _tc_path(doc)
        for compiler in (:native, :interpreter)
            prob = _TC.esm_problem(path, (0.0, 1.0); compiler)
            du = similar(prob.u0)
            prob.f!(du, prob.u0, prob.p, 0.0)
            @test du == fill(expected, 3)
            @test prob.build.products.stats.n_mat_array_obs == fills
            @test _TC.observed_field(prob, "diagnostic"; u = prob.u0, t = 0.0) == 9.0
        end
    end
end

@testset "an elementwise array observed bound by name to an array parameter" begin
    N = 7
    T = _tc_d(
        "edges" => _tc_tpl(
            String[], _tc_op(
                "faq"; output_idx = Any["k"], ranges = _tc_d("k" => _tc_d("from" => "xn")),
                expr = _tc_op("/", _tc_op("-", "k", 1), N)
            )
        ),
        # K on the N + 1 edges, read at both edges of cell i.
        "edge_mean" => _tc_tpl(
            ["u", "K"], _tc_op(
                "faq", "u", "K"; output_idx = Any["i"], ranges = _tc_d("i" => _tc_d("from" => "x")),
                expr = _tc_op("*", _tc_op("+", _tc_ix("K", "i"), _tc_ix("K", _tc_op("+", "i", 1))), _tc_ix("u", "i"))
            )
        ),
    )
    vars = _tc_d(
        "u" => _tc_d("type" => "unknown", "shape" => Any["x"], "default" => 1.0),
        "ze" => _tc_d("type" => "unknown", "shape" => Any["xn"]),
        "K" => _tc_d("type" => "unknown", "shape" => Any["xn"]),
    )
    eqs = Any[
        _tc_d("lhs" => "ze", "rhs" => _tc_ref("edges")),
        _tc_d("lhs" => "K", "rhs" => _tc_op("+", 1.0, "ze")),
        _tc_d("lhs" => _tc_D("u"), "rhs" => _tc_ref("edge_mean"; u = "u", K = "K")),
    ]
    path = _tc_path(_tc_doc(vars, eqs, T, Dict("x" => N, "xn" => N + 1)))
    a, ca = _tc_du(path, :native)
    b, cb = _tc_du(path, :interpreter)
    @test all(a .=== b)
    @test get(ca, :tpl_expanded, 0) == 0 && get(cb, :tpl_expanded, 0) == 0
    # The right-hand side in closed form, K[k] = 1 + (k - 1) / N.
    u = 1.0 .+ 0.01 .* (1:N)
    K = [1.0 + (k - 1) / N for k in 1:(N + 1)]
    @test isapprox(a, [(K[i] + K[i + 1]) * u[i] for i in 1:N]; rtol = 1.0e-14)
    # K is not folded into its reader (the reference would receive `1 + ze`,
    # an expression it cannot pass as an array): its definition is the
    # producer it denotes, materialized and passed by name.
    model = _TC.load_path(path).models["M"]
    eqs_t = _TC.Equation[_TC.Equation(_TC.expression_from_json(e["lhs"]), _TC.expression_from_json(e["rhs"])) for e in eqs]
    out, folded = _TC._fold_elementwise_array_observeds(eqs_t, model)
    @test !("K" in folded)
    kd = only(e.rhs for e in out if e.lhs isa _TC.VarExpr && e.lhs.name == "K")
    @test kd isa _TC.OpExpr && kd.op == "faq" && kd.output_idx !== nothing && length(kd.output_idx) == 1
end

@testset "a literal table template read in a body (native emitter)" begin
    N = 5
    T = _tc_d(
        "table" => _tc_tpl(String[], _tc_op("const"; value = Any[Any[1.0, 2.0], Any[-1.0, 0.5], Any[0.25, 3.0]])),
        "mix" => _tc_tpl(
            ["r"], _tc_op(
                "faq", "r"; output_idx = Any["t", "i"], ranges = _tc_d("t" => _tc_d("from" => "tt"), "i" => _tc_d("from" => "x")),
                expr = _tc_op("+", _tc_ix(_tc_ref("table"), "t", 1), _tc_op("*", _tc_ix(_tc_ref("table"), "t", 2), _tc_ix("r", "i")))
            )
        ),
    )
    vars = _tc_d(
        "r" => _tc_d("type" => "unknown", "shape" => Any["x"]),
        "m" => _tc_d("type" => "unknown", "shape" => Any["tt", "x"]),
        "u" => _tc_d("type" => "unknown", "shape" => Any["tt", "x"], "default" => 1.0),
    )
    eqs = Any[
        _tc_d("lhs" => "r", "rhs" => _tc_op("faq"; output_idx = Any["i"], ranges = _tc_d("i" => _tc_d("from" => "x")), expr = _tc_op("*", 0.1, "i"))),
        _tc_d("lhs" => "m", "rhs" => _tc_ref("mix"; r = "r")),
        _tc_d(
            "lhs" => _tc_D("u"), "rhs" => _tc_op(
                "faq", "u", "m"; output_idx = Any["t", "i"],
                ranges = _tc_d("t" => _tc_d("from" => "tt"), "i" => _tc_d("from" => "x")),
                expr = _tc_op("*", _tc_ix("m", "t", "i"), _tc_ix("u", "t", "i"))
            )
        ),
    ]
    _tc_check(_tc_doc(vars, eqs, T, Dict("x" => N, "tt" => 3)))
end

# The edge-mean flux of the testset above, `(K[i] + K[i + 1]) * u[i]`, with K
# defined by `eqs`: native and interpreter agree bit for bit, match the closed
# form for the edge values `K`, and expand nothing. Returns the model's fold.
function _tc_edge_case(vars, eqs, T, K)
    N = length(K) - 1
    path = _tc_path(_tc_doc(vars, eqs, T, Dict("x" => N, "xn" => N + 1)))
    a, ca = _tc_du(path, :native)
    b, cb = _tc_du(path, :interpreter)
    @test all(a .=== b)
    @test get(ca, :tpl_expanded, 0) == 0 && get(cb, :tpl_expanded, 0) == 0
    u = 1.0 .+ 0.01 .* (1:N)
    @test isapprox(a, [(K[i] + K[i + 1]) * u[i] for i in 1:N]; rtol = 1.0e-14)
    model = _TC.load_path(path).models["M"]
    eqs_t = _TC.Equation[_TC.Equation(_TC.expression_from_json(e["lhs"]), _TC.expression_from_json(e["rhs"])) for e in eqs]
    return _TC._fold_elementwise_array_observeds(eqs_t, model)
end
_tc_edge_mean(params) = _tc_tpl(
    params, _tc_op(
        "faq", "u", "K"; output_idx = Any["i"], ranges = _tc_d("i" => _tc_d("from" => "x")),
        expr = _tc_op("*", _tc_op("+", _tc_ix("K", "i"), _tc_ix("K", _tc_op("+", "i", 1))), _tc_ix("u", "i"))
    )
)
_tc_edges(N) = _tc_tpl(
    String[], _tc_op(
        "faq"; output_idx = Any["k"], ranges = _tc_d("k" => _tc_d("from" => "xn")),
        expr = _tc_op("/", _tc_op("-", "k", 1), N)
    )
)
_tc_arr(sh...) = _tc_d("type" => "unknown", "shape" => Any[sh...])
_tc_def(out, name) = only(e.rhs for e in out if e.lhs isa _TC.VarExpr && e.lhs.name == name)

@testset "an elementwise array observed a body reads as an implicit name" begin
    # `flux` declares only `u`; `K` is a name its body reads from the caller.
    N = 7
    T = _tc_d("edges" => _tc_edges(N), "flux" => _tc_edge_mean(["u"]))
    vars = _tc_d("u" => _tc_d("type" => "unknown", "shape" => Any["x"], "default" => 1.0), "ze" => _tc_arr("xn"), "K" => _tc_arr("xn"))
    eqs = Any[
        _tc_d("lhs" => "ze", "rhs" => _tc_ref("edges")),
        _tc_d("lhs" => "K", "rhs" => _tc_op("+", 1.0, "ze")),
        _tc_d("lhs" => _tc_D("u"), "rhs" => _tc_ref("flux"; u = "u")),
    ]
    _tc_edge_case(vars, eqs, T, [1.0 + (k - 1) / N for k in 1:(N + 1)])
end

@testset "a scalar or aliased array observed bound by name to an array parameter" begin
    N = 7
    T = _tc_d("edges" => _tc_edges(N), "edge_mean" => _tc_edge_mean(["u", "K"]))
    u = "u" => _tc_d("type" => "unknown", "shape" => Any["x"], "default" => 1.0)
    D = _tc_d("lhs" => _tc_D("u"), "rhs" => _tc_ref("edge_mean"; u = "u", K = "K"))
    # A number, replicated over K's declared shape.
    out, folded = _tc_edge_case(_tc_d(u, "K" => _tc_arr("xn")), Any[_tc_d("lhs" => "K", "rhs" => 1.5), D], T, fill(1.5, N + 1))
    @test !("K" in folded)
    @test _tc_def(out, "K") isa _TC.OpExpr && _tc_def(out, "K").op == "faq"
    # A scalar parameter, replicated likewise.
    vars = _tc_d(u, "K" => _tc_arr("xn"), "c" => _tc_d("type" => "parameter", "default" => 0.5))
    out, folded = _tc_edge_case(vars, Any[_tc_d("lhs" => "K", "rhs" => "c"), D], T, fill(0.5, N + 1))
    @test !("K" in folded)
    # An alias of a stored elementwise observed reads it.
    vars = _tc_d(u, "K" => _tc_arr("xn"), "ze" => _tc_arr("xn"), "zz" => _tc_arr("xn"))
    eqs = Any[
        _tc_d("lhs" => "zz", "rhs" => _tc_ref("edges")),
        _tc_d("lhs" => "ze", "rhs" => _tc_op("+", 1.0, "zz")),
        _tc_d("lhs" => "K", "rhs" => "ze"), D,
    ]
    out, folded = _tc_edge_case(vars, eqs, T, [1.0 + (k - 1) / N for k in 1:(N + 1)])
    @test isempty(folded)
    @test "ze" in _TC.free_variables(_tc_def(out, "K"))
end

@testset "a bound array observed whose definition reads another elementwise one" begin
    # K and `ze` are both lifted to the producers they denote, and K reads `ze`.
    N = 7
    T = _tc_d("edges" => _tc_edges(N), "edge_mean" => _tc_edge_mean(["u", "K"]))
    vars = _tc_d(
        "u" => _tc_d("type" => "unknown", "shape" => Any["x"], "default" => 1.0),
        "K" => _tc_arr("xn"), "ze" => _tc_arr("xn"), "zz" => _tc_arr("xn"),
    )
    eqs = Any[
        _tc_d("lhs" => "zz", "rhs" => _tc_ref("edges")),
        _tc_d("lhs" => "ze", "rhs" => _tc_op("*", 2.0, "zz")),
        _tc_d("lhs" => "K", "rhs" => _tc_op("+", 1.0, "ze")),
        _tc_d("lhs" => _tc_D("u"), "rhs" => _tc_ref("edge_mean"; u = "u", K = "K")),
    ]
    out, folded = _tc_edge_case(vars, eqs, T, [1.0 + 2 * (k - 1) / N for k in 1:(N + 1)])
    @test isempty(folded)
    kd = _tc_def(out, "K")
    @test kd isa _TC.OpExpr && kd.op == "faq"
    @test [a.name for a in kd.args] == ["ze"]
end

@testset "makearray region values bound to nested region-value references" begin
    # `frame`'s interior region is its parameter `inner`; `wrap` is a
    # makearray whose one region is its parameter too. Each level's binding
    # is read through its own view, once.
    N = 8
    T = _tc_d(
        "interior" => _tc_tpl(
            ["u"], _tc_op(
                "faq", "u"; output_idx = Any["i"], ranges = _tc_d("i" => Any[2, N - 1]),
                expr = _tc_op("-", _tc_op("+", _tc_ix("u", _tc_op("-", "i", 1)), _tc_ix("u", _tc_op("+", "i", 1))), _tc_op("*", 2, _tc_ix("u", "i")))
            )
        ),
        "wrap" => _tc_tpl(
            ["inner"], _tc_d(
                "op" => "makearray", "args" => Any[], "regions" => Any[Any[Any[2, N - 1]]], "values" => Any["inner"]
            )
        ),
        "frame" => _tc_tpl(
            ["u", "inner"], _tc_d(
                "op" => "makearray", "args" => Any[],
                "regions" => Any[Any[Any[2, N - 1]], Any[Any[1, 1]], Any[Any[N, N]]],
                "values" => Any["inner", _tc_op("-", _tc_ix("u", 1)), _tc_op("-", _tc_ix("u", N))]
            )
        ),
        "op" => _tc_tpl(["u"], _tc_ref("frame"; u = "u", inner = _tc_ref("wrap"; inner = _tc_ref("wrap"; inner = _tc_ref("interior"; u = "u"))))),
    )
    vars = _tc_d("u" => _tc_d("type" => "unknown", "shape" => Any["x"], "default" => 1.0))
    # Through the nested template, and bound directly in the model.
    _tc_check(_tc_doc(vars, Any[_tc_d("lhs" => _tc_D("u"), "rhs" => _tc_ref("op"; u = "u"))], T, Dict("x" => N)))
    direct = _tc_ref("frame"; u = "u", inner = _tc_ref("wrap"; inner = _tc_ref("wrap"; inner = _tc_ref("interior"; u = "u"))))
    _tc_check(_tc_doc(vars, Any[_tc_d("lhs" => _tc_D("u"), "rhs" => direct)], T, Dict("x" => N)))
end

# The cases below are the shapes behind EarthSciDiscretizations' julia
# conformance failures after references became calls: an indirect read through
# a connectivity table (divergence/gradient/laplacian_mpas), an elementwise
# operator over makearray frames (levelset_weno5_eno1_2d_bump_mms), a cellwise
# variant holding a whole-array prefix sum (integral_column_*), and a reference
# carrying a whole causal sweep (plume_column_trapezoidal).

@testset "an array argument read only inside another read's subscript" begin
    # `perm` is read only in the subscript of `u`'s read, which stays in the
    # body (its subscript is no lane subscript). Its own read `perm[i]` is a
    # lane; before, it was neither a lane nor an array argument, and the body
    # read the bare parameter.
    N = 6
    T = _tc_d(
        "gather" => _tc_tpl(
            ["u", "perm", "w"],
            _tc_op("*", _tc_ix("w", "i"), _tc_ix("u", _tc_ix("perm", "i")))
        ),
    )
    vars = _tc_d(
        "u" => _tc_d("type" => "unknown", "shape" => Any["x"], "default" => 1.0),
        "perm" => _tc_d("type" => "parameter", "shape" => Any["x"], "default" => Any[(k % N) + 1 for k in 1:N]),
        "w" => _tc_d("type" => "parameter", "shape" => Any["x"], "default" => Any[0.5 + k for k in 1:N]),
    )
    rhs = _tc_op(
        "faq"; output_idx = Any["i"], ranges = _tc_d("i" => _tc_d("from" => "x")),
        expr = _tc_op("-", _tc_ref("gather"; u = "u", perm = "perm", w = "w"))
    )
    eqs = Any[_tc_d("lhs" => _tc_D("u"), "rhs" => rhs)]
    a = _tc_check(_tc_doc(vars, eqs, T, Dict("x" => N)))
    u = 1.0 .+ 0.01 .* (1:N)
    @test a == [-(0.5 + i) * u[(i % N) + 1] for i in 1:N]
end

@testset "an elementwise operator over whole-array references" begin
    # `norm`'s body is `sqrt(dx(u)^2 + dy(u)^2)`, each operand a makearray
    # frame: the reference is read through a view that keeps the operators
    # over the frames' views, each frame's interior a parameter bound to a
    # stencil over a box that does not start at 1.
    N = 7
    frame(d) = _tc_tpl(
        ["u", "inner"], _tc_d(
            "op" => "makearray", "args" => Any[],
            "regions" => Any[Any[Any[2, N - 1]], Any[Any[1, 1]], Any[Any[N, N]]],
            "values" => Any["inner", _tc_op("*", d, _tc_ix("u", 1)), _tc_op("*", d, _tc_ix("u", N))]
        )
    )
    T = _tc_d(
        "interior" => _tc_tpl(
            ["u", "c"], _tc_op(
                "faq", "u"; output_idx = Any["i"], ranges = _tc_d("i" => Any[2, N - 1]),
                expr = _tc_op("*", "c", _tc_op("-", _tc_ix("u", _tc_op("+", "i", 1)), _tc_ix("u", _tc_op("-", "i", 1))))
            )
        ),
        "fx" => frame(0.25), "fy" => frame(-0.5),
        "norm" => _tc_tpl(
            ["u"], _tc_op(
                "sqrt", _tc_op(
                    "+",
                    _tc_op("^", _tc_ref("fx"; u = "u", inner = _tc_ref("interior"; u = "u", c = 0.5)), 2),
                    _tc_op("^", _tc_ref("fy"; u = "u", inner = _tc_ref("interior"; u = "u", c = 2.0)), 2)
                )
            )
        ),
    )
    vars = _tc_d("u" => _tc_d("type" => "unknown", "shape" => Any["x"], "default" => 1.0))
    eqs = Any[_tc_d("lhs" => _tc_D("u"), "rhs" => _tc_op("-", 1.0, _tc_ref("norm"; u = "u")))]
    a = _tc_check(_tc_doc(vars, eqs, T, Dict("x" => N)))
    u = 1.0 .+ 0.01 .* (1:N)
    gx = [i == 1 ? 0.25 * u[1] : i == N ? 0.25 * u[N] : 0.5 * (u[i + 1] - u[i - 1]) for i in 1:N]
    gy = [i == 1 ? -0.5 * u[1] : i == N ? -0.5 * u[N] : 2.0 * (u[i + 1] - u[i - 1]) for i in 1:N]
    @test isapprox(a, 1.0 .- sqrt.(gx .^ 2 .+ gy .^ 2); rtol = 1.0e-14)

    # Preparing `2 * plain(u)` lifts it to a faq inside the template. Its
    # authored `*` still supplies the syntax for the view's parts.
    T["plain"] = _tc_tpl(
        ["u"], _tc_op("faq"; output_idx = Any["i"], ranges = _tc_d("i" => _tc_d("from" => "x")), expr = _tc_ix("u", "i"))
    )
    offset = _tc_op("makearray"; regions = Any[Any[Any[1, N]]], values = Any[3.0])
    T["mixed"] = _tc_tpl(["u"], _tc_op("+", _tc_op("*", 2, _tc_ref("plain"; u = "u")), offset))
    eqs = Any[_tc_d("lhs" => _tc_D("u"), "rhs" => _tc_op("-", _tc_ref("mixed"; u = "u")))]
    @test isapprox(_tc_check(_tc_doc(vars, eqs, T, Dict("x" => N))), -(2 .* u .+ 3.0); rtol = 1.0e-14)
end

@testset "a cellwise variant holding a whole-array prefix sum" begin
    # `cum(f) = prefix(f) + 0.5 f dz`: `f` is read whole (prefix's operand)
    # and in a value position, so the lift makes `F = cum(f)` elementwise
    # and re-points it to `cum.cellwise1`, whose `prefix(f)` is still the
    # whole array. Read at the cell by index-set name, F[k] is the prefix sum
    # below layer k plus the half layer, not the whole column's sum.
    N = 6
    T = _tc_d(
        "prefix" => _tc_tpl(
            ["f"], _tc_op(
                "faq", "f"; output_idx = Any["k"], reduce = "+",
                ranges = _tc_d("k" => _tc_d("from" => "lev"), "j" => _tc_d("from" => "lev")),
                filter = _tc_op("<", "j", "k"),
                expr = _tc_op("*", _tc_ix("f", "j"), _tc_ix("dz", "j"))
            )
        ),
        "cum" => _tc_tpl(["f"], _tc_op("+", _tc_ref("prefix"; f = "f"), _tc_op("*", 0.5, "f", "dz"))),
    )
    vars = _tc_d(
        "w" => _tc_d("type" => "unknown", "shape" => Any["lev"], "default" => 0.0),
        "f" => _tc_d("type" => "unknown", "shape" => Any["lev"]),
        "dz" => _tc_d("type" => "unknown", "shape" => Any["lev"]),
        "F" => _tc_d("type" => "unknown", "shape" => Any["lev"]),
    )
    cell(e) = _tc_op("faq"; output_idx = Any["i"], ranges = _tc_d("i" => _tc_d("from" => "lev")), expr = e)
    eqs = Any[
        _tc_d("lhs" => "f", "rhs" => cell(_tc_op("+", 1.0, _tc_op("*", 0.5, "i")))),
        _tc_d("lhs" => "dz", "rhs" => cell(_tc_op("/", "i", 10.0))),
        _tc_d("lhs" => "F", "rhs" => _tc_ref("cum"; f = "f")),
        _tc_d("lhs" => _tc_D("w"), "rhs" => "F"),
    ]
    f = [1.0 + 0.5 * i for i in 1:N]
    dz = [i / 10.0 for i in 1:N]
    expected = [sum(f[j] * dz[j] for j in 1:(k - 1); init = 0.0) + 0.5 * f[k] * dz[k] for k in 1:N]
    singleton = _tc_op("makearray"; regions = Any[Any[Any[1, 1]]], values = Any[3.0])
    T["biased"] = _tc_tpl(["f"], _tc_op("+", _tc_ref("cum"; f = "f"), singleton))
    shifted = _tc_op("faq"; output_idx = Any["j"], ranges = _tc_d("j" => Any[4, 4]), expr = "j")
    T["shifted"] = _tc_tpl(["f"], _tc_op("+", _tc_ref("cum"; f = "f"), shifted))
    for (rhs, bias) in (
            (_tc_ref("cum"; f = "f"), 0.0),
            (_tc_op("broadcast", _tc_ref("cum"; f = "f"), 2.0; fn = "+"), 2.0),
            (_tc_ref("biased"; f = "f"), 3.0),
            (_tc_ref("shifted"; f = "f"), 4.0),
        )
        eqs[3]["rhs"] = rhs
        path = _tc_path(_tc_doc(vars, eqs, T, Dict("lev" => N)))
        a, ca = _tc_du(path, :native)
        b, cb = _tc_du(path, :interpreter)
        @test all(a .=== b)
        @test get(ca, :tpl_expanded, 0) == 0 && get(cb, :tpl_expanded, 0) == 0
        @test isapprox(a, expected .+ bias; rtol = 1.0e-14)
    end
end

@testset "cell reads of views preserve shared operands" begin
    index_sets = Dict("lev" => _TC.IndexSet("interval"; size = 4))
    view = _TC.OpExpr("makearray", _TC.ASTExpr[]; regions = [[[1, 1]]], values = _TC.ASTExpr[_TC.NumExpr(2.0)])
    e = view
    depth = 12
    for _ in 1:depth
        e = _TC.OpExpr("+", _TC.ASTExpr[e, e])
    end
    f = _TC.OpExpr(
        "faq", _TC.ASTExpr[]; output_idx = Any["k"], ranges = _tc_d("k" => _TC.IndexSetRef("lev")), expr_body = e
    )
    cell = _TC._cell_read_producers(f, index_sets, Dict{String, Int}()).expr_body
    for _ in 1:depth
        @test cell.args[1] === cell.args[2]
        cell = cell.args[1]
    end
    @test cell.op == "index"
    @test cell.args[1] === view
    @test cell.args[2].value == 1
end

@testset "a reference carrying a whole causal sweep" begin
    # `sweep(phi0, src, phi)`'s body is one `faq` over `lev` whose term reads
    # `phi[k - 1]` through a nested reference's binding; the caller binds
    # `phi` bare to the variable it defines. The observed is one ordered
    # sweep whose term reads the sweep's own earlier cells; `step` stays a
    # call.
    N = 6
    T = _tc_d(
        "step" => _tc_tpl(["prev", "s"], _tc_op("+", _tc_op("*", 0.5, "prev"), "s")),
        "sweep" => _tc_tpl(
            ["phi0", "src", "phi"], _tc_op(
                "faq"; output_idx = Any["k"], ranges = _tc_d("k" => _tc_d("from" => "lev")),
                expr = _tc_op(
                    "ifelse", _tc_op("<=", "k", 1), "phi0",
                    _tc_ref("step"; prev = _tc_ix("phi", _tc_op("-", "k", 1)), s = _tc_ix("src", "k"))
                )
            )
        ),
    )
    vars = _tc_d(
        "w" => _tc_d("type" => "unknown", "shape" => Any["lev"], "default" => 0.0),
        "src" => _tc_d("type" => "parameter", "shape" => Any["lev"], "default" => Any[0.1 * k for k in 1:N]),
        "phi0" => _tc_d("type" => "parameter", "default" => 2.0),
        "phi" => _tc_d("type" => "unknown", "shape" => Any["lev"]),
    )
    eqs = Any[
        _tc_d("lhs" => "phi", "rhs" => _tc_ref("sweep"; phi0 = "phi0", src = "src", phi = "phi")),
        _tc_d("lhs" => _tc_D("w"), "rhs" => _tc_op("-", "phi", "w")),
    ]
    a = _tc_check(_tc_doc(vars, eqs, T, Dict("lev" => N)))
    phi = zeros(N)
    phi[1] = 2.0
    for k in 2:N
        phi[k] = 0.5 * phi[k - 1] + 0.1 * k
    end
    u = 0.01 .* (1:N)
    @test a == phi .- u
    insp = _TC.BuildInspection()
    _TC.esm_problem(_tc_path(_tc_doc(vars, eqs, T, Dict("lev" => N))), (0.0, 1.0); inspect = insp)
    @test endswith(only(insp.recurrences).var, "phi")

    # Move the lag inside the nested template. Its own guard keeps the
    # array read conditional, so the nested call cannot hoist it as a lane.
    T["step"] = _tc_tpl(
        ["phi", "k", "s"], _tc_op(
            "ifelse", _tc_op("<=", "k", 1), 0.0,
            _tc_op("+", _tc_op("*", 0.5, _tc_ix("phi", _tc_op("-", "k", 1))), "s")
        )
    )
    T["sweep"]["body"]["expr"]["args"][3] = _tc_ref("step"; phi = "phi", k = "k", s = _tc_ix("src", "k"))
    @test _tc_check(_tc_doc(vars, eqs, T, Dict("lev" => N))) == phi .- u
end

# `index(plus(v, a), i, c)` reads the element of the array the application denotes, with
# each argument read at the axes it names (esm-spec §9.6.11), and holds the call.
@testset "an index of an elementwise application over two axes" begin
    lev(l) = _tc_d(l => _tc_d("from" => "lev"))
    both = _tc_d("i" => _tc_d("from" => "lev"), "c" => _tc_d("from" => "col"))
    faq(out, ranges, e) = _tc_op("faq"; output_idx = Any[out...], ranges, expr = e)
    twice = faq(["k"], lev("k"), _tc_op("*", 2.0, _tc_ix("x", "k")))
    vars = _tc_d(
        "x" => _tc_d("type" => "unknown", "units" => "1", "shape" => ["lev"], "default" => 1.5),
        "m" => _tc_d("type" => "unknown", "units" => "1", "shape" => ["col", "lev"], "default" => 2.5)
    )
    defs = _tc_d(
        "plus" => _tc_tpl(["v", "a"], _tc_op("+", "v", "a")),
        "element" => _tc_tpl(["v", "a", "i", "c"], _tc_ix(_tc_ref("plus"; v = "v", a = "a"), "i", "c"))
    )
    doc(e) = _tc_doc(
        vars, [
            _tc_d("lhs" => _tc_D("x"), "rhs" => 0.0),
            _tc_d(
                "lhs" => faq(["c", "i"], both, _tc_D(_tc_ix("m", "c", "i"))),
                "rhs" => faq(["c", "i"], both, e)
            ),
        ], defs, ["lev" => 4, "col" => 3]
    )
    want = doc(_tc_op("+", _tc_op("*", 2.0, _tc_ix("x", "i")), _tc_ix("m", "c", "i")))
    _tc_check(doc(_tc_ix(_tc_ref("plus"; v = twice, a = "m"), "i", "c")); ref = want)
    _tc_check(doc(_tc_ref("element"; v = twice, a = "m", i = "i", c = "c")); ref = want)
end

@testset "positional extents of repeated operator calls" begin
    leaf = _tc_op("faq"; output_idx = ["k"], ranges = _tc_d("k" => [1, 3]), expr = "x")
    defs = _tc_d("f0" => _tc_tpl(["x"], leaf))
    for i in 1:24
        prev = _tc_ref("f$(i - 1)"; x = "x")
        defs["f$i"] = _tc_tpl(["x"], _tc_op("+", prev, prev))
    end
    r = _TC._BodyArrayReader(
        _TC._TplTable(defs), _TC._ElementwiseContext(defs), nothing, nothing,
        Dict(), Dict(), Dict(), IdDict()
    )
    call = _TC.expression_from_json(_tc_ref("f24"; x = 1))
    @test _TC._own_array_extents(r, call, r.shapes) == [3]
end

@testset "indexed applications respect parameter roles and scope" begin
    vars = _tc_d(
        "u" => _tc_d("type" => "unknown", "units" => "1", "shape" => ["lev"], "default" => 1.5),
        "a" => _tc_d("type" => "unknown", "units" => "1", "shape" => ["col"], "default" => 2.5),
        "y" => _tc_d("type" => "unknown", "units" => "1", "default" => 0.0)
    )
    defs = _tc_d(
        "second" => _tc_tpl(["v", "a"], _tc_ix(_tc_op("+", "v", "a"), 2)),
        "lookup" => _tc_tpl(["table", "i"], _tc_ix("table", "i")),
        "pick" => _tc_tpl(["table", "i"], _tc_ix(_tc_ref("lookup"; table = "table", i = "i"), 2))
    )
    doc(e) = _tc_doc(
        vars, [_tc_d("lhs" => _tc_D(v), "rhs" => v == "y" ? e : 0.0) for v in ["u", "a", "y"]],
        defs, ["lev" => 4, "col" => 3]
    )
    _tc_check(doc(_tc_ref("second"; v = "u", a = 3)); ref = doc(_tc_op("+", _tc_ix("u", 2), 3)))
    lookup = _tc_ref("lookup"; table = "a", i = _tc_op("floor", "u"))
    expected = doc(_tc_ix("a", _tc_op("floor", _tc_ix("u", 2))))
    _tc_check(doc(_tc_ix(lookup, 2)); ref = expected)
    _tc_check(doc(_tc_ref("pick"; table = "a", i = _tc_op("floor", "u"))); ref = expected)
end
