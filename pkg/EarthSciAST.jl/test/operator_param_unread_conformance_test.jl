# `operator_param_unread` (esm-spec §9.6.1): `validate` warns about each
# parameter a definition's body never names, on the non-unit `warnings` list,
# without touching validity. The shared fixture and its expected `(code, path)`
# pairs are `tests/conformance/operator_param_unread/`.

using Test
using EarthSciAST
using JSON3

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const _OPU_DIR = joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "operator_param_unread")
const _OPU = EarthSciAST.ERROR_CODES.OPERATOR_PARAM_UNREAD

_opu_pairs(result) = sort!([(w.code, w.path) for w in result.warnings if w.code == _OPU])

@testset "operator_param_unread (esm-spec §9.6.1)" begin
    @test _OPU == "operator_param_unread"
    expected = JSON3.read(read(joinpath(_OPU_DIR, "expected.json"), String))
    @test !isempty(expected["warnings"])
    for (fixture, want) in pairs(expected["warnings"])
        @testset "$(fixture)" begin
            result = EarthSciAST.validate(EarthSciAST.load_path(joinpath(_OPU_DIR, String(fixture))))
            @test result.is_valid
            @test _opu_pairs(result) == sort!([(String(w["code"]), String(w["path"])) for w in want])
            @test all(w -> w.code != _OPU, result.unit_warnings)
        end
    end

    @testset "a document whose parameters are all read draws none" begin
        doc = """
        {"esm": "2.6.0", "metadata": {"name": "all_read"},
         "models": {"M": {
           "variables": {"x": {"type": "unknown", "default": 1.0}},
           "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
             "rhs": {"op": "apply_operator", "args": [], "name": "negate", "bindings": {"u": "x"}}}],
           "operators": {"negate": {"params": ["u"], "body": {"op": "-", "args": ["u"]}}}}}}
        """
        @test isempty(_opu_pairs(EarthSciAST.validate(EarthSciAST.load_string(doc))))
    end
end
