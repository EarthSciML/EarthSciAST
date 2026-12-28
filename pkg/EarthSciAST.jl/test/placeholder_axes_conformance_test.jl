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

# The operators in the JSON expression `e` and the definitions it references.
function _pa_read!(ops, names, e)
    if e isa AbstractDict
        op = get(e, "op", nothing)
        op isa AbstractString && push!(ops, op)
        op == "apply_operator" && push!(names, e["name"])
        foreach(x -> _pa_read!(ops, names, x), values(e))
    elseif e isa AbstractVector
        foreach(x -> _pa_read!(ops, names, x), e)
    end
    return ops, names
end
_pa_read(e) = _pa_read!(String[], String[], e)

# No equation holds the expansion of a definition, and states with the same axes
# reference the same definitions.
function _pa_check_references(flat, expected)
    json(e) = EarthSciAST.serialize_expression(e)
    held, _ = _pa_read(flat.template_registry)
    for op in expected.only_in_definitions
        @test op in held
        @test all(eq -> !(op in first(_pa_read(Any[json(eq.lhs), json(eq.rhs)]))), flat.equations)
    end
    referenced(name) = last(_pa_read(json(only(eq for eq in flat.equations if _pa_target(json(eq.lhs)) == name).rhs)))
    for group in expected.same_definitions
        names = referenced.(group)
        @test !isempty(first(names))
        @test allequal(names)
    end
    return
end
_pa_target(lhs) = lhs isa AbstractString ? lhs : _pa_target(lhs["op"] == "faq" ? lhs["expr"] : first(lhs["args"]))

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
            haskey(case, :references) && _pa_check_references(flat, case.references)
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
