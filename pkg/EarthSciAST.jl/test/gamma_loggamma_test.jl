# esm-spec §4.2: the `gamma` (Γ(x)) and `loggamma` (ln|Γ(x)|) elementary
# functions, as evaluated by the binding's standard library
# (`SpecialFunctions.gamma` / `loggamma`).
#
# The reference values are arithmetic: Γ(0.5) = √π, Γ(5) = 24, Γ(10.3) and
# loggamma(200) = ln(199!) are pinned here and in the shared conformance
# fixture `conformance/scalar_operator_semantics/fixtures/gamma_loggamma.esm`.
# The pole / negative-argument behavior at x ≤ 0 is binding-defined by the
# spec, so those pins live HERE (per binding), not in the shared fixture.
#
# Julia-specific binding behavior, as documented in esm-spec §4.2:
# `SpecialFunctions.loggamma` raises a `DomainError` wherever Γ(x) < 0 (its
# own docs say so: "throws a DomainError if gamma(x) is negative"), and
# `SpecialFunctions.gamma` raises one at the negative-integer poles. At 0 both
# are `Inf`. A conforming document SHOULD keep gamma arguments positive.

using Test
using EarthSciAST
using SpecialFunctions: gamma, loggamma

const ESM = EarthSciAST

# The scalar ladder (`_scalar_op`) is the same generator every evaluator arm
# and the compiled backends fold constants through, so one lane suffices.
_sf(op, x) = ESM._scalar_op(op, [x])

@testset "gamma / loggamma reference values" begin
    # The ladder must hit the binding's library bit for bit; the arithmetic
    # constants (√π, 24, ln(199!)) are pinned to within an ulp — SpecialFunctions
    # and scipy can differ in the last bit (e.g. gamma(0.5) is …516 here,
    # …159 in scipy).
    @test _sf(:gamma, 0.5) == gamma(0.5)
    @test _sf(:gamma, 0.5) ≈ 1.7724538509055159 rtol = 1.0e-15              # √π
    @test _sf(:gamma, 5.0) == gamma(5.0)
    @test _sf(:gamma, 5.0) == 24.0
    @test _sf(:gamma, 0.001) == gamma(0.001)
    @test _sf(:gamma, 0.001) ≈ 999.4237724845955 rtol = 1.0e-15
    @test _sf(:gamma, 10.3) == gamma(10.3)
    @test _sf(:gamma, 10.3) ≈ 716430.6890623764 rtol = 1.0e-15
    @test _sf(:loggamma, 0.5) == loggamma(0.5)
    @test _sf(:loggamma, 0.5) ≈ 0.5723649429247001 rtol = 1.0e-15
    @test _sf(:loggamma, 1.0) == loggamma(1.0)
    @test _sf(:loggamma, 1.0) == 0.0
    @test _sf(:loggamma, 200.0) == loggamma(200.0)
    @test _sf(:loggamma, 200.0) ≈ 857.9336698258574 rtol = 1.0e-15  # ln(199!)
end

@testset "the tree walk compiles and evaluates gamma/loggamma" begin
    n = ESM._compile(
        ESM.OpExpr("gamma", ESM.ASTExpr[ESM.NumExpr(0.5)]),
        Dict{String, Int}(), Set{Symbol}()
    )
    @test ESM._eval_node(n, [0.0], (a = 1.0,), 0.0) == gamma(0.5)
    # var_map maps a name to its state slot (0 = unbound); u carries the slots.
    lg = ESM._compile(
        ESM.OpExpr("loggamma", ESM.ASTExpr[ESM.OpExpr("+", ESM.ASTExpr[ESM.VarExpr("x"), ESM.NumExpr(2.5)])]),
        Dict{String, Int}("x" => 1), Set{Symbol}()
    )
    @test ESM._eval_node(lg, [0.5], (a = 1.0,), 0.0) == loggamma(3.0)
end

@testset "Γ(x+a)/Γ(x) = exp(loggamma(x+a) − loggamma(x))" begin
    # The CAM MG2 spelling: the ratio is computed in log space so it neither
    # overflows nor underflows where the direct quotient would.
    a = 2.5
    for x in (0.001, 0.1, 0.5, 1.0, 2.0, 5.0, 10.0)
        ratio = exp(_sf(:loggamma, x + a) - _sf(:loggamma, x))
        direct = _sf(:gamma, x + a) / _sf(:gamma, x)
        @test ratio ≈ direct rtol = 1.0e-14
    end
end

@testset "poles at non-positive integers are not finite" begin
    # The spec leaves the exact result binding-defined, but it must not be a
    # finite number. Julia: `gamma` raises at the negative-integer poles,
    # `loggamma` is `Inf`; at 0 both are `Inf`.
    @test _sf(:gamma, 0.0) == Inf
    @test _sf(:loggamma, 0.0) == Inf
    for x in (-1.0, -2.0)
        @test isinf(_sf(:loggamma, x))                      # log|Γ| = log(∞) = ∞
        @test_throws DomainError _sf(:gamma, x)             # binding-defined raise
    end
end

@testset "negative non-integer arguments take the library value" begin
    # Γ is finite and sign-alternating there; the binding's library evaluates
    # `gamma` everywhere and `loggamma` where Γ(x) > 0, and raises its
    # documented DomainError where Γ(x) < 0 (esm-spec §4.2).
    @test _sf(:gamma, -0.5) == -3.5449077018110318           # -2√π
    @test _sf(:gamma, -2.3) == gamma(-2.3)
    @test _sf(:loggamma, -1.3) == 1.2024757863901114         # Γ(-1.3) > 0
    @test_throws DomainError _sf(:loggamma, -0.5)            # Γ(-0.5) < 0
end
