# esm-spec §4.2: a pole, an overflow or an operand outside a function's real
# domain evaluates to the IEEE 754 / C99 Annex F value, never `DomainError`
# (src/tree_walk/ieee_math.jl). Pinned on the functions themselves against C's
# `pow` and on the host constant folder; `ieee_math = false` brings Base's back.
# What a built document computes at these operands is the shared fixture
# `conformance/scalar_operator_semantics/fixtures/ieee_special_values.esm`.

using Test
include("testutils.jl")

const _IM = EarthSciAST

_im_same(a, b) = (isnan(a) && isnan(b)) || (a === b)
# Equal at every special value (NaN, an infinity, a signed zero, an exact 1);
# within the `^` accuracy bound elsewhere (esm-spec §4.2).
_im_pow_ok(a, b) = _im_same(a, b) ||
    (isfinite(b) && !iszero(b) && abs(b) != 1 && abs(a - b) <= 10 * eps(abs(b)))

@testset "IEEE elementary functions" begin
    @testset "functions" begin
        @test isnan(_IM._ieee_log(-1.0)) && _IM._ieee_log(-0.0) === -Inf && _IM._ieee_log(0.0) === -Inf
        @test isnan(_IM._ieee_log(-Inf)) && _IM._ieee_log(Inf) === Inf
        @test isnan(_IM._ieee_log10(-2.0)) && _IM._ieee_log10(100.0) === 2.0
        @test isnan(_IM._ieee_sqrt(-1.0)) && _IM._ieee_sqrt(-0.0) === -0.0 && _IM._ieee_sqrt(4.0) === 2.0
        @test isnan(_IM._ieee_sqrt(-1.0f0)) && _IM._ieee_sqrt(4.0f0) === 2.0f0
        for f in (_IM._ieee_sin, _IM._ieee_cos, _IM._ieee_tan), x in (Inf, -Inf, NaN)
            @test isnan(f(x))
        end
        @test _IM._ieee_sin(0.5) === sin(0.5) && _IM._ieee_tan(1.0e22) === tan(1.0e22)
        cpow(x, y) = ccall(:pow, Float64, (Float64, Float64), x, y)
        specials = (0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 2.0, -2.0, Inf, -Inf, NaN, 3.0, -3.0, 2147483647.0)
        for x in specials, y in (specials..., 1 / 3, -1 / 3, 2.0^60 + 1, 1.5, -1.5)
            @test _im_pow_ok(_IM._ieee_pow(x, y), cpow(x, y))
        end
        @test _IM._ieee_pow(-0.0, 3) === -0.0 && _IM._ieee_pow(2.0, -1) === 0.5
        @test isnan(_IM._ieee_pow(-8.0f0, 1.0f0 / 3))
        # Large odd exponents, where Base's own `^` loses the sign of `(-0)^n`.
        for n in (4097.0, 2.0^20 + 1, 2147483647.0, -4097.0, -2147483647.0)
            @test _im_same(_IM._ieee_pow(-0.0, n), cpow(-0.0, n))
            @test _im_same(_IM._ieee_pow(-0.0f0, Float32(n)), Float32(cpow(-0.0, Float64(Float32(n)))))
        end
    end

    @testset "host constant folder" begin
        @test isnan(_IM._scalar_op(:log, [-1.0])) && _IM._scalar_op(:log, [0.0]) === -Inf
        @test isnan(_IM._scalar_op(:sqrt, [-1.0])) && isnan(_IM._scalar_op(:sin, [Inf]))
        @test _IM._scalar_op(:^, [0.0, -1.0]) === Inf && isnan(_IM._scalar_op(:^, [-1.0, 0.5]))
    end

    @testset "ieee_math = false" begin
        # One state, `D(x) = log(m)` at m = -1.
        doc = Dict(
            "esm" => "2.4.0", "metadata" => Dict("name" => "ieee"),
            "models" => Dict(
                "M" => Dict(
                    "variables" => Dict(
                        "m" => Dict("type" => "parameter", "units" => "1", "default" => -1.0),
                        "x" => Dict("type" => "unknown", "units" => "1", "default" => 0.0),
                    ),
                    "equations" => Any[
                        Dict(
                            "lhs" => Dict("op" => "D", "args" => Any["x"], "wrt" => "t"),
                            "rhs" => Dict("op" => "log", "args" => Any["m"])
                        ),
                    ]
                )
            )
        )
        path = joinpath(mktempdir(), "ieee.esm")
        write(path, JSON3.write(doc))
        prob = _IM.esm_problem(path, (0.0, 1.0); ieee_math = false)
        @test_throws DomainError prob.f!(similar(prob.u0), copy(prob.u0), prob.p, 0.0)
        @test_throws _IM.SimulateError _IM.esm_problem(path, (0.0, 1.0); compiler = :interpreter, ieee_math = false)
        @test_throws _IM.SimulateError _IM.esm_problem(path, (0.0, 1.0); ieee_math = false, program_build = true)
    end
end
