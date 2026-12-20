# esm-spec §4.2: a pole, an overflow or an operand outside a function's real
# domain evaluates to the IEEE 754 / C99 Annex F value, never `DomainError`
# (src/tree_walk/ieee_math.jl). Pinned on the functions themselves against C's
# `pow`, on the host constant folder, and on a built right-hand side under
# `:native` and `:interpreter`; `ieee_math = false` brings Base's back.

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

    # One state per case, `D(x_k) = rhs_k` over parameters holding the edge
    # operands.
    rhs = [
        ("log", Any["m"], NaN), ("log", Any["z"], -Inf), ("log10", Any["m"], NaN),
        ("sqrt", Any["m"], NaN), ("sin", Any["inf"], NaN), ("cos", Any["inf"], NaN),
        ("tan", Any["inf"], NaN), ("^", Any["z", "m"], Inf), ("^", Any["m", "h"], NaN),
        ("^", Any["m", "inf"], 1.0), ("^", Any["z", -1], Inf), ("^", Any["nz", 3], -0.0),
        ("^", Any["nz", -3], -Inf), ("^", Any["m", 3], -1.0), ("^", Any["m", 0.5], NaN),
    ]
    vars = Dict{String, Any}(
        "m" => Dict("type" => "parameter", "units" => "1", "default" => -1.0),
        "z" => Dict("type" => "parameter", "units" => "1", "default" => 0.0),
        "h" => Dict("type" => "parameter", "units" => "1", "default" => 0.5),
        "nz" => Dict("type" => "parameter", "units" => "1", "default" => -0.0),
        "inf" => Dict("type" => "parameter", "units" => "1", "default" => 1.0e308),
    )
    eqs = Any[]
    for (k, (op, args, _)) in enumerate(rhs)
        vars["x$k"] = Dict("type" => "unknown", "units" => "1", "default" => 0.0)
        a = Any[a == "inf" ? Dict("op" => "*", "args" => Any["inf", 10.0]) : a for a in args]
        push!(
            eqs, Dict(
                "lhs" => Dict("op" => "D", "args" => Any["x$k"], "wrt" => "t"),
                "rhs" => Dict("op" => op, "args" => a)
            )
        )
    end
    doc = Dict(
        "esm" => "2.4.0", "metadata" => Dict("name" => "ieee"),
        "models" => Dict("M" => Dict("variables" => vars, "equations" => eqs))
    )
    path = joinpath(mktempdir(), "ieee.esm")
    write(path, JSON3.write(doc))

    function du_of(prob)
        du = fill(0.25, length(prob.u0))
        prob.f!(du, copy(prob.u0), prob.p, 0.0)
        return [du[prob.var_map["M.x$k"]] for k in eachindex(rhs)]
    end

    @testset "built right-hand side, $compiler" for compiler in (:native, :interpreter)
        got = du_of(_IM.esm_problem(path, (0.0, 1.0); compiler = compiler))
        for (k, (op, _, want)) in enumerate(rhs)
            @test _im_same(got[k], want)
        end
    end

    @testset "ieee_math = false" begin
        prob = _IM.esm_problem(path, (0.0, 1.0); ieee_math = false)
        @test_throws DomainError du_of(prob)
        @test_throws _IM.SimulateError _IM.esm_problem(path, (0.0, 1.0); compiler = :interpreter, ieee_math = false)
        @test_throws _IM.SimulateError _IM.esm_problem(path, (0.0, 1.0); ieee_math = false, program_build = true)
    end
end
