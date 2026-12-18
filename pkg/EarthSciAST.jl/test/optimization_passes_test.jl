# Named, switchable optimization passes (esm-libraries-spec §2.5.14,
# src/passes.jl).
#
# Pinned here:
#   * the registry: names unique, document passes first, every backend pass
#     changes nothing and names the backends it exists for;
#   * the switches: an unknown name or a malformed text is refused, never
#     ignored; `pushdown_rewrite = true` with the pass named off is refused;
#   * every backend pass of the native compiler can be switched off, and the
#     build then gives the bit-identical right-hand side (against the default
#     build and the interpreter), and the report says the pass did not run;
#   * the report names, per pass, its level, the backend it ran for and how
#     often it fired; a range-restricted program of the Problem is built under
#     the Problem's switches.
# The pass `taken_branch` has a test file of its own (taken_branch_test.jl).

using Test
using EarthSciAST
include("testutils.jl")

const _OP = EarthSciAST

_op_faq1(i, n, body) = Dict{String, Any}(
    "op" => "faq", "output_idx" => Any[i], "args" => Any[],
    "ranges" => Dict(i => Any[1, n]), "expr" => body
)
_op_eq(v, n, rhs) = Dict(
    "lhs" => _op_faq1("i", n, jD(jidx(v, "i"))),
    "rhs" => _op_faq1("i", n, rhs)
)

# A model on which every native backend pass has something to do:
#   * `q[i]` sums an indicator over a constant axis (count_fold);
#   * the bands `c1…c4` have one structure over different states, so their
#     kernels merge into one class (class_merge), and each reads the same rate
#     `exp(cos(0.1·t)·0.25)` (interning; a time-only value, time_cadence_tier)
#     and the same constant `exp(0.3)` (cadence_tiers);
#   * the band `d` has a structure of its own reading the same rate, so the
#     rate is a value two kernels compute alike (cross_kernel_sharing);
#   * the indicator of `q[i]`, emitted as the conditional it is written as
#     when `count_fold` is off, evaluates only its taken operand
#     (taken_branch).
function _op_doc(; n = 12, nb = 4)
    axis = jconst([(k - 3) / 2 for k in 1:n])
    rate() = jop("exp", jop("*", jop("cos", jop("*", 0.1, "t")), 0.25))
    konst() = jop("exp", 0.3)
    vars = Dict{String, Any}(
        "q" => Dict("type" => "unknown", "shape" => Any["i"]),
        "d" => Dict("type" => "unknown", "shape" => Any["i"]),
    )
    cnt = Dict{String, Any}(
        "op" => "faq", "output_idx" => Any[], "reduce" => "+", "args" => Any[],
        "ranges" => Dict("k" => Any[1, n]),
        "expr" => jop("ifelse", jop("<=", jidx(axis, "k"), jidx("q", "i")), 1, 0)
    )
    eqs = Any[_op_eq("q", n, cnt)]
    for b in 1:nb
        vars["c$b"] = Dict("type" => "unknown", "shape" => Any["i"])
        push!(eqs, _op_eq("c$b", n, jop("*", rate(), konst(), jidx("c$b", "i"))))
    end
    push!(eqs, _op_eq("d", n, jop("+", jop("*", rate(), jidx("d", "i")), jidx("d", "i"), jidx("d", "i"))))
    doc = Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "optimization_passes"),
        "models" => Dict("M" => Dict{String, Any}("variables" => vars, "equations" => eqs))
    )
    u0 = Dict{String, Any}()
    for i in 1:n
        u0["M.q[$i]"] = (i - 5) / 3
        u0["M.d[$i]"] = 0.5 + 0.01i
        for b in 1:nb
            u0["M.c$b[$i]"] = 0.1b + 0.01i
        end
    end
    return doc, u0
end

# `du` keyed by variable name, at two times.
function _op_du(prob)
    out = Dict{String, Float64}()
    for t in (0.0, 3.7)
        du = zeros(Float64, length(prob.u0))
        prob.f!(du, prob.u0, prob.p, t)
        for (k, v) in prob.var_map
            out["$k@$t"] = du[v]
        end
    end
    return out
end
_op_same(a, b) = keys(a) == keys(b) && all(a[k] === b[k] for k in keys(a))

_op_record(prob, name) = only(r for r in compiler_report(prob).passes if r.name == name)

const _OP_BACKEND = [p.name for p in optimization_passes() if p.level === :backend]

@testset "optimization passes (§2.5.14)" begin
    @testset "the registry" begin
        ps = optimization_passes()
        names = [p.name for p in ps]
        @test allunique(names)
        levels = [p.level for p in ps]
        @test issorted(levels; by = l -> l === :document ? 0 : 1)
        @test "projection_pushdown" in names
        for p in ps
            @test p.level in (:document, :backend)
            if p.level === :backend
                @test p.may_change === :nothing
                @test !isempty(p.backends)
                @test all(b -> b in (:native, :xla), p.backends)
            else
                @test isempty(p.backends)
            end
        end
        @test only(p for p in ps if p.name == "projection_pushdown").default_on === false
        # Evaluating only the taken operand of a conditional is a pass of the
        # in-place kernels alone: the out-of-place form always selects.
        @test only(p for p in ps if p.name == "taken_branch").backends == (:native,)
    end

    doc, u0 = _op_doc()
    span = (0.0, 1.0)

    @testset "switches are validated" begin
        err = try
            esm_problem(doc, span; u0 = u0, passes = Dict("no_such_pass" => false))
            nothing
        catch e
            e
        end
        @test err isa SimulateError && occursin("no_such_pass", sprint(showerror, err))
        @test_throws SimulateError esm_problem(doc, span; u0 = u0, passes = "count_fold=maybe")
        @test_throws SimulateError esm_problem(doc, span; u0 = u0, passes = "count_fold")
        @test_throws SimulateError esm_problem(
            doc, span; u0 = u0, pushdown_rewrite = true,
            passes = (; projection_pushdown = false)
        )
    end

    ref = esm_problem(doc, span; u0 = u0, compiler = :interpreter)
    @test isempty(compiler_report(ref).passes[2:end])  # the interpreter runs no backend pass
    base = esm_problem(doc, span; u0 = u0)
    dref, dbase = _op_du(ref), _op_du(base)
    @test _op_same(dbase, dref)

    @testset "the default build reports every pass" begin
        rep = compiler_report(base)
        @test [r.name for r in rep.passes] ==
            ["projection_pushdown"; [p.name for p in optimization_passes() if p.level === :backend && :native in p.backends]]
        pd = _op_record(base, "projection_pushdown")
        @test pd.level === :document && pd.backend === nothing && !pd.ran
        for name in _OP_BACKEND
            r = _op_record(base, name)
            @test r.level === :backend && r.backend === :native
            @test r.ran
        end
        # The passes this model is built to exercise fired.
        @test _op_record(base, "count_fold").fired > 0
        @test _op_record(base, "class_merge").fired > 0
        @test _op_record(base, "interning").fired > 0
        @test _op_record(base, "time_cadence_tier").fired > 0
        # The indicator is a count, so no conditional is emitted; written as a
        # fold, it is one.
        @test _op_record(base, "taken_branch").fired == 0
        nofold = esm_problem(doc, span; u0 = u0, passes = (; count_fold = false))
        @test _op_record(nofold, "taken_branch").fired > 0
    end

    @testset "$name off" for name in _OP_BACKEND
        prob = esm_problem(doc, span; u0 = u0, passes = Dict(name => false))
        r = _op_record(prob, name)
        @test !r.ran && r.fired == 0
        @test _op_same(_op_du(prob), dbase)
        # The same switches in their text form.
        prob2 = esm_problem(doc, span; u0 = u0, passes = "$name=off")
        @test !_op_record(prob2, name).ran
    end

    @testset "every backend pass off at once" begin
        prob = esm_problem(doc, span; u0 = u0, passes = Dict(n => false for n in _OP_BACKEND))
        @test all(!_op_record(prob, n).ran for n in _OP_BACKEND)
        @test _op_same(_op_du(prob), dbase)
    end

    @testset "a program of the Problem builds under its switches" begin
        prob = esm_problem(doc, span; u0 = u0, passes = (; count_fold = false), program_build = true)
        @test !_op_record(prob, "count_fold").ran
        @test _op_same(_op_du(prob), dbase)
    end
end
