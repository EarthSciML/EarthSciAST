# Differentiate the loaded library with the tree-walk runner. Keep the rings
# live as states so the same compiled RHS serves every pair and direction.
using Test
include("dual_helpers.jl")
using Random

function overlap_runner(dim)
    sets = Dict(
        k => Dict("kind" => "interval", "size" => n)
            for (k, n) in (("cells", 2), ("verts", 4), ("coords", dim))
    )
    vars = Dict(
        "r" => Dict("type" => "unknown", "units" => "1", "default" => 0.0, "shape" => ["cells", "verts", "coords"]),
        "area" => Dict("type" => "unknown", "units" => "1", "default" => 0.0)
    )
    idx = ["c", "v", "d"]
    ranges = Dict(i => Dict("from" => k) for (i, k) in zip(idx, vars["r"]["shape"]))
    name = dim == 2 ? "overlap_area_planar" : "overlap_area_spherical"
    bindings = Dict("ring_a" => "r", "cell_a" => 1, "nv_a" => 4, "ring_b" => "r", "cell_b" => 2, "nv_b" => 4)
    eqs = [
        Dict("lhs" => jfaq(jD(jidx("r", idx...)), idx, ranges), "rhs" => jfaq(0, idx, ranges)),
        Dict("lhs" => jD("area"), "rhs" => jop("apply_operator"; name, bindings)),
    ]
    doc = jdoc(vars, eqs; index_sets = sets, operator_imports = [Dict("ref" => "geometry.esm")])
    file = load_string(JSON3.write(doc); base_path = joinpath(TESTUTILS_REPO_ROOT, "lib"))
    f!, u0, p, _, vm = EarthSciAST.Internal.build(file; compiler = :native)
    function area(a, b)
        u = zeros(promote_type(typeof(first(a)[1]), typeof(first(b)[1])), length(u0))
        for (c, ring) in enumerate((a, b)), v in 1:4, d in 1:dim
            u[vm["M.r[$c,$v,$d]"]] = ring[min(v, end)][d]
        end
        return rhs_du(f!, u, p, 0.0)[vm["M.area"]]
    end
    return area
end

# Independent rational Sutherland-Hodgman clipping.
function exact_area(a, b)
    edges(r) = zip(r, circshift(r, -1))
    cross(p, q) = p[1] * q[2] - q[1] * p[2]
    twice(r) = sum(cross(p, q) for (p, q) in edges(r))
    for (p, q) in edges(twice(b) > 0 ? b : reverse(b))
        out = empty(a)
        for (v, w) in edges(a)
            g = cross(q .- p, v .- p)
            h = cross(q .- p, w .- p)
            g >= 0 && push!(out, v)
            if (g >= 0) != (h >= 0)
                push!(out, v .+ (g / (g - h)) .* (w .- v))
            end
        end
        isempty(out) && return 0
        a = out
    end
    return abs(twice(a)) / 2
end

box(x, y, u, v) = [(x, y), (u, y), (u, v), (x, v)]
square = box(0.0, 0.0, 4.0, 4.0)
cases = [
    "vertex on an edge" => ([(1.0, 4.0), (3.0, 2.5), (5.0, 4.5), (3.0, 6.0)], true),
    "vertex on an edge, from inside" => ([(1.0, 1.0), (3.0, 1.0), (2.0, 4.0)], true),
    "vertex on an edge, touching" => ([(2.0, 4.0), (3.0, 6.0), (1.0, 6.0)], true),
    "vertex on a vertex, inside" => ([(4.0, 4.0), (1.0, 3.0), (2.0, 1.0)], true),
    "vertex on a vertex, crossing" => ([(4.0, 4.0), (1.0, 3.0), (6.0, 1.0)], true),
    "vertex on a vertex, touching" => ([(4.0, 4.0), (6.0, 5.0), (5.0, 6.0)], true),
    "diagonal through two vertices" => ([(0.0, 0.0), (4.0, 4.0), (0.0, 6.0)], false),
    "edge through a vertex" => ([(2.0, 6.0), (-1.0, -1.0), (6.0, 2.0)], true),
    "nested" => (box(1.0, 1.0, 2.0, 2.0), true),
    "disjoint" => (box(9.0, 9.0, 10.0, 10.0), true),
    "identical" => (square, false),
    "identical, reversed" => (reverse(square), false),
    "nested sharing an edge" => (box(1.0, 0.0, 3.0, 2.0), false),
    "nested sharing a corner" => (box(0.0, 0.0, 2.0, 2.0), false),
    "partly collinear" => (box(2.0, 0.0, 6.0, 3.0), false),
    "partly collinear, touching" => (box(2.0, 4.0, 6.0, 7.0), false),
    "shared edge, touching" => (box(4.0, 0.0, 8.0, 4.0), false),
]
nregular = length(cases)
for m in (1.0e-15, 1.0e-14, 1.0e-13, 1.0e-12, 1.0e-10), s in (4.0, -4.0)
    push!(cases, "vertex $(s * m) off an edge" => ([(1.0, 4.0 + s * m), (3.0, 2.5), (5.0, 4.5), (3.0, 6.0)], true))
end

function unit_point((lon, lat))
    x, y = deg2rad(lon), deg2rad(lat)
    return (cos(y) * cos(x), cos(y) * sin(x), sin(y))
end

@testset "Overlap derivatives" for dim in (2, 3)
    area = overlap_runner(dim)
    if dim == 2
        for (left, slope) in ((-4.0, 4.0), (4.0, 0.0))
            b = box(left, 0.0, left + 4, 4.0)
            @test dual_derivative(t -> area(square, [(x + t, y) for (x, y) in b]), 0.0) == slope
        end
    else
        project(x, y) = (1.0, x, y) ./ sqrt(1 + x^2 + y^2)
        a = [project(x, y) for (x, y) in box(0, 0, 2, 2)]
        b = [.-project(x, y) for (x, y) in box(1, 1, 3, 3)]
        @test area(a, b) == area(a, reverse(b)) == 0.0
        # A vertex exactly opposite the vertex contributions are taken about.
        opposite = [.-p for p in a]
        for d in 1:3
            moved(t) = [p .+ t .* (1:3 .== d) for p in a]
            @test dual_derivative(t -> area(moved(t), opposite), 0.0) === 0.0
            @test dual_derivative(t -> area(opposite, moved(t)), 0.0) === 0.0
        end
    end
    sample = dim == 2 ? cases : cases[1:nregular]
    @testset "$label, swap=$swap" for (label, (ring, smooth)) in sample, swap in (false, true)
        a, b = swap ? (square, ring) : (ring, square)
        x = collect(Iterators.flatten(vcat(a, b)))
        n = length(x)
        if dim == 3
            x = 10 .* x .+ repeat([40.0, 20.0], n ÷ 2)
        end
        function rings(z)
            pts = collect(zip(z[1:2:end], z[2:2:end]))
            return pts[1:length(a)], pts[(length(a) + 1):end]
        end
        rng = Xoshiro(0)
        for i in 1:(n + 4)
            d = i <= n ? Float64.(collect(1:n) .== i) : randn(rng, n)
            z = seeded_dual.(x, d)
            if dim == 2
                got = area(rings(z)...)
                # Smaller than the smallest offset, so no crossing changes within a step.
                h = 1 // big(2)^80
                at(s) = exact_area(rings(Rational{BigInt}.(x) .+ s * h .* Rational{BigInt}.(d))...)
                mid = at(0)
                @test abs(ForwardDiff.value(got) - mid) <= 1.0e-13 * (1 + mid)
                below, above = Float64((mid - at(-1)) / h), Float64((at(1) - mid) / h)
                tol = 1.0e-9
                if smooth
                    @test abs(below - above) <= tol
                end
            else
                value(v) = area(map(r -> unit_point.(r), rings(v))...)
                got = value(z)
                mid = ForwardDiff.value(got)
                h = 1.0e-5
                below, above = (mid - value(x - h * d)) / h, (value(x + h * d) - mid) / h
                tol = 1.0e-4 * deg2rad(10)^2 / 10
            end
            @test min(below, above) - tol <= ForwardDiff.partials(got, 1) <= max(below, above) + tol
        end
    end
end
