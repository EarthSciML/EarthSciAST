# Conformance harness adapter — the axes of `_var` (Julia).
#
# Driven by the shared manifest at
# tests/conformance/placeholder_axes/manifest.json (esm-spec §6.4, "Axes of
# `_var`" and "Another operator model's intermediate"; CONFORMANCE_SPEC §5.64):
# names, shapes and refusals, and the inline tests of each fixture.

using Test
using EarthSciAST
using JSON3
using Logging
using OrderedCollections: OrderedDict
import OrdinaryDiffEqTsit5

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const _PA_DIR = joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "placeholder_axes")
const _PA_MANIFEST = JSON3.read(read(joinpath(_PA_DIR, "manifest.json"), String))

# `file` flattened, with the text of every warning flatten reports.
function _pa_flatten(file)
    logs, flat = Test.collect_test_logs(() -> flatten(file); min_level = Logging.Warn)
    return flat, String[string(r.message) for r in logs]
end

@testset "conformance: the axes of _var" begin
    @test "julia" in _PA_MANIFEST.bindings_required
    @test !isempty(_PA_MANIFEST.cases) && !isempty(_PA_MANIFEST.refusals)

    for case in _PA_MANIFEST.cases
        @testset "$(case.id)" begin
            file = load_path(joinpath(_PA_DIR, case.path))
            result = validate(file)
            @test result.is_valid
            result.is_valid || @info "validate" case.id result
            flat, messages = _pa_flatten(file)
            solved_for = [n for n in keys(flat.state_variables) if !haskey(flat.observed_variables, n)]
            @test solved_for == String.(case.state_variables)
            @test collect(keys(flat.observed_variables)) == String.(case.observed_variables)
            variables = merge(flat.state_variables, flat.observed_variables)
            for (name, shape) in case.shapes
                @test variables[String(name)].shape == String.(shape)
            end
            @test case.warning === nothing ? isempty(messages) : startswith(only(messages), case.warning)
            results = run_inline_tests(file)
            @test !isempty(results)
            for r in results
                r.passed || @info "inline test" case.id r
                @test r.passed
            end
        end
    end

    for case in _PA_MANIFEST.refusals
        @testset "$(case.id): $(case.code)" begin
            message = try
                file = load_path(joinpath(_PA_DIR, case.path))
                found = filter(e -> e.error_type == case.code, validate(file).structural_errors)
                isempty(found) ? (_pa_flatten(file); "") : "$(case.code): $(first(found).message)"
            catch e
                sprint(showerror, e)
            end
            @test occursin(case.code, message)
            @test all(name -> occursin(name, message), case.message_names)
        end
    end
end
