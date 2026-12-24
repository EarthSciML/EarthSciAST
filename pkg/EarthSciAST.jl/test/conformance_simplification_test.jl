# Conformance harness adapter: the simplification corpus. Contract
# (tests/conformance/simplification/README.md): run `simplify_expressions` on
# each manifest input and deep-compare the result to the committed golden as
# parsed JSON, and the count to `fired`; assert idempotency on the golden and
# input purity. Also builds each fixture with the pass on and off and checks
# the report, and checks that every rewrite is exact: the rewritten expression
# evaluates to the bits the original does at signed zeros, infinities, NaN and
# subnormal inputs (a NaN may differ only in sign and payload).

module ConformanceSimplificationTests

using Test
using JSON
using Random
using EarthSciAST
const EA = EarthSciAST

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const _TESTS_DIR = joinpath(TESTUTILS_REPO_ROOT, "tests")
const _MANIFEST_PATH = joinpath(_TESTS_DIR, "conformance", "simplification", "manifest.json")

# Order-insensitive (keys), numeric-by-value deep equality on parsed JSON.
_deep_eq(a::AbstractDict, b::AbstractDict) =
    Set(String.(keys(a))) == Set(String.(keys(b))) &&
    all(_deep_eq(a[k], b[String(k)]) for k in keys(a))
_deep_eq(a::AbstractVector, b::AbstractVector) =
    length(a) == length(b) && all(_deep_eq(x, y) for (x, y) in zip(a, b))
_deep_eq(a::Real, b::Real) = (a isa Bool) == (b isa Bool) && isequal(Float64(a), Float64(b))
_deep_eq(a, b) = isequal(a, b)

_record(prob) = only(r for r in compiler_report(prob).passes if r.name == "simplification")

# The pass's promise: the same bits, except a NaN's sign and payload.
_same(x::Float64, y::Float64) = (isnan(x) || isnan(y)) ? (isnan(x) && isnan(y)) : x === y

const _SPECIAL = [
    0.0, -0.0, 1.0, -1.0, 2.5, -3.0, 0.1, Inf, -Inf, NaN, 5.0e-324, -5.0e-324, 1.0e308, -1.0e308,
]

_evaluable(e) = !(e isa AbstractDict) ||
    (
    !(get(e, "op", "") in ("faq", "index", "apply_operator", "true", "false")) &&
        all(_evaluable, get(e, "args", Any[]))
)

# `expr` and its simplification evaluate to the same bits at every point of
# `values` for the names `a`, `b`, `c`.
function _check_exact(expr; values = _SPECIAL)
    simplified, _ = simplify_expressions(expr)
    names = ["a", "b", "c"]
    var_map = Dict(n => i for (i, n) in enumerate(names))
    compiled(x) = EA._compile(EA.expression_from_json(x), var_map, Set{Symbol}())
    original, rewritten = compiled(expr), compiled(simplified)
    ok = true
    for a in values, b in values, c in values
        u = [a, b, c]
        want = Float64(EA._eval_node(original, u, NamedTuple(), 0.0))
        got = Float64(EA._eval_node(rewritten, u, NamedTuple(), 0.0))
        if !_same(want, got)
            @warn "simplification changed a value" expr simplified u want got
            ok = false
            break
        end
    end
    return ok
end

function _random_expr(rng, depth)
    leaves = Any["a", "b", "c", 0, -0.0, 1, -1, 2, 0.5, 3.0]
    (depth == 0 || rand(rng) < 0.25) && return rand(rng, leaves)
    kind = rand(rng, ("neg", "neg", "+", "-", "*", "*", "/", "cmp", "abs", "not"))
    sub() = _random_expr(rng, depth - 1)
    op(o, args...) = Dict{String, Any}("op" => o, "args" => Any[args...])
    kind == "neg" && return op("-", sub())
    if kind in ("+", "-", "*")
        return op(kind, (sub() for _ in 1:rand(rng, (kind == "-" ? 2 : 1):4))...)
    end
    kind == "/" && return op("/", sub(), sub())
    kind == "abs" && return op("abs", sub())
    cmp = op(rand(rng, ("==", "!=", "<", "<=", ">", ">=")), sub(), sub())
    kind == "not" && return op("ifelse", op("not", cmp), sub(), sub())
    return op("ifelse", cmp, sub(), sub())
end

@testset "Conformance: simplification (manifest-driven)" begin
    manifest = JSON.parsefile(_MANIFEST_PATH)
    @test manifest["category"] == "simplification"
    @test !isempty(manifest["fixtures"])
    for fixture in vcat(manifest["fixtures"], manifest["json_only_fixtures"])
        id = String(fixture["id"])
        path = joinpath(_TESTS_DIR, String(fixture["input"]))
        fires = get(fixture, "fires", true) !== false
        @testset "$(id)" begin
            input = JSON.parsefile(path)
            pristine = deepcopy(input)
            out, fired = simplify_expressions(input)
            @test _deep_eq(input, pristine)
            if fires
                golden = JSON.parsefile(joinpath(_TESTS_DIR, String(fixture["golden"])))
                @test fired == fixture["fired"]
                @test _deep_eq(out, golden)
                again, refired = simplify_expressions(golden)
                @test refired == 0
                @test _deep_eq(again, golden)
            else
                @test fired == 0
                @test _deep_eq(out, input)
            end
        end
    end
    for fixture in manifest["fixtures"]
        path = joinpath(_TESTS_DIR, String(fixture["input"]))
        fires = get(fixture, "fires", true) !== false
        @testset "$(fixture["id"]) build report" begin
            on = esm_problem(path, (0.0, 1.0))
            names = [r.name for r in compiler_report(on).passes]
            @test findfirst(==("power_lowering"), names) < findfirst(==("simplification"), names)
            @test _record(on).ran && (_record(on).fired > 0) == fires
            off = esm_problem(path, (0.0, 1.0); passes = "simplification=off")
            @test !_record(off).ran && _record(off).fired == 0
        end
    end

    @testset "the fixture's rewrites are exact" begin
        doc = JSON.parsefile(joinpath(dirname(_MANIFEST_PATH), "fixtures", "forms.esm"))
        checked = 0
        for eq in doc["models"]["M"]["equations"]
            _evaluable(eq["rhs"]) || continue
            @test _check_exact(eq["rhs"])
            checked += 1
        end
        @test checked > 30
    end

    @testset "random rewrites are exact" begin
        rng = Random.MersenneTwister(20261222)
        values = [0.0, -0.0, 1.0, -2.0, Inf, -Inf, NaN, 5.0e-324]
        fired = 0
        for _ in 1:400
            expr = _random_expr(rng, 4)
            fired += simplify_expressions(expr)[2]
            @test _check_exact(expr; values)
        end
        @test fired > 400
    end

    @testset "integer literals beyond Int64" begin
        # The most negative integer has no integer negation: it negates to a float.
        m = typemin(Int64)
        @test simplify_expressions(Dict{String, Any}("op" => "-", "args" => Any[m]))[1] === 0x1p63
        cmp = Dict{String, Any}(
            "op" => "<", "args" => Any[Dict{String, Any}("op" => "-", "args" => Any["x"]), m]
        )
        @test simplify_expressions(cmp)[1]["args"][2] === 0x1p63
        # An exact integer product past Int64 folds to a float.
        @test EA._simp_exact_fold("*", 2^62, 4) === 0x1p64
        @test EA._simp_exact_fold("*", 2^20, 4) === 2^22
    end

    @testset "the value path keeps a shaped branch" begin
        expr = Dict{String, Any}("op" => "ifelse", "args" => Any[1, "a", "field"])
        out, fired = simplify_expressions(expr)
        @test fired == 0 && _deep_eq(out, expr)
        inside = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "expr" => expr,
            "output_idx" => Any[], "ranges" => Dict("i" => Any[1, 1])
        )
        @test simplify_expressions(inside)[1]["expr"] == "a"
    end

    @testset "a build agrees bit for bit with the pass off" begin
        neg(x) = Dict{String, Any}("op" => "-", "args" => Any[x])
        rhs = Dict{String, Any}(
            "op" => "+", "args" => Any[
                Dict{String, Any}("op" => "*", "args" => Any[neg("x"), neg("k")]),
                neg(neg(Dict{String, Any}("op" => "/", "args" => Any["x", 1]))),
                neg("x"),
            ]
        )
        doc = Dict(
            "esm" => "2.6.0",
            "metadata" => Dict("name" => "Simplified"),
            "models" => Dict(
                "M" => Dict(
                    "variables" => Dict(
                        "x" => Dict("type" => "unknown", "units" => "1", "default" => 1.0),
                        "k" => Dict("type" => "parameter", "units" => "1", "default" => 2.0),
                    ),
                    "equations" => [Dict("lhs" => Dict("op" => "D", "args" => ["x"], "wrt" => "t"), "rhs" => rhs)],
                )
            ),
        )
        for compiler in (:native, :interpreter)
            on = esm_problem(doc, (0.0, 1.0); compiler)
            off = esm_problem(doc, (0.0, 1.0); compiler, passes = "simplification=off")
            @test _record(on).fired >= 3
            u, du_on, du_off = copy(on.u0), similar(on.u0), similar(off.u0)
            for x in _SPECIAL
                u[1] = x
                on.f!(du_on, u, on.p, 0.0)
                off.f!(du_off, u, off.p, 0.0)
                @test _same(du_on[1], du_off[1])
            end
        end
    end
end

@testset "resolved JSON and declaration names" begin
    doc = JSON.parse(
        """
        {
          "esm": "2.6.0",
          "metadata": {"name": "NamedOp", "x_esd": {"op": "*", "args": [3, 1]}},
          "models": {"op": {"equations": [{"lhs": "y", "rhs": {"op": "*", "args": ["x", 1]}}]}}
        }
        """
    )
    out, fired = simplify_expressions(doc)
    @test fired == 1
    @test out["models"]["op"]["equations"][1]["rhs"] == "x"
    @test out["metadata"] == doc["metadata"]
    doc["models"]["op"]["operators"] = JSON.parse(
        """
        {"double": {"params": ["u"], "match": {"op": "*", "args": ["u", 1]},
                    "body": {"op": "*", "args": ["u", 2]}}}
        """
    )
    @test simplify_expressions(doc) == (doc, 0)
end

@testset "signed zero inside a scalar FAQ" begin
    doc = JSON.parse(
        """
        {
          "esm": "2.6.0", "metadata": {"name": "SignedZeroFAQ"},
          "models": {"M": {
            "variables": {"x": {"type": "unknown", "units": "1", "default": 1}},
            "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": {
              "op": "faq", "args": [], "ranges": {"i": [1, 1]}, "output_idx": [],
              "expr": {"op": "atan", "args": [{"op": "/", "args": [1, {
                "op": "ifelse", "args": [{"op": ">", "args": ["t", 0]}, 0.0, -0.0]
              }]}]}
            }}]
          }}
        }
        """
    )
    for passes in ("simplification=off", "simplification=on")
        prob = esm_problem(doc, (0.0, 1.0); compiler = :interpreter, passes)
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        @test du[1] == -Float64(pi) / 2
    end
end

@testset "a conditional subscript over loop symbols is decided" begin
    cell(c) = Dict{String, Any}("op" => "index", "args" => Any["u", "k", c])
    read(sub) = Dict{String, Any}(
        "op" => "index", "args" => Any[
            Dict{String, Any}(
                "op" => "makearray", "args" => Any[],
                "regions" => Any[Any[Any[1, 1]], Any[Any[2, 2]]],
                "values" => Any[cell(1), cell(2)]
            ),
            sub,
        ]
    )
    faq(expr) = Dict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => Any["k", "i"],
        "ranges" => Dict{String, Any}(
            "k" => Dict("from" => "lev"), "i" => Dict("from" => "comp")
        ),
        "expr" => expr
    )
    tru = Dict{String, Any}("op" => "true", "args" => Any[])
    sub(other) = Dict{String, Any}("op" => "ifelse", "args" => Any[tru, "i", other])
    document(s) = Dict{String, Any}(
        "esm" => "2.6.0", "metadata" => Dict("name" => "ScalarSubscript"),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => 3),
            "comp" => Dict("kind" => "interval", "size" => 2)
        ),
        "models" => Dict(
            "P" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["lev", "comp"], "default" => 1.0)
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => faq(
                            Dict{String, Any}(
                                "op" => "D", "wrt" => "t",
                                "args" => Any[Dict{String, Any}("op" => "index", "args" => Any["u", "k", "i"])]
                            )
                        ),
                        "rhs" => faq(Dict{String, Any}("op" => "*", "args" => Any[-0.5, read(s)])),
                    ),
                ]
            )
        )
    )
    doc = document(sub(1))
    out, fired = simplify_expressions(doc)
    @test fired == 1
    @test out["models"]["P"]["equations"][1]["rhs"]["expr"]["args"][2]["args"][2] == "i"
    # A name no enclosing node binds may be an array: kept.
    kept = document(sub("w"))
    out, fired = simplify_expressions(kept)
    @test fired == 0 && _deep_eq(out, kept)
    # Outside the faq, `i` is not a loop symbol.
    loose = Dict{String, Any}("op" => "index", "args" => Any["A", sub(1)])
    out, fired = simplify_expressions(loose)
    @test fired == 0 && _deep_eq(out, loose)
    # The builds decide it too. With the pass off the native tree walk
    # refuses the subscript: `true` is not a constant index.
    for compiler in (:native, :interpreter)
        prob = esm_problem(doc, (0.0, 1.0); compiler)
        @test _record(prob).fired > 0
        u = collect(1.0:length(prob.u0))
        du = similar(u)
        prob.f!(du, u, prob.p, 0.0)
        @test du == -0.5 .* u
    end
end

@testset "a rounded constant quotient can index a table" begin
    doc = JSON.parse(
        """
        {
          "esm": "2.6.0", "metadata": {"name": "RoundedConstantGather"},
          "models": {"M": {
            "variables": {"x": {"type": "unknown", "units": "1", "default": 1}},
            "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": {
              "op": "index", "args": [
                {"op": "const", "args": [], "value": [3, 7]},
                {"op": "floor", "args": [{"op": "/", "args": [1, 0.5]}]}
              ]
            }}]
          }}
        }
        """
    )
    prob = esm_problem(doc, (0.0, 1.0); compiler = :native)
    @test _record(prob).fired == 1
    du = similar(prob.u0)
    prob.f!(du, prob.u0, prob.p, 0.0)
    @test du == [7.0]
end

end # module
