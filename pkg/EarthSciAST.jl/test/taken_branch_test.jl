# The backend pass `taken_branch` (esm-libraries-spec §2.5.14, src/passes.jl):
# an emitted conditional (`ifelse`) evaluates only the operand its condition
# selects; switched off, it evaluates both operands and picks one, as the
# out-of-place form's `select` always does. The Rust binding's
# src/simulate_array/tape/taken_branch_tests.rs runs the same array model.
#
# Pinned here:
#   * the right-hand side is the same bits with the pass on and off, and the
#     same as the interpreter's, on a model with nested conditionals, a value
#     shared by both operands, an operand no cell takes, one every cell takes,
#     cells that take different operands, and discarded operands that would be
#     NaN or would raise `DomainError` in Julia (`log`, `sqrt`, `asin` and
#     `log10` of a value outside their domain, a negative number to a
#     fractional power); through the whole-domain right-hand side, its
#     Jacobian (dual numbers), and a cell program;
#   * a discarded operand that reads a constant table out of its range raises
#     nothing with the pass off, and a selected one raises as with it on;
#   * the off form is the select form: both operands evaluated, `Base.ifelse`
#     picks one;
#   * the report: on, the pass ran and counts the conditionals emitted to
#     evaluate only their taken operand; off, it did not run; the pass exists
#     for the in-place kernels only, so an out-of-place (`:xla`) build lists no
#     record of it.

using Test
using EarthSciAST
using ForwardDiff
include("testutils.jl")

const _TB = EarthSciAST
const _TB_NLEV = 7

_tb_bits(v) = reinterpret(UInt64, Float64(v))
_tb_same(a, b) = length(a) == length(b) && all(_tb_bits(a[i]) == _tb_bits(b[i]) for i in eachindex(a))

_tb_k() = Dict("k" => Dict("from" => "lev"))
_tb_faq(body) = Dict{String, Any}(
    "op" => "faq", "output_idx" => Any["k"], "args" => Any[], "ranges" => _tb_k(), "expr" => body
)
_tb_deq(v, rhs) = Dict("lhs" => _tb_faq(jD(jidx(v, "k"))), "rhs" => _tb_faq(rhs))

# Per level, with `s = exp(0.5 y)` read by both operands of the outer
# conditional:
#   D(x) = ifelse(x > 0, ifelse(y > 0, log(x) sqrt(y) + s^1.5, log(x) s + x^2.5),
#                 s y^3 - exp(x))
#     nested conditionals, a shared value, and `log(x)`, `x^2.5` and
#     `sqrt(y)`, which raise in Julia where the cell discards them;
#   D(y) = ifelse(x > 100, x^2.2 + log(y), ifelse(y > -100, exp(-x) (1 + y^2)^3 + 1, 0))
#     an operand no cell takes (and that raises where `y < 0`), and one every
#     cell takes.
function _tb_array_doc()
    x, y = jidx("x", "k"), jidx("y", "k")
    s = jop("exp", jop("*", 0.5, y))
    dx = jop(
        "ifelse", jop(">", x, 0.0),
        jop(
            "ifelse", jop(">", y, 0.0),
            jop("+", jop("*", jop("log", x), jop("sqrt", y)), jop("^", s, 1.5)),
            jop("+", jop("*", jop("log", x), s), jop("^", x, 2.5))
        ),
        jop("-", jop("*", s, jop("^", y, 3.0)), jop("exp", x))
    )
    dy = jop(
        "ifelse", jop(">", x, 100.0),
        jop("+", jop("^", x, 2.2), jop("log", y)),
        jop(
            "ifelse", jop(">", y, -100.0),
            jop("+", jop("*", jop("exp", jop("-", x)), jop("^", jop("+", 1.0, jop("^", y, 2.0)), 3.0)), 1.0),
            0.0
        )
    )
    var() = Dict{String, Any}("type" => "unknown", "units" => "1", "shape" => Any["lev"], "default" => 0.5)
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "taken_branch", "authors" => ["test"]),
        "index_sets" => Dict("lev" => Dict("kind" => "interval", "size" => _TB_NLEV)),
        "models" => Dict(
            "M" => Dict{String, Any}(
                "variables" => Dict("x" => var(), "y" => var()),
                "equations" => Any[_tb_deq("x", dx), _tb_deq("y", dy)]
            )
        )
    )
end

# Scalar equations, so the scalar units emit the conditionals:
#   D(a) = s ifelse(b > 0, sqrt(b) + log(a), asin(a) + log10(-b)),  s = exp(0.5 b)
#   D(b) = ifelse(a > 0, s^2, (-a)^0.5 + s)
function _tb_scalar_doc()
    s = jop("exp", jop("*", 0.5, "b"))
    da = jop(
        "*", s,
        jop(
            "ifelse", jop(">", "b", 0.0),
            jop("+", jop("sqrt", "b"), jop("log", "a")),
            jop("+", jop("asin", "a"), jop("log10", jop("-", "b")))
        )
    )
    db = jop("ifelse", jop(">", "a", 0.0), jop("^", s, 2.0), jop("+", jop("^", jop("-", "a"), 0.5), s))
    var() = Dict{String, Any}("type" => "unknown", "units" => "1", "default" => 0.5)
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "taken_branch_scalar", "authors" => ["test"]),
        "models" => Dict(
            "M" => Dict{String, Any}(
                "variables" => Dict("a" => var(), "b" => var()),
                "equations" => Any[
                    Dict("lhs" => jD("a"), "rhs" => da),
                    Dict("lhs" => jD("b"), "rhs" => db),
                ]
            )
        )
    )
end

# A conditional whose selected operand reads a constant table three levels up:
#   D(z) = ifelse(z > 0, tab[k + 3], -z)
# The read is outside the table at the top three levels, so a state with
# `z > 0` there is an error, and a state with `z <= 0` there is not.
function _tb_gather_doc()
    z = jidx("z", "k")
    tab = jconst([0.25k for k in 1:_TB_NLEV])
    dz = jop("ifelse", jop(">", z, 0.0), jidx(tab, jop("+", "k", 3)), jop("-", z))
    var() = Dict{String, Any}("type" => "unknown", "units" => "1", "shape" => Any["lev"], "default" => 0.5)
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "taken_branch_gather", "authors" => ["test"]),
        "index_sets" => Dict("lev" => Dict("kind" => "interval", "size" => _TB_NLEV)),
        "models" => Dict("M" => Dict{String, Any}("variables" => Dict("z" => var()), "equations" => Any[_tb_deq("z", dz)]))
    )
end

# A state from `vals` (variable name => value per index, or one value).
function _tb_state(prob, vals)
    u = zeros(Float64, length(prob.u0))
    for (k, slot) in prob.var_map
        m = match(r"^M\.(\w+)(?:\[(\d+)\])?$", k)
        m === nothing && continue
        v = vals[m.captures[1]]
        u[slot] = m.captures[2] === nothing ? v : v[parse(Int, m.captures[2])]
    end
    return u
end

function _tb_du(prob, u, t)
    du = fill(NaN, length(u))
    prob.f!(du, u, prob.p, t)
    return du
end

function _tb_jac(prob, u, t)
    return ForwardDiff.jacobian((du, v) -> prob.f!(du, v, prob.p, t), zeros(length(u)), u)
end

_tb_record(prob) = only(r for r in compiler_report(prob).passes if r.name == "taken_branch")

# x: positive and negative levels (mixed cells); y: positive, negative and
# zero, so each operand of the inner conditional is taken somewhere and
# discarded somewhere with an argument outside `log`'s or `sqrt`'s domain.
const _TB_ARRAY_STATES = (
    Dict("x" => [1.5, -0.5, 2.0, -3.0, 0.0, 0.75, -1.25], "y" => [0.5, 1.5, -0.5, -2.0, 1.0, -0.25, 0.0]),
    Dict("x" => fill(2.0, _TB_NLEV), "y" => [-1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0]),
    Dict("x" => fill(-2.0, _TB_NLEV), "y" => fill(-3.0, _TB_NLEV)),
)
# (a, b): each operand of `D(a)`'s conditional taken once, the other then
# outside `sqrt`'s / `log`'s or `asin`'s / `log10`'s domain; `D(b)` the same
# with `(-a)^0.5`.
const _TB_SCALAR_STATES = (
    Dict("a" => 2.0, "b" => 1.0),
    Dict("a" => 0.5, "b" => -1.0),
    Dict("a" => -0.5, "b" => -2.0),
)

@testset "taken_branch (§2.5.14)" begin
    @testset "the registry" begin
        p = only(p for p in optimization_passes() if p.name == "taken_branch")
        @test p.level === :backend && p.backends == (:native,)
        @test p.default_on && p.may_change === :nothing
        # It runs at kernel emission, after the document passes.
        names = [q.name for q in optimization_passes()]
        @test findfirst(==("taken_branch"), names) > findfirst(==("projection_pushdown"), names)
        # An out-of-place (`:xla`) build has no record of it, whatever the switch.
        for on in (true, false)
            plan = _TB._plan_with(_TB._plan_all(:xla, true, true); taken_branch = on)
            recs = _TB._backend_pass_records(_TB._BuildRecord(plan))
            @test !any(r -> r.name == "taken_branch", recs)
            @test any(r -> r.name == "count_fold", recs)
        end
    end

    @testset "the off form evaluates both operands and picks one" begin
        # ifelse(x > 0, log(x) + x^2.5, x), emitted as a template call body
        # reads it: `x` is the call's argument.
        arg = _TB._Node(_TB._NK_ARG, Symbol(""), 0.0, 1, Symbol(""), nothing, _TB._Node[])
        lit(v) = _TB._Node(_TB._NK_LITERAL, Symbol(""), v, 0, Symbol(""), nothing, _TB._Node[])
        opn(o, c...) = _TB._Node(_TB._NK_OP, o, 0.0, 0, Symbol(""), nothing, _TB._Node[c...])
        nd = opn(:ifelse, opn(:>, arg, lit(0.0)), opn(:+, opn(:log, arg), opn(:^, arg, lit(2.5))), arg)
        emit(on) = _TB._with_compiler_plan(_TB._plan_with(_TB._compiler_plan(:native); taken_branch = on)) do
            ctx = _TB._CGFunction(typemax(Int))
            _TB._cg_emit_op(ctx, _TB._CGCallCtx([:_cga1], Symbol[]), nd)
        end
        calls(ex, f) = ex isa Expr && (
            (ex.head === :call && (ex.args[1] == f || ex.args[1] == :(Base.$f))) ||
                any(a -> calls(a, f), ex.args)
        )
        lazy, eager = emit(true), emit(false)
        @test !calls(lazy, :ifelse)
        @test calls(eager, :ifelse) && calls(eager, :_ieee_log) && calls(eager, :_ieee_pow)
        flazy = Core.eval(_TB, :(_cga1 -> $lazy))
        feager = Core.eval(_TB, :(_cga1 -> $eager))
        for x in (2.0, 0.5, 0.0, -0.0, -1.0, -Inf, Inf, NaN)
            @test _tb_bits(Base.invokelatest(feager, x)) == _tb_bits(Base.invokelatest(flazy, x))
        end
    end

    @testset "$name: same bits on and off" for (name, doc, states) in (
            ("array", _tb_array_doc(), _TB_ARRAY_STATES),
            ("scalar", _tb_scalar_doc(), _TB_SCALAR_STATES),
        )
        on = esm_problem(doc, (0.0, 1.0))
        off = esm_problem(doc, (0.0, 1.0); passes = "taken_branch=off")
        ref = esm_problem(doc, (0.0, 1.0); compiler = :interpreter)
        @test on.var_map == off.var_map == ref.var_map

        ron, roff = _tb_record(on), _tb_record(off)
        @test ron.ran && ron.fired > 0
        @test !roff.ran && roff.fired == 0
        @test isempty(r for r in compiler_report(ref).passes if r.name == "taken_branch")

        for vals in states, t in (0.0, 1.5)
            u = _tb_state(on, vals)
            don = _tb_du(on, u, t)
            @test _tb_same(_tb_du(off, u, t), don)
            @test _tb_same(_tb_du(ref, u, t), don)
            @test _tb_same(_tb_jac(off, u, t), _tb_jac(on, u, t))
        end
    end

    @testset "cell program: same bits on and off" begin
        doc = _tb_array_doc()
        on = esm_problem(doc, (0.0, 1.0))
        off = esm_problem(doc, (0.0, 1.0); passes = "taken_branch=off")
        out = map((on, off)) do prob
            prog = rhs_program(prob)
            L = tile_layout(prog)
            # Values of both signs and zero, on every block.
            u = [(-1.0)^s * (s % 5) * 0.75 for s in 1:L.n_u]
            aux, fs = zeros(L.n_aux), default_forcing_set(prog)
            whole = fill(NaN, L.n_u)
            rhs!(whole, prog, rhs_workspace(prog), u, aux, prob.p, 0.0, fs)
            cp = cell_program(prog, ["lev"]; chunk = 4)
            C = Int32[k for _ in 1:1, k in [5, 1, 7, 2, 3, 6, 4]]
            cells = fill(NaN, L.n_u)
            rhs!(cells, cp, rhs_workspace(cp), u, aux, prob.p, 0.0, fs, C)
            (whole, cells)
        end
        (won, con), (woff, coff) = out
        @test _tb_same(woff, won)
        @test _tb_same(coff, con)
        @test _tb_same(con, won)
    end

    @testset "a selected comparison respects the math mode" begin
        doc = _tb_scalar_doc()
        doc["models"]["M"]["equations"][1]["rhs"] = jop(
            "ifelse", jop(">", "b", 0.0), jop(">", jop("log", "a"), 0.0), 0.0
        )
        for taken_branch in (true, false), ieee_math in (true, false)
            passes = taken_branch ? "taken_branch=on" : "taken_branch=off"
            prob = esm_problem(doc, (0.0, 1.0); passes, ieee_math)
            @test _tb_record(prob).ran == taken_branch
            idx = prob.var_map["M.a"]
            bad = _tb_state(prob, Dict("a" => -0.5, "b" => 1.0))
            if ieee_math
                @test _tb_du(prob, bad, 0.0)[idx] == 0.0
            else
                @test_throws DomainError _tb_du(prob, bad, 0.0)
            end
            inactive = _tb_state(prob, Dict("a" => -0.5, "b" => -1.0))
            @test _tb_du(prob, inactive, 0.0)[idx] == 0.0
        end
    end

    @testset "a discarded read outside its table raises nothing" begin
        doc = _tb_gather_doc()
        on = esm_problem(doc, (0.0, 1.0))
        off = esm_problem(doc, (0.0, 1.0); passes = "taken_branch=off")
        # `z > 0` only where `k + 3` is inside the table.
        u = _tb_state(on, Dict("z" => [1.0, -2.0, 0.5, 3.0, -1.0, 0.0, -4.0]))
        don = _tb_du(on, u, 0.0)
        @test _tb_same(_tb_du(off, u, 0.0), don)
        @test don[on.var_map["M.z[4]"]] == 1.75 && don[on.var_map["M.z[7]"]] == 4.0
        # Selected outside the table: both forms raise.
        bad = _tb_state(on, Dict("z" => fill(1.0, _TB_NLEV)))
        @test_throws Exception _tb_du(on, bad, 0.0)
        @test_throws Exception _tb_du(off, bad, 0.0)
    end
end
