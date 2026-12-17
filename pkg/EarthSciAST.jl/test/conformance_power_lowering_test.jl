# Conformance harness adapter: the power-lowering corpus. Contract
# (tests/conformance/power_lowering/README.md): run `lower_powers` on each
# manifest input and deep-compare the result to the committed golden as parsed
# JSON, and the count to `fired`; assert idempotency on the golden and input
# purity. Also builds each fixture with the pass on and off and checks the
# report, and checks the rewritten forms against `^` numerically.

module ConformancePowerLoweringTests

using Test
using JSON
using EarthSciAST
const EA = EarthSciAST

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const _TESTS_DIR = joinpath(TESTUTILS_REPO_ROOT, "tests")
const _MANIFEST_PATH = joinpath(_TESTS_DIR, "conformance", "power_lowering", "manifest.json")

# Order-insensitive (keys), numeric-by-value deep equality on parsed JSON.
_deep_eq(a::AbstractDict, b::AbstractDict) =
    Set(String.(keys(a))) == Set(String.(keys(b))) &&
    all(_deep_eq(a[k], b[String(k)]) for k in keys(a))
_deep_eq(a::AbstractVector, b::AbstractVector) =
    length(a) == length(b) && all(_deep_eq(x, y) for (x, y) in zip(a, b))
_deep_eq(a::Real, b::Real) = (a isa Bool) == (b isa Bool) && isequal(Float64(a), Float64(b))
_deep_eq(a, b) = isequal(a, b)

_record(prob) = only(r for r in compiler_report(prob).passes if r.name == "power_lowering")

# The value of a rewritten tree of `x`, each operation rounded as Float64.
_eval(t::AbstractString, x) = (t == "x" || error(t); x)
_eval(t::Real, x) = Float64(t)
function _eval(t::AbstractDict, x)
    a = [_eval(c, x) for c in t["args"]]
    op = t["op"]
    op == "*" && return foldl(*, a)
    op == "/" && return a[1] / a[2]
    op == "sqrt" && return sqrt(a[1])
    op == "abs" && return abs(a[1])
    return error(op)
end

@testset "Conformance: power lowering (manifest-driven)" begin
    manifest = JSON.parsefile(_MANIFEST_PATH)
    @test manifest["category"] == "power_lowering"
    @test !isempty(manifest["fixtures"])
    for fixture in manifest["fixtures"]
        id = String(fixture["id"])
        path = joinpath(_TESTS_DIR, String(fixture["input"]))
        fires = get(fixture, "fires", true) !== false
        @testset "$(id)" begin
            input = JSON.parsefile(path)
            pristine = deepcopy(input)
            out, fired = lower_powers(input)
            @test _deep_eq(input, pristine)
            if fires
                golden = JSON.parsefile(joinpath(_TESTS_DIR, String(fixture["golden"])))
                @test fired == fixture["fired"]
                @test _deep_eq(out, golden)
                again, refired = lower_powers(golden)
                @test refired == 0
                @test _deep_eq(again, golden)
            else
                @test fired == 0
                @test _deep_eq(out, input)
            end
            on = esm_problem(path, (0.0, 1.0))
            @test _record(on).ran && (_record(on).fired > 0) == fires
            off = esm_problem(path, (0.0, 1.0); passes = "power_lowering=off")
            @test !_record(off).ran && _record(off).fired == 0
        end
    end

    @testset "the exponents rewritten" begin
        @test [c / 2 for c in -10:10 if lowers_exponent(c / 2)] == [c / 2 for c in -8:8 if c != 0]
        for c in (0, 0.25, 4.5, -4.5, 5, 1 / 3, Inf, NaN, true)
            @test !lowers_exponent(c)
        end
    end

    @testset "x^$(c): within the bound of the spec" for c in [k / 2 for k in -8:8 if k != 0]
        tree, fired = lower_powers(Dict("op" => "^", "args" => Any["x", c]))
        @test fired == 1
        bound = 2.0 + ceil(abs(c))  # esm-libraries-spec §2.5.14, "Power lowering"
        worst = 0.0
        x = 1.0e-30
        while x < 1.0e30
            exact = x^c
            if 0 < exact < Inf
                worst = max(worst, abs(_eval(tree, x) - exact) / eps(exact))
            end
            x *= 1.0137
        end
        @test worst <= bound
    end
end

end # module
