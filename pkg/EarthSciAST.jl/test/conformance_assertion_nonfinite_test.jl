# esm-spec §6.6.3's pass predicate at an INFINITE `expected`: finiteness is
# judged before tolerance (CONFORMANCE_SPEC §5.20).
#
# The shared documents of tests/conformance/assertion_nonfinite/ run through
# scripts/run-inline-tests-conformance.py. A document cannot write an infinite
# `expected`, so that half is pinned here, on the predicate itself.

using Test
using EarthSciAST

# The predicate itself, at the boundary the fixture cannot spell: JSON has no
# infinite literal, so `expected = ±Inf` is only reachable through the API.
@testset "assertion predicate: finiteness before tolerance (§6.6.3)" begin
    for (rtol, atol) in ((1.0e-9, 0.0), (0.0, 1.0e300), (1.0e-9, 1.0e300), (0.0, 0.0))
        @test !EarthSciAST._check_assertion(Inf, 42.0, rtol, atol)
        @test !EarthSciAST._check_assertion(Inf, 0.0, rtol, atol)
        @test !EarthSciAST._check_assertion(-Inf, -42.0, rtol, atol)
        @test !EarthSciAST._check_assertion(NaN, 0.0, rtol, atol)
        @test !EarthSciAST._check_assertion(NaN, NaN, rtol, atol)
        @test !EarthSciAST._check_assertion(1.0e300, Inf, rtol, atol)
        # The one legitimate non-finite match, and only with the same sign.
        @test EarthSciAST._check_assertion(Inf, Inf, rtol, atol)
        @test EarthSciAST._check_assertion(-Inf, -Inf, rtol, atol)
        @test !EarthSciAST._check_assertion(Inf, -Inf, rtol, atol)
        @test !EarthSciAST._check_assertion(-Inf, Inf, rtol, atol)
    end
    # Unchanged for finite values, signed zero included.
    @test EarthSciAST._check_assertion(1.0, 1.0 + 1.0e-12, 1.0e-9, 0.0)
    @test !EarthSciAST._check_assertion(1.0, 1.1, 1.0e-9, 0.0)
    @test EarthSciAST._check_assertion(-0.0, 0.0, 0.0, 0.0)
    @test EarthSciAST._check_assertion(2.0, 2.0, 0.0, 0.0)
    @test !EarthSciAST._check_assertion(2.0, 2.0000001, 0.0, 0.0)
end
