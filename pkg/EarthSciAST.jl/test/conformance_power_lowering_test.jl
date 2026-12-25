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

_power_doc(rhs) = Dict(
    "esm" => "2.6.0",
    "metadata" => Dict("name" => "Powers"),
    "models" => Dict(
        "M" => Dict(
            "variables" => Dict("x" => Dict("type" => "unknown", "units" => "1", "default" => 1.0)),
            "equations" => [Dict("lhs" => Dict("op" => "D", "args" => ["x"], "wrt" => "t"), "rhs" => rhs)],
        )
    ),
)

# Per state, the largest difference between two builds' right-hand sides with
# every state at one `x`, in units in the last place of `off`'s, over `x` from
# 1e-30 to 1e30.
function _worst_ulps(on, off)
    u, du_on, du_off = copy(on.u0), similar(on.u0), similar(off.u0)
    worst = zero(u)
    x = 1.0e-30
    while x < 1.0e30
        fill!(u, x)
        on.f!(du_on, u, on.p, 0.0)
        off.f!(du_off, u, off.p, 0.0)
        for i in eachindex(worst)
            reference = du_off[i]
            0 < reference < Inf || continue
            worst[i] = max(worst[i], abs(du_on[i] - reference) / eps(reference))
        end
        x *= 1.0137
    end
    return worst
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

    @testset "power of one preserves computed-array ghosts" begin
        path = joinpath(dirname(_MANIFEST_PATH), "fixtures", "array_gather.esm")
        doc = JSON.parsefile(path)
        lowered, _ = lower_powers(doc)
        rhs = lowered["models"]["M"]["equations"][1]["rhs"]
        canonical = deepcopy(lowered)
        canonical["models"]["M"]["equations"][1]["rhs"] =
            JSON.parse(canonical_json(EA.expression_from_json(rhs)))
        for (source, passes) in (
                (doc, nothing), (doc, "power_lowering=off"),
                (lowered, "power_lowering=off"), (canonical, "power_lowering=off"),
            )
            prob = esm_problem(source, (0.0, 1.0); passes)
            du = similar(prob.u0)
            for (i, expected) in ((2.0, 5.0), (3.0, 0.0), (0.0, 0.0), (2.5, 0.0))
                p = EA.remake_parameters(prob, Dict("M.i" => i))
                prob.f!(du, prob.u0, p, 0.0)
                @test only(du) === expected
            end
        end
        canonical["models"]["M"]["equations"][1]["rhs"]["args"][2] = 3
        prob = esm_problem(canonical, (0.0, 1.0))
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        @test only(du) === 0.0
    end

    @testset "the exponents rewritten" begin
        @test [c / 2 for c in -10:10 if lowers_exponent(c / 2)] == [c / 2 for c in -8:8 if c != 0]
        for c in (0, 0.25, 4.5, -4.5, 5, 1 / 3, Inf, NaN, true)
            @test !lowers_exponent(c)
        end
    end

    @testset "tagged power base round-trips" begin
        base = Dict("op" => "+", "args" => Any[Dict("op" => "abs", "args" => ["x"], "id" => "base"), 1])
        doc = _power_doc(Dict("op" => "^", "args" => Any[base, 2]))
        @test EA.validate(EA.load_string(JSON.json(doc))).is_valid
        lowered, fired = lower_powers(doc)
        @test fired == 0
        @test _deep_eq(lowered, doc)
        @test EA.validate(EA.load_string(JSON.json(lowered))).is_valid
    end

    # One document with a state per exponent, `D(x_n) = x_n^c`, so the sweep takes
    # one build with the pass and one without.
    @testset "x^c within the bound of the spec" begin
        exponents = Dict("x$(n)" => c for (n, c) in enumerate(k / 2 for k in -8:8 if k != 0))
        power(name, c) = Dict("op" => "^", "args" => Any[name, c])
        for c in values(exponents)
            @test last(lower_powers(_power_doc(power("x", c)))) == 1
        end
        doc = _power_doc(power("x1", exponents["x1"]))
        doc["models"]["M"] = Dict(
            "variables" => Dict(
                n => Dict("type" => "unknown", "units" => "1", "default" => 1.0) for n in keys(exponents)
            ),
            "equations" => [
                Dict("lhs" => Dict("op" => "D", "args" => [n], "wrt" => "t"), "rhs" => power(n, c))
                    for (n, c) in exponents
            ],
        )
        on = esm_problem(doc, (0.0, 1.0))
        off = esm_problem(doc, (0.0, 1.0); passes = "power_lowering=off")
        @test _record(on).fired == length(exponents)
        @test on.var_map == off.var_map
        worst = _worst_ulps(on, off)
        @testset "x^$(c)" for (n, c) in exponents
            @test worst[on.var_map["M.$(n)"]] <= 2.0 + ceil(abs(c))
        end
    end
end

end # module
