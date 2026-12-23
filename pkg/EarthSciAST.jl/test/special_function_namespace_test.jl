# esm-spec §4.1 and §4.2 "Version gate": op names and variable names are
# distinct namespaces, and `gamma` / `loggamma` / `erf` / `erfc` arrive at
# esm 2.6.0.
#
# A bare string is always a variable reference. A variable named `gamma` is
# declared, resolved and dependency-tracked like any other name: it is never
# excused because the core op `gamma` exists. The shared fixtures pin each half.

using Test
using EarthSciAST
using OrderedCollections: OrderedDict

include("testutils.jl")

const _SFN = EarthSciAST

_sfn_fixture(kind, name) = joinpath(TESTUTILS_REPO_ROOT, "tests", kind, name)

function _sfn_err(f)
    try
        f()
    catch e
        return e
    end
    return nothing
end

@testset "a variable named like an op is a variable (esm-spec §4.1)" begin
    @testset "declared beside the op: valid" begin
        res = validate_path(_sfn_fixture("valid", "op_named_variable.esm"))
        @test res.is_valid
        @test isempty(res.structural_errors)
    end

    @testset "undeclared: undefined_variable" begin
        res = validate_path(_sfn_fixture("invalid", "undefined_variable_named_like_op.esm"))
        @test !res.is_valid
        @test [(e.error_type, e.path) for e in res.structural_errors] ==
            [("undefined_variable", "/models/TestModel/equations/0/rhs")]
        @test occursin("'TestModel.gamma'", res.structural_errors[1].message)
    end

    @testset "on an observed cycle: observed_cycle" begin
        res = validate_path(_sfn_fixture("invalid", "observed_cycle_op_named_variable.esm"))
        @test !res.is_valid
        found = [e for e in res.structural_errors if e.error_type == "observed_cycle"]
        @test length(found) == 1
        @test found[1].path == "/models/M"
        for name in ("gamma", "erf")
            @test occursin(name, found[1].message)
        end
    end

    @testset "a bare op name in a reaction rate is an undeclared parameter" begin
        src = """{"esm": "2.6.0", "metadata": {"name": "r"}, "reaction_systems": {"C": {
        "species": {"NO2": {"units": "mol/mol", "default": 1e-09}},
        "parameters": {"jNO2": {"units": "1/s", "default": 0.005}},
        "reactions": [{"id": "p", "substrates": [{"species": "NO2", "stoichiometry": 1}],
                       "products": null, "rate": "exp"}]}}}"""
        res = EarthSciAST.validate(EarthSciAST.load_string(src))
        @test [(e.error_type, e.path) for e in res.structural_errors] ==
            [("undefined_parameter", "/reaction_systems/C/reactions/0/rate")]
    end

    @testset "the math readers keep the name and the call apart" begin
        e = OrderedDict{String, Any}(
            "op" => "*",
            "args" => Any["gamma", OrderedDict{String, Any}("op" => "gamma", "args" => Any["x"])],
        )
        for fmt in (:markdown, :typst)
            text = print_math(e, ["gamma", "x"], fmt)
            back = parse_math(text, ["gamma", "x"], fmt)
            @test back["args"][1] == "gamma"
            @test back["args"][2]["op"] == "gamma"
            @test back["args"][2]["args"] == Any["x"]
        end
    end
end

@testset "special functions arrive at esm 2.6.0 (esm-spec §4.2)" begin
    @testset "shared fixture: special_function_version_too_old" begin
        err = _sfn_err(() -> load_path(_sfn_fixture("invalid", "special_function_version_too_old.esm")))
        @test err isa EarthSciAST.ParseError
        @test err.code == "special_function_version_too_old"
        @test err.path == "/models/M/equations/0/rhs/args/0/args/0"
    end

    @testset "each op is gated; 2.6.0 loads" begin
        for op in ("gamma", "loggamma", "erf", "erfc")
            src(v) = """{"esm": "$v", "metadata": {"name": "g"}, "models": {"M": {
            "variables": {"x": {"type": "parameter", "units": "1", "default": 0.5},
                          "y": {"type": "unknown", "units": "1"}},
            "equations": [{"lhs": "y", "rhs": {"op": "$op", "args": ["x"]}}]}}}"""
            err = _sfn_err(() -> EarthSciAST.load_string(src("2.5.0")))
            @test err isa EarthSciAST.ParseError
            @test err.code == "special_function_version_too_old"
            @test EarthSciAST.load_string(src("2.6.0")) isa EsmFile
        end
    end

    @testset "save floor and post-inlining raise: 2.6.0" begin
        doc() = Dict{String, Any}(
            "esm" => "2.0.0",
            "models" => Dict{String, Any}(
                "M" => Dict{String, Any}(
                    "equations" => Any[
                        Dict{String, Any}(
                            "lhs" => "y",
                            "rhs" => Dict{String, Any}("op" => "faq", "args" => Any[Dict{String, Any}("op" => "erfc", "args" => Any["x"])]),
                        ),
                    ]
                )
            ),
        )
        @test EarthSciAST._raise_esm_floors!(doc())["esm"] == "2.6.0"
        d = doc()
        EarthSciAST._prepare_document_ops!(d; gate = false)
        @test d["esm"] == "2.6.0"
        # never lowered
        d3 = doc()
        d3["esm"] = "2.7.0"
        @test EarthSciAST._raise_esm_floors!(d3)["esm"] == "2.7.0"
    end
end
