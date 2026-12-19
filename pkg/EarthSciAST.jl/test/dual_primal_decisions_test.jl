# A `Dual` evaluation makes its decisions on the primal (rhs_seams.jl, `_value`):
# its primal is the `Float64` evaluation's bit for bit, and its tangent is the
# derivative esm-jacobian-spec §3.2 gives (a `max`/`min` tie keeps the earlier
# argument, `abs` differentiates as `ifelse(a < 0, -1, 1)`).
#
# ForwardDiff (from 1.0) breaks a tie of the values on the partials in `<=`, `==`
# and `isless`. Each right-hand side below sits on such a tie, with partials that
# would decide it the other way:
#
#   D(x1) = ifelse((x2 - x1) * (x1 - x3) <= 0, x1, x1 + 1)  # the CW84 limiter's test
#   D(x2) = max(x1, x2)                                    # a tie: x1's derivative
#   D(x3) = min(x2, x1)                                    # a tie: x2's derivative
#   D(x4) = abs(x5)                                        # x5 = -0.0: derivative +1
#   D(x5) = ifelse(x1 == x2, x4, 0)
#   D(x6) = ifelse(x5, x4, 3)                              # a bare condition: x5 = -0.0 is false
#
# at x1 = x2 = 1, x3 = 1/2, x4 = 2, x5 = -0.0, x6 = 0, in the direction
# δ = (1, 2, 0, 0, 1, 0):
# (x2 - x1) * (x1 - x3) is 0 with the tangent (δ2 - δ1) * 1/2 = 1/2 > 0.
using Test
using EarthSciAST
using ForwardDiff
include("testutils.jl")
const ESMD = EarthSciAST

function _dual_decisions_model()
    vars = Dict("x$k" => ESMD.ModelVariable(ESMD.UnknownVariable) for k in 1:6)
    eqs = [
        ESMD.Equation(
            _D("x1"),
            _op(
                "ifelse",
                _op("<=", _op("*", _op("-", _v("x2"), _v("x1")), _op("-", _v("x1"), _v("x3"))), _n(0)),
                _v("x1"), _op("+", _v("x1"), _n(1))
            )
        ),
        ESMD.Equation(_D("x2"), _op("max", _v("x1"), _v("x2"))),
        ESMD.Equation(_D("x3"), _op("min", _v("x2"), _v("x1"))),
        ESMD.Equation(_D("x4"), _op("abs", _v("x5"))),
        ESMD.Equation(_D("x5"), _op("ifelse", _op("==", _v("x1"), _v("x2")), _v("x4"), _n(0))),
        ESMD.Equation(_D("x6"), _op("ifelse", _v("x5"), _v("x4"), _n(3))),
    ]
    return ESMD.Model(vars, eqs)
end

@testset "Dual evaluation decides on the primal" begin
    ics = Dict("x1" => 1.0, "x2" => 1.0, "x3" => 0.5, "x4" => 2.0, "x5" => -0.0, "x6" => 0.0)
    dirs = Dict("x1" => 1.0, "x2" => 2.0, "x3" => 0.0, "x4" => 0.0, "x5" => 1.0, "x6" => 0.0)
    # The native compiler with its conditionals evaluating both operands (the
    # pass `taken_branch` off) picks the operand the same way.
    eager = ESMD._plan_with(ESMD._compiler_plan(:native); taken_branch = false)
    base_math = ESMD._plan_with(ESMD._compiler_plan(:native); ieee_math = false)
    for (label, compiler) in (
            ("native", :native), ("native, eager ifelse", eager),
            ("native, Base elementary functions", base_math), ("interpreter", :interpreter),
        )
        f!, u0, p, _, vmap, _ = ESMD.Internal.build(
            _dual_decisions_model(); initial_conditions = Dict("M.$k" => v for (k, v) in ics), compiler
        )
        at(k) = vmap["M.$k"]
        u = zeros(6)
        δ = zeros(6)
        for k in keys(ics)
            u[at(k)] = ics[k]
            δ[at(k)] = dirs[k]
        end
        du = zeros(6)
        f!(du, u, p, 0.0)
        ud = ForwardDiff.Dual{:dpd}.(u, δ)
        dd = zeros(eltype(ud), 6)
        f!(dd, ud, p, 0.0)
        vals = ForwardDiff.value.(dd)
        tans = [ForwardDiff.partials(x)[1] for x in dd]
        @testset "$label" begin
            # The primal is the Float64 evaluation's, bit for bit (signed zeros too).
            @test all(i -> isequal(vals[i], du[i]), 1:6)
            @test du[at("x1")] === 1.0           # the limiter's first branch
            @test du[at("x5")] === 2.0           # x1 == x2 holds
            @test tans[at("x1")] == 1.0          # d x1
            @test tans[at("x2")] == 1.0          # max tie: the earlier argument, x1
            @test tans[at("x3")] == 2.0          # min tie: the earlier argument, x2
            @test tans[at("x4")] == 1.0          # abs at -0.0: +1
            @test tans[at("x5")] == 0.0          # d x4
            @test du[at("x6")] === 3.0           # x5 = -0.0 is false
            @test tans[at("x6")] == 0.0          # d 3

            u[at("x1")] = -0.0
            u[at("x2")] = +0.0
            f!(du, u, p, 0.0)
            f!(dd, ForwardDiff.Dual{:dpd}.(u, δ), p, 0.0)
            @test ForwardDiff.value(dd[at("x2")]) === du[at("x2")] === +0.0
            @test ForwardDiff.value(dd[at("x3")]) === du[at("x3")] === -0.0
            @test ForwardDiff.partials(dd[at("x2")])[1] === 1.0
            @test ForwardDiff.partials(dd[at("x3")])[1] === 2.0
        end
    end
end

@testset "IEEE domain checks ignore tangents at zero, $compiler" for compiler in (:native, :interpreter)
    vars = Dict("x$k" => ESMD.ModelVariable(ESMD.UnknownVariable; default = 0.0) for k in 1:4)
    eqs = [
        ESMD.Equation(_D("x1"), _op("log", _v("x1"))),
        ESMD.Equation(_D("x2"), _op("log10", _v("x2"))),
        ESMD.Equation(_D("x3"), _op("sqrt", _v("x3"))),
        ESMD.Equation(_D("x4"), _op("^", _v("x4"), _n(0.5))),
    ]
    f!, u, p, _, _, _ = ESMD.Internal.build(ESMD.Model(vars, eqs); compiler)
    dual_u = ForwardDiff.Dual{:dpd}.(u, -1.0)
    du, dual_du = similar(u), similar(dual_u)
    f!(du, u, p, 0.0)
    f!(dual_du, dual_u, p, 0.0)
    @test all(isequal.(ForwardDiff.value.(dual_du), du))
end
