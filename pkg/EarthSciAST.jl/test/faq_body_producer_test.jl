# An array producer (a `faq` with output indices) the author wrote in an
# elementwise position of a cell `faq`'s body is read at the cell, aligned by
# index-set name (esm-spec §4.3.1, §4.3.4): `faq(k, prefix + g[k])` is
# `prefix[k] + g[k]`. The native build used to fold such a producer to the sum
# over its whole range (a plausible wrong number, with `validate()` accepting
# the document) while the interpreter refused it. Both now read it at the cell,
# and refuse one whose element the output indices do not identify.
using Test
include("testutils.jl")

const _FBP_N = 5
const _FBP_F = [1.0, 2.0, 3.0, 4.0, 5.0]
const _FBP_G = [10.0, 20.0, 30.0, 40.0, 50.0]

_fbp_lev = Dict("from" => "lev")
# A `faq` as an author writes one (no `semiring`: the default `+`).
_fbp_faq(body, oi, ranges; kw...) = delete!(jfaq(body, oi, ranges; kw...), "semiring")
# The inclusive prefix sum of `f` over `lev`, its output index `s`.
_fbp_prefix(s = "m") = _fbp_faq(
    jidx("f", "j"), [s], Dict(s => _fbp_lev, "j" => _fbp_lev);
    filter = jop("<=", "j", s)
)
_fbp_cell(body) = _fbp_faq(body, ["k"], Dict("k" => _fbp_lev))

function _fbp_doc(
        rhs; observed = true, extra_vars = Dict{String, Any}(), sets = Dict("lev" => _FBP_N),
        observed_lhs = "F", derivative_lhs = jD("w"), operators = nothing
    )
    vars = Dict{String, Any}(
        "w" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 0.0),
        "f" => Dict("type" => "parameter", "shape" => ["lev"], "default" => _FBP_F),
        "g" => Dict("type" => "parameter", "shape" => ["lev"], "default" => _FBP_G),
    )
    merge!(vars, extra_vars)
    eqs = if observed
        vars["F"] = Dict("type" => "unknown", "shape" => ["lev"])
        Any[Dict("lhs" => observed_lhs, "rhs" => rhs), Dict("lhs" => derivative_lhs, "rhs" => "F")]
    else
        Any[Dict("lhs" => derivative_lhs, "rhs" => rhs)]
    end
    doc = jdoc(
        vars, eqs;
        index_sets = Dict(k => Dict("kind" => "interval", "size" => n) for (k, n) in sets)
    )
    operators === nothing || (doc["models"]["M"]["operators"] = operators)
    return doc
end

function _fbp_rhs(doc, compiler)
    prob = esm_problem(doc, (0.0, 1.0); compiler)
    return rhs_du(prob.f!, copy(prob.u0), prob.p, 0.0)
end

# Native and interpreter agree bit for bit, and both equal `want`.
function _fbp_check(doc, want)
    @test EarthSciAST.validate(EarthSciAST.load_document(doc)).is_valid
    a = _fbp_rhs(doc, :native)
    @test a == want
    b = _fbp_rhs(doc, :interpreter)
    @test bitsame(a, b)
    return a
end

const _FBP_PREFIX_PLUS_G = cumsum(_FBP_F) .+ _FBP_G   # [11, 23, 36, 50, 65]

@testset "a producer in a cell faq's body is read at the cell" begin
    @testset "a prefix sum beside a gathered operand" begin
        # The whole-range fold gave 35 + g[k] in every cell.
        _fbp_check(_fbp_doc(_fbp_cell(jop("+", _fbp_prefix(), jidx("g", "k")))), _FBP_PREFIX_PLUS_G)
    end
    @testset "the producer rebinding the enclosing loop symbol" begin
        # Inside the producer `k` is its own output index; the read is at the
        # enclosing `k`.
        _fbp_check(_fbp_doc(_fbp_cell(jop("+", _fbp_prefix("k"), jidx("g", "k")))), _FBP_PREFIX_PLUS_G)
    end
    @testset "a map with nothing contracted" begin
        twice = _fbp_faq(jop("*", 2.0, jidx("f", "m")), ["m"], Dict("m" => _fbp_lev))
        _fbp_check(_fbp_doc(_fbp_cell(jop("+", twice, jidx("g", "k")))), 2 .* _FBP_F .+ _FBP_G)
    end
    @testset "under an elementary function, in a derivative's whole-array right-hand side" begin
        # `D(w) = faq(…)` with the producer under `exp`: the derivative lift
        # gathers the cell faq, whose body reads the producer at its cell.
        body = jop("*", jop("exp", jop("*", -0.1, _fbp_prefix())), jidx("g", "k"))
        _fbp_check(_fbp_doc(_fbp_cell(body); observed = false), exp.(-0.1 .* cumsum(_FBP_F)) .* _FBP_G)
    end
    @testset "in the filter" begin
        # `prefix[k] > 5` holds from the third level on.
        body = jidx("g", "k")
        cell = _fbp_faq(body, ["k"], Dict("k" => _fbp_lev); filter = jop(">", _fbp_prefix(), 5.0))
        _fbp_check(_fbp_doc(cell), [0.0, 0.0, 30.0, 40.0, 50.0])
    end
    @testset "aligned by index-set name in a two-axis cell" begin
        # A `[lev]` producer in a `[lev, col]` cell (`col` outer in the loop
        # order) replicates along `col`.
        nc = 3
        h = Dict("type" => "parameter", "shape" => ["lev", "col"], "default" => 0.0)
        two = _fbp_faq(
            jop("+", _fbp_prefix(), jidx("h", "k", "c")), ["k", "c"],
            Dict("k" => _fbp_lev, "c" => Dict("from" => "col"))
        )
        vars = Dict{String, Any}(
            "W" => Dict("type" => "unknown", "shape" => ["lev", "col"], "default" => 0.0),
            "f" => Dict("type" => "parameter", "shape" => ["lev"], "default" => _FBP_F),
            "h" => h,
        )
        doc = jdoc(
            vars, Any[Dict("lhs" => jD("W"), "rhs" => two)];
            index_sets = Dict(
                "lev" => Dict("kind" => "interval", "size" => _FBP_N),
                "col" => Dict("kind" => "interval", "size" => nc)
            )
        )
        a = _fbp_check(doc, repeat(cumsum(_FBP_F), nc))
        @test length(a) == _FBP_N * nc

        # The anonymous vector supplies its first axis and repeats along the
        # trailing axis. A singleton in that vector also repeats along lev.
        singleton = jop("makearray"; regions = [[[1, 1]]], values = [10.0])
        two["expr"] = jop("+", singleton, jidx("h", "k", "c"))
        _fbp_check(doc, fill(10.0, _FBP_N * nc))
    end
    @testset "over the enclosing node's own box, in a node that contracts" begin
        # `Σ_j (prefix[k] · f[j])`: the nested node is over the enclosing
        # node's output symbol `k`, so each term reads it at `k`.
        red = _fbp_faq(
            jop("*", _fbp_prefix("k"), jidx("f", "j")), ["k"], Dict("k" => _fbp_lev, "j" => _fbp_lev)
        )
        _fbp_check(_fbp_doc(red), cumsum(_FBP_F) .* sum(_FBP_F))
    end
end

@testset "positional broadcast inside a cell faq" begin
    singleton = jop("makearray"; regions = [[[1, 1]]], values = [10.0])
    _fbp_check(_fbp_doc(_fbp_cell(jop("+", singleton, jidx("g", "k")))), 10 .+ _FBP_G)

    for n in (1, _FBP_N)
        anonymous = _fbp_faq(jop("*", 2.0, "m"), ["m"], Dict("m" => [1, n]))
        rhs = _fbp_cell(jop("+", anonymous, jidx("g", "k")))
        want = (2 .* collect(1:n)) .+ _FBP_G
        _fbp_check(_fbp_doc(rhs), want)

        # The reference's view must have the same positional broadcast.
        ref = jop("apply_operator"; name = "anonymous", bindings = Dict())
        operators = Dict("anonymous" => Dict("params" => [], "body" => anonymous))
        rhs = _fbp_cell(jop("+", ref, jidx("g", "k")))
        _fbp_check(_fbp_doc(rhs; operators), want)
    end
end

@testset "whole-array RHS of an indexed observed definition" begin
    lhs = _fbp_faq(jidx("F", "k"), ["k"], Dict("k" => [1, _FBP_N]))
    rhs = jop("+", _fbp_prefix(), 1.0)
    _fbp_check(_fbp_doc(rhs; observed_lhs = lhs), cumsum(_FBP_F) .+ 1.0)
end

@testset "a named and an inline range can describe the same output box" begin
    lhs = _fbp_faq(jD(jidx("w", "k")), ["k"], Dict("k" => _fbp_lev))
    inner = _fbp_faq(
        jidx("f", "j"), ["k"], Dict("k" => [1, _FBP_N], "j" => _fbp_lev);
        filter = jop("<=", "j", "k")
    )
    rhs = jop("+", inner, jidx("g", "k"))
    _fbp_check(_fbp_doc(rhs; observed = false, derivative_lhs = lhs), _FBP_PREFIX_PLUS_G)
end

@testset "an unrelated contracted index does not obstruct name alignment" begin
    weights = Dict("type" => "parameter", "shape" => ["species"], "default" => [2.0, 3.0])
    rhs = _fbp_faq(
        jop("*", _fbp_prefix(), jidx("weights", "s")), ["k"],
        Dict("k" => _fbp_lev, "s" => Dict("from" => "species"))
    )
    _fbp_check(
        _fbp_doc(rhs; extra_vars = Dict("weights" => weights), sets = Dict("lev" => _FBP_N, "species" => 2)),
        5 .* cumsum(_FBP_F)
    )
end

@testset "binning coordinate materialized before the ODE build" begin
    # A one-axis observed with reduce=min is a setup coordinate seed. Use
    # only loop symbols so every input is available in the setup environment.
    # Exercise both a body that already needs general evaluation and one
    # whose new gather sends it there.
    inner(s) = _fbp_faq(jop("*", 2.0, s), [s], Dict(s => _fbp_lev))
    for (body, want) in (
            (jop("exp", inner("k")), exp.(2.0 .* (1:_FBP_N))),
            (jop("+", inner("m"), 1.0), 2.0 .* (1:_FBP_N) .+ 1.0),
        )
        rhs = _fbp_cell(body)
        rhs["reduce"] = "min"
        _fbp_check(_fbp_doc(rhs), want)
    end
end

@testset "a contracted index over the array's index set changes nothing" begin
    # Only the output index names the cell (esm-spec §4.3.1), whatever the
    # producer calls its own.
    for s in ("m", "k")
        contracting = _fbp_faq(
            jop("*", _fbp_prefix(s), jidx("f", "j")), ["k"], Dict("k" => _fbp_lev, "j" => _fbp_lev)
        )
        _fbp_check(_fbp_doc(contracting), cumsum(_FBP_F) .* sum(_FBP_F))
    end
end

@testset "an array the output indices do not place is refused" begin
    literal(v) = Dict("op" => "const", "args" => [], "value" => v)
    reduction(body) = _fbp_faq(body, [], Dict("j" => _fbp_lev))
    refused = [
        "faq_array_body" => reduction(jop("*", _fbp_prefix(), jidx("f", "j"))),
        "faq_array_body" => reduction(jop("*", literal([2.0]), jidx("f", "j"))),
        "faq_array_body" => _fbp_cell(jop("+", reduction(_fbp_prefix()), jidx("g", "k"))),
        "array_shape_mismatch" => _fbp_cell(jop("+", literal([1.0, 2.0]), jidx("g", "k"))),
    ]
    for (code, rhs) in refused, compiler in (:native, :interpreter)
        err = caught(() -> esm_problem(_fbp_doc(rhs), (0.0, 1.0); compiler))
        @test err isa EarthSciAST.TreeWalkError
        @test err.code == code
    end
end
