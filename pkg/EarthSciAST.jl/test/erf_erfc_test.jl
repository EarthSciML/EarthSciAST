# esm-spec §4.2: the `erf` (error function) and `erfc` (complementary error
# function) elementary functions, as evaluated by the binding's standard
# library (`SpecialFunctions.erf` / `erfc`).
#
# The reference values are arithmetic: erf(0.5) = 0.5204998778130465…,
# erf(2) = 0.9953222650189527…, and erfc(10) = 2.0884875837625446…e−45 are
# pinned here and in the shared conformance fixture
# `conformance/scalar_operator_semantics/fixtures/erf_erfc.esm`. Unlike
# `gamma` there is no binding-defined behavior at x ≤ 0: both functions are
# defined for every real argument, with erf(−x) = −erf(x) and
# erfc(−x) = 2 − erfc(x), so those pins live in the shared fixture too.

using Test
using EarthSciAST
using SpecialFunctions: erf, erfc

const ESM = EarthSciAST

# The scalar ladder (`_scalar_op`) is the same generator every evaluator arm
# and the compiled backends fold constants through, so one lane suffices.
_sf(op, x) = ESM._scalar_op(op, [x])

@testset "erf / erfc reference values" begin
    # The ladder must hit the binding's library bit for bit.
    @test _sf(:erf, 0.5) == erf(0.5)
    @test _sf(:erf, 0.5) ≈ 0.5204998778130465 rtol = 1.0e-15
    @test _sf(:erf, 1.0) == erf(1.0)
    @test _sf(:erf, 1.0) ≈ 0.8427007929497148 rtol = 1.0e-15
    @test _sf(:erf, 2.0) == erf(2.0)
    @test _sf(:erf, 2.0) ≈ 0.9953222650189527 rtol = 1.0e-15
    @test _sf(:erf, 0.001) == erf(0.001)
    @test _sf(:erf, 0.001) ≈ 0.0011283787909692363 rtol = 1.0e-15
    @test _sf(:erfc, 0.5) == erfc(0.5)
    @test _sf(:erfc, 0.5) ≈ 0.4795001221869535 rtol = 1.0e-15
    @test _sf(:erfc, 1.0) == erfc(1.0)
    @test _sf(:erfc, 1.0) ≈ 0.15729920705028516 rtol = 1.0e-15
    @test _sf(:erfc, 10.0) == erfc(10.0)
    @test _sf(:erfc, 10.0) ≈ 2.0884875837625446e-45 rtol = 1.0e-12  # the tail
end

@testset "the tree walk compiles and evaluates erf/erfc" begin
    n = ESM._compile(
        ESM.OpExpr("erf", ESM.ASTExpr[ESM.NumExpr(0.5)]),
        Dict{String, Int}(), Set{Symbol}()
    )
    @test ESM._eval_node(n, [0.0], (a = 1.0,), 0.0) == erf(0.5)
    ec = ESM._compile(
        ESM.OpExpr("erfc", ESM.ASTExpr[ESM.OpExpr("+", ESM.ASTExpr[ESM.VarExpr("x"), ESM.NumExpr(0.5)])]),
        Dict{String, Int}("x" => 1), Set{Symbol}()
    )
    @test ESM._eval_node(ec, [0.5], (a = 1.0,), 0.0) == erfc(1.0)
end

@testset "erf(x) + erfc(x) = 1" begin
    # The complement identity, and the numerically safe tail: 1 − erfc(10) is
    # exactly 1.0 in doubles while erfc(10) itself is a representable 2.09e−45.
    for x in (0.001, 0.5, 1.0, 2.0, -0.5)
        @test _sf(:erf, x) + _sf(:erfc, x) ≈ 1.0 rtol = 1.0e-15
    end
    @test 1.0 - _sf(:erfc, 10.0) == 1.0
end

@testset "symmetry: erf is odd, erfc is its even complement" begin
    for x in (0.5, 1.0, 2.0, 10.0)
        @test _sf(:erf, -x) ≈ -_sf(:erf, x) rtol = 1.0e-15
        @test _sf(:erfc, -x) ≈ 2.0 - _sf(:erfc, x) rtol = 1.0e-15
    end
end

@testset "limits and defined-everywhere" begin
    # erf → ±1 and erfc → 0 as |x| → ∞; no poles anywhere (unlike gamma).
    # erfc(27) is below 1e-300 and the binding's library either underflows to
    # 0 or returns a subnormal (OpenLibm: 5.2e-319) — either is the library
    # value, so the pin is the magnitude, not a specific double.
    @test _sf(:erf, 27.0) == 1.0
    @test _sf(:erf, -27.0) == -1.0
    @test _sf(:erfc, 27.0) < 1.0e-300
    @test _sf(:erf, 0.0) == 0.0
    @test _sf(:erfc, 0.0) == 1.0
    # Every real argument, including negative ones, is in domain.
    for x in (-10.0, -2.0, -0.5, -0.001)
        @test isfinite(_sf(:erf, x))
        @test isfinite(_sf(:erfc, x))
    end
end
