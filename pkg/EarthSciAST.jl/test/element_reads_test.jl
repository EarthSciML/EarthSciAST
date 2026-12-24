using Test
include("testutils.jl")
using EarthSciAST

# The element-read report (API_SPEC §5.8, "Element reads") on forms the shared
# suite (conformance_range_restricted_rhs_test.jl) cannot hold, because only
# this binding's native compiler builds them.

# D(z[i]) = Σ_k m[9 - k], where m is u[k] in cells 1:3 and v[k] in cells 4:8:
# the sum reads u[6:8] and v[1:5]. The subscript 9 - k takes the values k does,
# in another order, so clipping it to a region says nothing of k.
@testset "a reflected subscript of a makearray inside a reduction" begin
    op(o, args...; kw...) =
        Dict{String, Any}("op" => o, "args" => Any[args...], (String(k) => v for (k, v) in kw)...)
    faq(e, idx, ranges; kw...) =
        op("faq"; output_idx = Any[idx...], ranges = Dict{String, Any}(ranges...), expr = e, kw...)
    x = Dict{String, Any}("from" => "x")
    ddt(n) = faq(op("D", op("index", n, "i"); wrt = "t"), ["i"], ["i" => x])
    m = op(
        "makearray"; regions = Any[Any[Any[1, 3]], Any[Any[4, 8]]],
        values = Any[op("index", "u", "k"), op("index", "v", "k")]
    )
    sum_k = faq(op("index", m, op("-", 9, "k")), [], ["k" => x]; reduce = "+")
    state() = Dict{String, Any}(
        "type" => "unknown", "units" => "1", "shape" => Any["x"], "default" => 1.0
    )
    doc = Dict{String, Any}(
        "esm" => "2.4.0",
        "metadata" => Dict{String, Any}("name" => "reflected", "authors" => Any["test"]),
        "index_sets" => Dict{String, Any}("x" => Dict{String, Any}("kind" => "interval", "size" => 8)),
        "models" => Dict{String, Any}(
            "M" => Dict{String, Any}(
                "variables" => Dict{String, Any}(n => state() for n in ("u", "v", "z")),
                "equations" => Any[
                    Dict{String, Any}("lhs" => ddt("u"), "rhs" => faq(0.0, ["i"], ["i" => x])),
                    Dict{String, Any}("lhs" => ddt("v"), "rhs" => faq(0.0, ["i"], ["i" => x])),
                    Dict{String, Any}("lhs" => ddt("z"), "rhs" => faq(sum_k, ["i"], ["i" => x])),
                ]
            )
        )
    )
    prob = esm_problem(doc, (0.0, 1.0); compiler = :native, program_build = true)
    prog = select(rhs_program(prob); writes = :all, terms = :all)
    got = reads_at_cells(element_reads(prog), ["x"], [1;;])
    listed(n) = something(got[n].at, 1:8)
    @test 6:8 ⊆ listed("M.u")
    @test 1:5 ⊆ listed("M.v")
    @test !got["M.u"].exact && !got["M.v"].exact
    # What the sum reads, from the program itself.
    L = tile_layout(prog)
    base = Dict(b.name => b.base for b in L.u)
    p = prob.p
    function sums(u)
        du = fill(NaN, L.n_u)
        rhs!(du, prog, rhs_workspace(prog), u, Float64[], p, 0.0, default_forcing_set(prog))
        return du[base["M.z"]]
    end
    u0 = Float64[k + 0.25 for k in 1:L.n_u]
    for n in ("M.u", "M.v"), k in 1:8
        u = copy(u0)
        u[base[n] + k - 1] = NaN
        @test isnan(sums(u)) == (k in (n == "M.u" ? (6:8) : (1:5)))
    end
end
