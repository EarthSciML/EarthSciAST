# The internal build entry exists so tests and adapters can inspect the same
# build as a Problem. Compare the starting state, map, compiler tiers, and
# derivatives for a scalar model, a stencil, and setup-time array observeds.
# Also compare the refusal of a state with a missing initial value.

using Test
using EarthSciAST

include("testutils.jl")

const _BEP = EarthSciAST

_bep_bits(v) = reinterpret(UInt64, collect(Float64, v))
_bep_rules(rep) = [(r.kind, r.rule, r.tier) for r in rep.rules]
_bep_code(err) = (typeof(err), hasproperty(err, :code) ? err.code : nothing)
_bep_unwrap(err) = err isa CompositeException ? err.exceptions[1] : err

function _bep_du(f!, u, p)
    du = fill(NaN, length(u))
    f!(du, u, p, 0.25)
    return du
end

function _bep_attempt(build, input)
    try
        return build(input)
    catch err
        corpus_is_resource_error(err) && rethrow()
        return _bep_unwrap(err)
    end
end

@testset "Internal.build builds what esm_problem builds" begin
    @testset "$fixture" for fixture in (
            "valid/metadata_minimal.esm",
            "conformance/scaling/fixtures/stencil_1d/stencil_1d_N100.esm",
            "conformance/template_array_args/fixtures/bilin_x_array.esm",
            "conformance/native_model_shapes/fixtures/const_subscript_maps_static.esm",
            "conformance/native_model_shapes/fixtures/const_subscript_maps_dynamic.esm",
        )
        path = joinpath(TESTUTILS_REPO_ROOT, "tests", fixture)
        prob = esm_problem(path, (0.0, 1.0))
        b = _BEP.Internal.build(path)
        @test _bep_rules(compiler_report(prob)) == _bep_rules(b.report.compiler_report)
        @test Dict(prob.var_map) == Dict(b.var_map)
        @test _bep_bits(prob.u0) == _bep_bits(b.u0)
        u1 = [x + 0.125 * sin(1.3 * i) for (i, x) in enumerate(prob.u0)]
        for u in (prob.u0, u1)
            @test _bep_bits(_bep_du(prob.f!, u, prob.p)) == _bep_bits(_bep_du(b.f!, u, b.p))
        end
    end

    @testset "missing initial value" begin
        path = joinpath(TESTUTILS_REPO_ROOT, "tests", "valid", "faq", "fvm_diffusion_sum_product.esm")
        problem_error = _bep_attempt(p -> esm_problem(p, (0.0, 1.0)), path)
        build_error = _bep_attempt(_BEP.Internal.build, path)
        expected = (_BEP.TreeWalkError, "E_TREEWALK_MISSING_INITIAL_VALUE")
        @test _bep_code(problem_error) == expected
        @test _bep_code(build_error) == expected
    end
end
