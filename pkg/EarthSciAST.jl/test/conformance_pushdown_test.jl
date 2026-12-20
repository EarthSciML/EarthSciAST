# Conformance harness adapter — pushdown category. Contract (tests/conformance/pushdown/README.md): run
# desugar_pushdown on each manifest input and deep-compare the result to the
# committed golden as parsed JSON; assert idempotency on the golden and input
# purity. The goldens were EMITTED by this binding
# (scripts/generate-pushdown-goldens.jl), so this adapter guards against the
# rewrite drifting from its own recorded output.

module ConformancePushdownTests

using Test
using JSON
using EarthSciAST
const EA = EarthSciAST

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const _TESTS_DIR = joinpath(TESTUTILS_REPO_ROOT, "tests")
const _MANIFEST_PATH = joinpath(_TESTS_DIR, "conformance", "pushdown", "manifest.json")

# Order-insensitive (keys), numeric-by-value deep equality on parsed JSON.
_deep_eq(a::AbstractDict, b::AbstractDict) =
    Set(String.(keys(a))) == Set(String.(keys(b))) &&
    all(_deep_eq(a[k], b[String(k)]) for k in keys(a))
_deep_eq(a::AbstractVector, b::AbstractVector) =
    length(a) == length(b) && all(_deep_eq(x, y) for (x, y) in zip(a, b))
_deep_eq(a::Real, b::Real) = (a isa Bool) == (b isa Bool) && isequal(Float64(a), Float64(b))
_deep_eq(a, b) = isequal(a, b)

@testset "Conformance: pushdown rewrite (manifest-driven)" begin
    @test isfile(_MANIFEST_PATH)
    manifest = JSON.parsefile(_MANIFEST_PATH)
    @test manifest["category"] == "pushdown"
    @test !isempty(manifest["fixtures"])

    for fixture in manifest["fixtures"]
        id = String(fixture["id"])
        input_path = joinpath(_TESTS_DIR, String(fixture["input"]))
        # A fixture either carries a rewrite `golden` (the pattern fires) or
        # declares `fires: false` and pins the residual `diagnostics` instead.
        fires = get(fixture, "fires", true) !== false && !haskey(fixture, "error")
        golden_path = fires ? joinpath(_TESTS_DIR, String(fixture["golden"])) : ""
        dg = get(fixture, "diagnostics", nothing)
        diag_path = dg === nothing ? nothing : joinpath(_TESTS_DIR, String(dg))
        mn = get(fixture, "model_name", nothing)

        @testset "$(id)" begin
            @test isfile(input_path)
            # Read through the esm 2.4.0 wire spellings (esm-spec §9.6.12), as a
            # load does before this pass runs.
            input = EA._wire_old_spellings(JSON.parsefile(input_path))
            pristine = EA._wire_old_spellings(JSON.parsefile(input_path))

            if haskey(fixture, "error")
                # A refusal fixture: the rewrite raises under the manifest's
                # code and names the offending array (CONFORMANCE_SPEC §5.5.7).
                err = try
                    mn === nothing ? EA.desugar_pushdown(input) :
                        EA.desugar_pushdown(input; model_name = String(mn))
                    nothing
                catch e
                    e
                end
                @test err !== nothing
                msg = err === nothing ? "" : sprint(showerror, err)
                @test occursin(String(fixture["error"]), msg)
                @test occursin(String(fixture["names"]), msg)
                @test _deep_eq(input, pristine)
                continue
            end
            rewritten = mn === nothing ? EA.desugar_pushdown(input) :
                EA.desugar_pushdown(input; model_name = String(mn))
            if fires
                @test isfile(golden_path)
                golden = EA._wire_old_spellings(JSON.parsefile(golden_path))
                @test rewritten !== input                 # the pattern fired
                @test _deep_eq(rewritten, golden)         # matches the golden
                @test EA.desugar_pushdown(rewritten) === rewritten   # idempotent
            else
                # A `fires: false` fixture is NOT rewritten — and says why.
                @test rewritten === input
            end
            if diag_path !== nothing
                @test isfile(diag_path)
                diags = mn === nothing ? EA.pushdown_diagnostics(input) :
                    EA.pushdown_diagnostics(input; model_name = String(mn))
                @test _deep_eq(diags, JSON.parsefile(diag_path))
            end
            @test _deep_eq(input, pristine)           # input not mutated
        end
    end
end

# `doc` with the equations of model `mname` spelling each reference to one of
# its own variables by its scoped name (`M.v`), as a document written from a
# flattened system does; a variable named like an index symbol of the model is
# left as written.
function _scoped(doc, mname)
    d = deepcopy(doc)
    m = d["models"][mname]
    symbols = EA._pd_index_symbols!(Set{String}(), m)
    names = Set(String(v) for v in keys(m["variables"]) if !(String(v) in symbols))
    walk(x) = x isa AbstractString ? (x in names ? "$mname.$x" : x) :
        x isa AbstractDict ? Dict{String, Any}(String(k) => walk(v) for (k, v) in x) :
        x isa AbstractVector ? Any[walk(v) for v in x] : x
    m["equations"] = walk(m["equations"])
    return d
end

@testset "Conformance: pushdown rewrite of scoped names" begin
    manifest = JSON.parsefile(_MANIFEST_PATH)
    scoped_any = false
    for fixture in manifest["fixtures"]
        (get(fixture, "fires", true) === false || haskey(fixture, "error")) && continue
        given = get(fixture, "model_name", nothing)
        @testset "$(fixture["id"])" begin
            input = EA._wire_old_spellings(JSON.parsefile(joinpath(_TESTS_DIR, String(fixture["input"]))))
            # A fixture without `model_name` has one model.
            mn = given === nothing ? String(only(keys(input["models"]))) : String(given)
            scoped = _scoped(input, mn)
            pristine = deepcopy(scoped)
            scoped_any |= !_deep_eq(scoped, input)
            golden = EA._wire_old_spellings(JSON.parsefile(joinpath(_TESTS_DIR, String(fixture["golden"]))))
            rewritten = given === nothing ? EA.desugar_pushdown(scoped) :
                EA.desugar_pushdown(scoped; model_name = mn)
            @test rewritten !== scoped
            @test _deep_eq(rewritten, golden)
            @test _deep_eq(scoped, pristine)
        end
    end
    @test scoped_any
end

end # module ConformancePushdownTests
