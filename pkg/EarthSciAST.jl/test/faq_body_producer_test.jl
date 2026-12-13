# An array producer (a `faq` with output indices) the author wrote in an
# elementwise position of a cell `faq`'s body is read at the cell, aligned by
# index-set name (esm-spec §4.3.1, §4.3.4): `faq(k, prefix + g[k])` is
# `prefix[k] + g[k]`. The native build used to fold such a producer to the sum
# over its whole range (a plausible wrong number, with `validate()` accepting
# the document) while the interpreter refused it. Both now read it at the cell,
# and one that does not say which element each cell reads is refused under
# both compilers, never folded.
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

function _fbp_doc(rhs; observed = true, extra_vars = Dict{String, Any}(), sets = Dict("lev" => _FBP_N))
    vars = Dict{String, Any}(
        "w" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 0.0),
        "f" => Dict("type" => "parameter", "shape" => ["lev"], "default" => _FBP_F),
        "g" => Dict("type" => "parameter", "shape" => ["lev"], "default" => _FBP_G),
    )
    merge!(vars, extra_vars)
    eqs = if observed
        vars["F"] = Dict("type" => "unknown", "shape" => ["lev"])
        Any[Dict("lhs" => "F", "rhs" => rhs), Dict("lhs" => jD("w"), "rhs" => "F")]
    else
        Any[Dict("lhs" => jD("w"), "rhs" => rhs)]
    end
    return jdoc(
        vars, eqs;
        index_sets = Dict(k => Dict("kind" => "interval", "size" => n) for (k, n) in sets)
    )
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

@testset "a nested array faq that names no element of the cell is refused, not folded" begin
    # In a node that contracts, a `[lev]` producer over its own symbol `m`
    # names neither `k` nor `j`; an anonymous producer (inline-interval
    # ranges) names no index set. The native build used to fold each to the
    # sum of its whole range (525 in every cell for the first).
    contracting = _fbp_faq(
        jop("*", _fbp_prefix(), jidx("f", "j")), ["k"], Dict("k" => _fbp_lev, "j" => _fbp_lev)
    )
    anonymous = _fbp_cell(
        jop(
            "+", _fbp_faq(
                jidx("f", "j"), ["m"], Dict("m" => [1, _FBP_N], "j" => [1, _FBP_N]);
                filter = jop("<=", "j", "m")
            ), jidx("g", "k")
        )
    )
    for rhs in (contracting, anonymous), compiler in (:native, :interpreter)
        err = caught(() -> esm_problem(_fbp_doc(rhs), (0.0, 1.0); compiler))
        @test err isa EarthSciAST.TreeWalkError
        @test err.code == "unevaluable_operator"
    end
end
