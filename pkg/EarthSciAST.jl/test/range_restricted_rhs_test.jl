# Range-restricted, operator-restricted right-hand sides (API_SPEC §5.8,
# issue #540): selection, halo, tiles and lanes on small documents built here.
# The manifest-driven suite is conformance_range_restricted_rhs_test.jl.

using Test
include("testutils.jl")
using EarthSciAST

const RRT = EarthSciAST

# A 2-D centered five-point stencil on an `nx × ny` grid, periodic in x by
# explicit wrap regions (cell 1 reads `u[nx, j]`, cell `nx` reads `u[1, j]`),
# with a zero ghost along y.
function _rrt_doc(nx::Int, ny::Int)
    u(i, j) = Dict("op" => "index", "args" => Any["u", i, j])
    plus(a, b) = Dict("op" => "+", "args" => Any[a, b])
    minus(a, b) = Dict("op" => "-", "args" => Any[a, b])
    lap(w, e) = Dict(
        "op" => "+", "args" => Any[
            u(w, "j"), u(e, "j"),
            u("i", minus("j", 1)), u("i", plus("j", 1)),
            Dict("op" => "*", "args" => Any[-4, u("i", "j")]),
        ]
    )
    ma = Dict(
        "op" => "makearray", "args" => Any[],
        "regions" => Any[
            Any[Any[1, nx], Any[1, ny]], Any[Any[1, 1], Any[1, ny]],
            Any[Any[nx, nx], Any[1, ny]],
        ],
        "values" => Any[
            lap(minus("i", 1), plus("i", 1)), lap(nx, plus("i", 1)),
            lap(minus("i", 1), 1),
        ]
    )
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
        "ranges" => Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "y")),
        "expr" => e
    )
    lhs = faq(Dict("op" => "D", "args" => Any[u("i", "j")], "wrt" => "t"))
    rhs = faq(
        Dict(
            "op" => "*", "args" => Any[
                "k",
                Dict("op" => "index", "args" => Any[ma, "i", "j"]),
            ]
        )
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "rrt"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => nx),
            "y" => Dict("kind" => "interval", "size" => ny)
        ),
        "models" => Dict(
            "Diff" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x", "y"], "default" => 1.0),
                    "k" => Dict("type" => "parameter", "default" => 0.25)
                ),
                "equations" => Any[Dict("lhs" => lhs, "rhs" => rhs)]
            )
        )
    )
end

_rrt_bits(x) = reinterpret(UInt64, x)

# A 1-D periodic flux form on `nx` cells: the observed `F[i] = u[i]/2 - u[i-1]/4`
# (a zero ghost at `i = 1`) and `D(u[i]) = F[i+1] - F[i]`, wrapping by an
# explicit region at `i = nx`, so a tile across the seam reads `F` (and through
# it `u`) past the seam.
function _rrt_flux_doc(nx::Int)
    ix(v, i) = Dict("op" => "index", "args" => Any[v, i])
    sub(a, b) = Dict("op" => "-", "args" => Any[a, b])
    add(a, b) = Dict("op" => "+", "args" => Any[a, b])
    flux(c, w) = sub(
        Dict("op" => "*", "args" => Any[0.5, ix("u", c)]),
        Dict("op" => "*", "args" => Any[0.25, ix("u", w)])
    )
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
        "ranges" => Dict("i" => Dict("from" => "x")), "expr" => e
    )
    ma(regions, values) = Dict(
        "op" => "makearray", "args" => Any[], "regions" => regions,
        "values" => values
    )
    F = faq(flux("i", sub("i", 1)))
    du = faq(
        ix(
            ma(
                Any[Any[Any[1, nx - 1]], Any[Any[nx, nx]]],
                Any[sub(ix("F", add("i", 1)), ix("F", "i")), sub(ix("F", 1), ix("F", nx))]
            ),
            "i"
        )
    )
    lhs = faq(Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t"))
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "rrt_flux"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => nx)),
        "models" => Dict(
            "Flux" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x"], "default" => 1.0),
                    "F" => Dict("type" => "unknown", "shape" => ["x"])
                ),
                "equations" => Any[
                    Dict("lhs" => "F", "rhs" => F),
                    Dict("lhs" => lhs, "rhs" => du),
                ]
            )
        )
    )
end

# A 1-D diffusion on `nx` cells (zero ghosts) plus `Σ_k W[i,k]·k` over a
# shaped parameter `W`: the sum reads only build-time data, so the affine tier
# evaluates it into a per-box table of values.
function _rrt_table_doc(nx::Int)
    u(i) = Dict("op" => "index", "args" => Any["u", i])
    add(a, b) = Dict("op" => "+", "args" => Any[a, b])
    sub(a, b) = Dict("op" => "-", "args" => Any[a, b])
    mul(a...) = Dict("op" => "*", "args" => Any[a...])
    agg = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[],
        "ranges" => Dict("k" => Any[1, 3]),
        "expr" => mul(Dict("op" => "index", "args" => Any["W", "i", "k"]), "k")
    )
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
        "ranges" => Dict("i" => Dict("from" => "x")), "expr" => e
    )
    lhs = faq(Dict("op" => "D", "args" => Any[u("i")], "wrt" => "t"))
    rhs = faq(add(mul(0.25, add(u(sub("i", 1)), add(mul(-2, u("i")), u(add("i", 1))))), agg))
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "rrt_table"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => nx),
            "kk" => Dict("kind" => "interval", "size" => 3)
        ),
        "models" => Dict(
            "Tbl" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x"], "default" => 1.0),
                    "W" => Dict(
                        "type" => "parameter", "shape" => ["x", "kk"],
                        "default" => [
                            [sin(1.7 * i * k) + 0.05 * i for k in 1:3]
                                for i in 1:nx
                        ]
                    )
                ),
                "equations" => Any[Dict("lhs" => lhs, "rhs" => rhs)]
            )
        )
    )
end

# A 1-D document whose tile build takes every path that could cost the whole
# domain: clamped (not structurally affine) state and const subscripts, a
# shaped parameter with an inline default, one with a scalar default, and a
# const read out of range under a guard.
function _rrt_paths_doc(nx::Int)
    ix(v, a...) = Dict("op" => "index", "args" => Any[v, a...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    u(i) = ix("u", i)
    agg = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[],
        "ranges" => Dict("k" => Any[1, 3]),
        "expr" => op("*", ix("W", "i", "k"), "k")
    )
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
        "ranges" => Dict("i" => Dict("from" => "x")), "expr" => e
    )
    lap = op(
        "+", u(op("max", op("-", "i", 1), 1)), op("*", -2, u("i")),
        u(op("min", op("+", "i", 1), nx))
    )
    rhs = faq(
        op(
            "+", op("*", 0.25, lap), agg, ix("c", op("max", "i", 2)), ix("S", "i"),
            op("ifelse", op("<", "i", nx), ix("g", op("+", "i", 1)), 0)
        )
    )
    lhs = faq(Dict("op" => "D", "args" => Any[u("i")], "wrt" => "t"))
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "rrt_paths"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => nx),
            "kk" => Dict("kind" => "interval", "size" => 3)
        ),
        "models" => Dict(
            "Paths" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x"], "default" => 1.0),
                    "W" => Dict(
                        "type" => "parameter", "shape" => ["x", "kk"],
                        "default" => [
                            [sin(1.7 * i * k) + 0.05 * i for k in 1:3]
                                for i in 1:nx
                        ]
                    ),
                    "c" => Dict(
                        "type" => "parameter", "shape" => ["x"],
                        "default" => [cos(0.3 * i) for i in 1:nx]
                    ),
                    "g" => Dict(
                        "type" => "parameter", "shape" => ["x"],
                        "default" => [0.01 * i for i in 1:nx]
                    ),
                    "S" => Dict("type" => "parameter", "shape" => ["x"], "default" => 2.0)
                ),
                "equations" => Any[Dict("lhs" => lhs, "rhs" => rhs)]
            )
        )
    )
end

# An outflow along x on an `nx × ny` grid as three equations, one per region
# (the faces `i = 1` and `i = nx` and the interior), over the observed flux
# `F[i,j] = u[i,j]/2 - u[i-1,j]/4` (a zero ghost at `i = 1`), which the build
# materializes into a buffer of its own; the face `i = nx` also reads two fixed
# cells, `u[1,1]·u[2,1]`. A tile that owns no cell of a face keeps that face's
# equation over no cells.
function _rrt_faces_doc(nx::Int, ny::Int)
    ix(v, i) = Dict("op" => "index", "args" => Any[v, i, "j"])
    fx(i) = Dict("op" => "index", "args" => Any["u", i, 1])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    faq(lo, hi, e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
        "ranges" => Dict("i" => Any[lo, hi], "j" => Any[1, ny]), "expr" => e
    )
    D(lo, hi) = faq(lo, hi, Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t"))
    F = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
        "ranges" => Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "y")),
        "expr" => op(
            "-", op("*", 0.5, ix("u", "i")),
            op("*", 0.25, ix("u", op("-", "i", 1)))
        )
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "rrt_faces"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => nx),
            "y" => Dict("kind" => "interval", "size" => ny)
        ),
        "models" => Dict(
            "Faces" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x", "y"], "default" => 1.0),
                    "F" => Dict("type" => "unknown", "shape" => ["x", "y"])
                ),
                "equations" => Any[
                    Dict("lhs" => "F", "rhs" => F),
                    Dict(
                        "lhs" => D(1, 1),
                        "rhs" => faq(1, 1, op("-", ix("F", op("+", "i", 1)), op("*", 2, ix("F", "i"))))
                    ),
                    Dict(
                        "lhs" => D(2, nx - 1),
                        "rhs" => faq(2, nx - 1, op("-", ix("F", op("+", "i", 1)), ix("F", "i")))
                    ),
                    Dict(
                        "lhs" => D(nx, nx),
                        "rhs" => faq(nx, nx, op("-", op("*", fx(1), fx(2)), ix("F", "i")))
                    ),
                ]
            )
        )
    )
end

const _RRT_FIXTURES = joinpath(
    @__DIR__, "..", "..", "..", "tests", "conformance",
    "range_restricted_rhs", "fixtures"
)

# A whole-domain or tile program evaluated at a state that depends only on the
# slot, so two programs with one layout are fed the same state.
function _rrt_eval(x, p)
    L = tile_layout(x)
    u = 0.5 .+ (1:L.n_u) ./ (L.n_u + 1)
    aux = 0.25 .+ (1:L.n_aux) ./ (L.n_aux + 1)
    du = fill(NaN, L.n_u)
    rhs!(du, x, rhs_workspace(x), u, aux, p, 0.0, default_forcing_set(x))
    return du
end

_rrt_allocated(du, x, ws, u, aux, p, fs) = @allocated rhs!(du, x, ws, u, aux, p, 0.0, fs)

# The expressions of every generated function a program holds.
function _rrt_generated(x, acc = Set{String}(), seen = Set{UInt}())
    RGF = RRT.RuntimeGeneratedFunctions
    x isa RGF.RuntimeGeneratedFunction && (push!(acc, string(RGF.get_expression(x))); return acc)
    (x isa Module || x isa DataType || x isa String || x isa Symbol || isbits(x)) && return acc
    objectid(x) in seen && return acc
    push!(seen, objectid(x))
    if x isa AbstractArray || x isa Tuple || x isa AbstractDict || x isa AbstractSet
        foreach(v -> _rrt_generated(v, acc, seen), x isa AbstractDict ? values(x) : x)
        return acc
    end
    for f in fieldnames(typeof(x))
        isdefined(x, f) && _rrt_generated(getfield(x, f), acc, seen)
    end
    return acc
end

# How many numbers a program holds (its tables, its geometry, its constants).
function _rrt_data(x, n = Ref(0), seen = IdDict{Any, Nothing}())
    (x isa Module || x isa DataType || x isa String || x isa Symbol || isbits(x)) && return n[]
    haskey(seen, x) && return n[]
    seen[x] = nothing
    if x isa AbstractArray && eltype(x) <: Number
        n[] += length(x)
    elseif x isa AbstractArray || x isa Tuple || x isa AbstractDict || x isa AbstractSet
        foreach(v -> _rrt_data(v, n, seen), x isa AbstractDict ? values(x) : x)
    else
        for f in fieldnames(typeof(x))
            isdefined(x, f) && _rrt_data(getfield(x, f), n, seen)
        end
    end
    return n[]
end

# A tile of the program `prog` of a non-periodic 1-D document (or a 2-D one,
# `ny` cells along its uncut y), owned `o` with storage `st` along x, checked
# bitwise against `prog` at a state that depends only on the cell; returns the
# tile's generated code.
function _rrt_tile_code(prog, p, o, st; ny = nothing)
    n = tile_layout(prog).n_u
    nx = ny === nothing ? n : n ÷ ny
    g(c) = ny === nothing ? c[1] : (c[2] - 1) * nx + c[1]
    val(c) = 0.5 + g(c) / (n + 1)
    box(r) = ny === nothing ? ("x" => r,) : ("x" => r, "y" => 1:ny)
    tdec = Decomposition(
        axes = ny === nothing ? ["x" => (period = nothing,)] :
            ["x" => (period = nothing,), "y" => (period = nothing,)]
    )
    t = restrict(prog, tdec; owned = box(o), storage = box(st))
    b = only(tile_layout(t).u)
    uS = fill(NaN, tile_layout(t).n_u)
    for c in CartesianIndices(Tuple(b.storage))
        1 <= c[1] <= nx && (uS[RRT._tile_slot(b, Tuple(c))] = val(c))
    end
    duS = fill(NaN, length(uS))
    rhs!(duS, t, rhs_workspace(t), uS, Float64[], p, 0.0, default_forcing_set(t))
    uW = [val(Tuple(c)) for c in CartesianIndices(Tuple(only(tile_layout(prog).u).storage))]
    W = fill(NaN, n)
    rhs!(W, prog, rhs_workspace(prog), vec(uW), Float64[], p, 0.0, default_forcing_set(prog))
    @test all(
        c -> _rrt_bits(duS[RRT._tile_slot(b, Tuple(c))]) == _rrt_bits(W[g(c)]),
        CartesianIndices(Tuple(b.owned))
    )
    return _rrt_generated(t.f!)
end

# A 1-D periodic three-point stencil on `nx` cells reached as a rule template
# (`D(q, wrt: x)` fires `Lper`, whose makearray body is read through its
# view): the boundary cells read across the wrap inside template bodies, under
# a condition so the reads stay in the body (no lane the caller makes) —
# `lap_lo` directly, `lap_hi` through a nested reference to `wrap_hi`.
function _rrt_tpl_seam_doc(nx::Int)
    pin(f, at) = Dict("op" => "index", "args" => Any[f, at])
    off(k) = k == 0 ? "i" : Dict("op" => (k > 0 ? "+" : "-"), "args" => Any["i", abs(k)])
    lap3(a, b, c) = Dict("op" => "+", "args" => Any[a, Dict("op" => "*", "args" => Any[-2, b]), c])
    ref(name) = Dict(
        "op" => "apply_operator", "args" => Any[], "name" => name,
        "bindings" => Dict("f" => "f")
    )
    elem(r, e) = Dict(
        "op" => "faq", "output_idx" => Any["i"], "args" => Any["f"],
        "ranges" => Dict("i" => r), "expr" => e
    )
    gt(a) = Dict("op" => ">", "args" => Any[a, 0.9])
    tpl = Dict(
        "lap_int" => Dict(
            "params" => ["f"],
            "body" => elem(Any[2, nx - 1], lap3(pin("f", off(-1)), pin("f", off(0)), pin("f", off(1))))
        ),
        "lap_lo" => Dict(
            "params" => ["f"],
            "body" => elem(
                Any[1, 1], Dict(
                    "op" => "ifelse", "args" => Any[
                        gt(pin("f", 1)), lap3(pin("f", nx), pin("f", 1), pin("f", 2)), pin("f", nx),
                    ]
                )
            )
        ),
        "wrap_hi" => Dict(
            "params" => ["f"],
            "body" => lap3(pin("f", nx - 1), pin("f", nx), pin("f", 1))
        ),
        "lap_hi" => Dict(
            "params" => ["f"],
            "body" => elem(
                Any[nx, nx], Dict(
                    "op" => "ifelse", "args" => Any[gt(pin("f", nx)), ref("wrap_hi"), pin("f", nx)]
                )
            )
        ),
        "Lper" => Dict(
            "params" => ["f"],
            "match" => Dict("op" => "D", "args" => ["f"], "wrt" => "x"),
            "body" => Dict(
                "op" => "makearray", "args" => Any[],
                "regions" => Any[Any[Any[2, nx - 1]], Any[Any[1, 1]], Any[Any[nx, nx]]],
                "values" => Any[ref("lap_int"), ref("lap_lo"), ref("lap_hi")]
            )
        ),
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "rrt_tpl_seam"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => nx)),
        "models" => Dict(
            "T" => Dict(
                "operators" => tpl,
                "variables" => Dict(
                    "q" => Dict("type" => "unknown", "shape" => ["x"], "default" => 1.5),
                    "k" => Dict("type" => "parameter", "default" => 0.25)
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => ["q"], "wrt" => "t"),
                        "rhs" => Dict(
                            "op" => "*",
                            "args" => Any["k", Dict("op" => "D", "args" => ["q"], "wrt" => "x")]
                        )
                    ),
                ]
            )
        )
    )
end

# `_rrt_tpl_seam_doc` with the stencil applied to the OBSERVED
# `w[i] = q[i]·q[i] + 1/8` instead of the state: the rule binds the template's
# array parameter to `w`, so each boundary body reads `w` across the wrap (one
# directly, one through a nested reference).
function _rrt_tpl_seam_obs_doc(nx::Int)
    d = _rrt_tpl_seam_doc(nx)
    m = d["models"]["T"]
    q(i) = Dict("op" => "index", "args" => Any["q", i])
    m["variables"]["w"] = Dict("type" => "unknown", "shape" => ["x"])
    wdef = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
        "ranges" => Dict("i" => Dict("from" => "x")),
        "expr" => Dict("op" => "+", "args" => Any[Dict("op" => "*", "args" => Any[q("i"), q("i")]), 0.125])
    )
    m["equations"][1]["rhs"]["args"][2]["args"] = Any["w"]
    pushfirst!(m["equations"], Dict("lhs" => "w", "rhs" => wdef))
    d["metadata"]["name"] = "rrt_tpl_seam_obs"
    return d
end

# `_rrt_tpl_seam_doc` with no wrap: each boundary body reads only cells at its
# own end of the axis (`lap_lo` cells 1-3 directly, `lap_hi` cells
# `nx - 2:nx` through the nested `wrap_hi`), so a tile that owns an end
# cell reads its state array through the template's array parameter without
# crossing a seam, and shares its code with the other tiles.
function _rrt_tpl_edge_doc(nx::Int)
    d = _rrt_tpl_seam_doc(nx)
    tpl = d["models"]["T"]["operators"]
    pin(at) = Dict("op" => "index", "args" => Any["f", at])
    lap3(a, b, c) = Dict("op" => "+", "args" => Any[a, Dict("op" => "*", "args" => Any[-2, b]), c])
    lo_if = tpl["lap_lo"]["body"]["expr"]
    lo_if["args"][2] = lap3(pin(3), pin(1), pin(2))
    lo_if["args"][3] = pin(2)
    tpl["wrap_hi"]["body"] = lap3(pin(nx - 1), pin(nx), pin(nx - 2))
    tpl["lap_hi"]["body"]["expr"]["args"][3] = pin(nx - 1)
    d["metadata"]["name"] = "rrt_tpl_edge"
    return d
end

@testset "range_restricted_rhs" begin
    nx, ny = 10, 6
    prob = esm_problem(_rrt_doc(nx, ny), (0.0, 1.0))
    @test prob.build.seed isa RRT._ProgramSeed
    @test prob.build.program[] === nothing
    prog = rhs_program(prob)
    @testset "the program is built on the first rhs_program call, once" begin
        @test prob.build.program[] === prog
        @test rhs_program(prob) === prog
    end
    L = tile_layout(prog)
    u = 0.5 .+ (1:L.n_u) ./ L.n_u
    G = fill(NaN, L.n_u)
    fs = default_forcing_set(prog)
    rhs!(G, prog, rhs_workspace(prog), u, Float64[], prob.p, 0.0, fs)

    @testset "the whole-domain program is the Problem's right-hand side" begin
        du = similar(G)
        prob.f!(du, u, prob.p, 0.0)
        @test _rrt_bits.(du) == _rrt_bits.(G)
        @test [b.name for b in L.u] == ["Diff.u"]
        @test isempty(L.aux)
    end

    dec = Decomposition(axes = ["x" => (period = nx,), "y" => (period = nothing,)])

    @testset "halo" begin
        @test halo(prog, dec) == Dict(("Diff.u", "x") => (1, 1), ("Diff.u", "y") => (1, 1))
    end

    @testset "tiles partition G bitwise" begin
        seen = zeros(Int, L.n_u)
        for (xo, yo) in ((1:4, 1:3), (5:10, 1:3), (1:4, 4:6), (5:10, 4:6))
            xs, ys = (first(xo) - 1):(last(xo) + 1), (first(yo) - 1):(last(yo) + 1)
            tile = restrict(
                prog, dec; owned = ("x" => xo, "y" => yo),
                storage = ("x" => xs, "y" => ys)
            )
            T = tile_layout(tile)
            b = only(T.u)
            uS = fill(NaN, T.n_u)
            for c in CartesianIndices(Tuple(b.storage))
                gx, gy = c[1], c[2]
                1 <= gy <= ny || continue                 # dead halo stays NaN
                gx = mod1(gx, nx)                         # periodic image
                uS[RRT._tile_slot(b, (c[1], c[2]))] = u[(gy - 1) * nx + gx]
            end
            duS = fill(NaN, T.n_u)
            ws = rhs_workspace(tile)
            rhs!(duS, tile, ws, uS, Float64[], prob.p, 0.0, fs)
            owned = Set{Int}()
            for c in CartesianIndices(Tuple(b.owned))
                s = RRT._tile_slot(b, (c[1], c[2]))
                push!(owned, s)
                g = (c[2] - 1) * nx + c[1]
                @test _rrt_bits(duS[s]) == _rrt_bits(G[g])
                seen[g] += 1
            end
            @test all(k -> k in owned || isnan(duS[k]), eachindex(duS))
            noaux = Float64[]
            _rrt_allocated(duS, tile, ws, uS, noaux, prob.p, fs)
            @test _rrt_allocated(duS, tile, ws, uS, noaux, prob.p, fs) == 0
        end
        @test all(==(1), seen)
    end

    @testset "tiles share their code" begin
        # Tiles that own different region classes (the wrap columns at x = 1
        # and x = nx are owned by neither) and whose storage stays off the
        # seam emit the same code, and agree with the whole-domain program
        # bitwise. The whole-domain program keeps the optimizations a sharing
        # tile gives up: it emits what the Problem's own build emits.
        @test _rrt_generated(prog.f!) == _rrt_generated(prob.f!)
        codes = Set{String}[]
        for (xo, yo) in ((2:4, 1:3), (5:9, 4:6), (3:3, 2:5))
            xs, ys = (first(xo) - 1):(last(xo) + 1), (first(yo) - 1):(last(yo) + 1)
            tile = restrict(
                prog, dec; owned = ("x" => xo, "y" => yo),
                storage = ("x" => xs, "y" => ys)
            )
            push!(codes, _rrt_generated(tile.f!))
            b = only(tile_layout(tile).u)
            uS = fill(NaN, tile_layout(tile).n_u)
            for c in CartesianIndices(Tuple(b.storage))
                1 <= c[2] <= ny || continue
                uS[RRT._tile_slot(b, (c[1], c[2]))] = u[(c[2] - 1) * nx + c[1]]
            end
            duS = fill(NaN, length(uS))
            rhs!(
                duS, tile, rhs_workspace(tile), uS, Float64[], prob.p, 0.0,
                default_forcing_set(tile)
            )
            for c in CartesianIndices(Tuple(b.owned))
                @test _rrt_bits(duS[RRT._tile_slot(b, (c[1], c[2]))]) ==
                    _rrt_bits(G[(c[2] - 1) * nx + c[1]])
            end
        end
        @test !isempty(codes[1]) && all(==(codes[1]), codes)
        # Decomposing a program does not change what its own workspaces run.
        @test rhs_workspace(prog).shared === prog.shared
        # A caller who wants the program and its tiles to run one compiled
        # right-hand side restricts it to its whole domain: the same code as
        # the tiles, the same values, allocation-free.
        dom = ("x" => 1:nx, "y" => 1:ny)
        whole = restrict(prog, dec; owned = dom, storage = dom)
        @test _rrt_generated(whole.f!) == codes[1]
        @test tile_layout(whole).n_u == L.n_u
        ws2 = rhs_workspace(whole)
        du2 = fill(NaN, L.n_u)
        rhs!(du2, whole, ws2, u, Float64[], prob.p, 0.0, fs)
        @test _rrt_bits.(du2) == _rrt_bits.(G)
        noaux = Float64[]
        _rrt_allocated(du2, whole, ws2, u, noaux, prob.p, fs)
        @test _rrt_allocated(du2, whole, ws2, u, noaux, prob.p, fs) == 0
    end

    @testset "a tile emits a box it runs no cell of as every tile does" begin
        # Per-region equations (two faces and the interior) over a flux the
        # build materializes into its own buffer: the second tile owns no cell
        # of either face, so it keeps both face equations over no cells, and
        # reads the flux buffer there as the tile that owns a face does. Its
        # storage holds neither fixed cell `u[1,1]` nor `u[2,1]`, so both land
        # on one slot of its block, yet stay two reads, as in the first tile,
        # which stores them.
        fprob = esm_problem(_rrt_faces_doc(10, 4), (0.0, 1.0))
        fprog = rhs_program(fprob)
        codes = [
            _rrt_tile_code(fprog, fprob.p, o, st; ny = 4)
                for (o, st) in ((1:3, 0:4), (4:7, 3:8))
        ]
        @test all(==(codes[1]), codes)
    end

    @testset "a tile's build does not grow with the domain" begin
        # The per-box table of the tile's one owned box covers only the cells
        # it runs, so a tile of the same cells holds the same data at every
        # domain size, while the whole-domain program's grows with it; and it
        # emits the same code at every domain size.
        tdec = Decomposition(axes = ["x" => (period = nothing,)])
        whole, tile, codes = Int[], Int[], Set{String}[]
        for tx in (40, 400)
            tprob = esm_problem(_rrt_table_doc(tx), (0.0, 1.0))
            tprog = rhs_program(tprob)
            t = restrict(tprog, tdec; owned = ("x" => 11:14,), storage = ("x" => 10:15,))
            push!(codes, _rrt_tile_code(tprog, tprob.p, 11:14, 10:15))
            push!(whole, _rrt_data(tprog.f!))
            push!(tile, _rrt_data(t.f!))
        end
        @test whole[2] > whole[1] + 300
        @test tile[2] == tile[1]
        @test codes[2] == codes[1]
        # Every step of a tile's build that could cost the whole domain: box
        # checks of subscripts that are not structurally affine (a clamped
        # state and const subscript), a const read out of range under a
        # guard, and shaped parameters with an inline or a scalar default. A
        # tile reuses what its program's build worked out, so what its build
        # allocates grows by less than one number per added cell. A single
        # `@allocated` sample varies by a few KB from run to run, so each size
        # takes the smallest of several, and the sizes are far enough apart
        # that a fixed difference cannot pass for per-cell growth.
        alloc = Int[]
        for tx in (40, 4000)
            tprob = esm_problem(_rrt_paths_doc(tx), (0.0, 1.0))
            tprog = rhs_program(tprob)
            tx == 40 ? _rrt_tile_code(tprog, tprob.p, 11:14, 10:15) :
                restrict(tprog, tdec; owned = ("x" => 11:14,), storage = ("x" => 10:15,))
            push!(
                alloc, minimum(
                    @allocated(
                        restrict(
                            tprog, tdec; owned = ("x" => 11:14,),
                            storage = ("x" => 10:15,)
                        )
                    ) for _ in 1:5
                )
            )
        end
        @test alloc[2] - alloc[1] < 8 * (4000 - 40)
    end

    @testset "refusals" begin
        err = try
            restrict(prog, dec; owned = ("x" => 3:5, "y" => 2:4), storage = ("x" => 3:6, "y" => 1:5))
        catch e
            e
        end
        @test err isa SimulateError && err.code == "range_halo_insufficient"
        @test occursin("Diff.u", err.msg) && occursin("'x'", err.msg)
        err = try
            restrict(prog, dec; owned = ("x" => 0:4, "y" => 1:6), storage = ("x" => -1:5, "y" => 0:7))
        catch e
            e
        end
        @test err isa SimulateError && err.code == "range_box_invalid"
        err = try
            halo(prog, Decomposition(axes = ["x" => (period = 7,)]))
        catch e
            e
        end
        @test err isa SimulateError && err.code == "range_box_invalid"
        # A cell lane reads its neighbours: refused by name.
        err = try
            lanes(prog, :cells, ["x", "y"])
        catch e
            e
        end
        @test err isa RRT.EarthSciASTError && err.code == "compiler_refused_rule"
        @test occursin("lane", sprint(showerror, err))
    end

    @testset "native only" begin
        iprob = esm_problem(_rrt_doc(nx, ny), (0.0, 1.0); compiler = :interpreter)
        iprog = rhs_program(iprob)
        du = fill(NaN, L.n_u)
        rhs!(
            du, iprog, rhs_workspace(iprog), u, Float64[], iprob.p, 0.0,
            default_forcing_set(iprog)
        )
        @test _rrt_bits.(du) == _rrt_bits.(G)
        for f in (
                () -> halo(iprog, dec),
                () -> restrict(
                    iprog, dec; owned = ("x" => 1:4, "y" => 1:6),
                    storage = ("x" => 0:5, "y" => 0:7)
                ),
                () -> lanes(iprog, :cells, ["x", "y"]),
            )
            err = try
                f()
            catch e
                e
            end
            @test err isa SimulateError && err.code == "compiler_unavailable"
        end
    end

    @testset "selection" begin
        TO = TermOrigin
        du = fill(NaN, L.n_u)
        for terms in (:all, [TO(component = "Diff")])
            sel = select(prog; terms)
            fill!(du, NaN)
            rhs!(du, sel, rhs_workspace(sel), u, Float64[], prob.p, 0.0, fs)
            @test _rrt_bits.(du) == _rrt_bits.(G)
        end
        zero = select(prog; terms = [TO(component = "Nobody")])
        rhs!(du, zero, rhs_workspace(zero), u, Float64[], prob.p, 0.0, fs)
        @test all(==(0.0), du)
        err = try
            select(prog; writes = String[], terms = :all)
        catch e
            e
        end
        @test err isa SimulateError && err.code == "range_selection_writes_incomplete"
        @test occursin("Diff.u", err.msg)
    end

    @testset "rhs ranges clip by position when the index names differ" begin
        lhs = RRT.OpExpr(
            "faq", RRT.ASTExpr[]; output_idx = Any["_mo0", "_mo1"],
            ranges = Dict{String, Any}("_mo0" => Any[1, nx], "_mo1" => Any[1, ny]),
            expr_body = RRT.OpExpr(
                "D", RRT.ASTExpr[
                    RRT.OpExpr(
                        "index",
                        RRT.ASTExpr[
                            RRT.VarExpr("w"), RRT.VarExpr("_mo0"),
                            RRT.VarExpr("_mo1"),
                        ]
                    ),
                ]; wrt = "t"
            )
        )
        body = RRT.OpExpr(
            "index", RRT.ASTExpr[
                RRT.VarExpr("u"), RRT.VarExpr("a"),
                RRT.VarExpr("b"),
            ]
        )
        rhs = RRT.OpExpr(
            "faq", RRT.ASTExpr[]; output_idx = Any["b", "a"],
            ranges = Dict{String, Any}("a" => Any[1, ny], "b" => Any[1, nx]),
            expr_body = body
        )
        clips = Dict{String, Any}("_mo0" => Any[3, 5], "_mo1" => Any[2, 2])
        out = RRT._clip_rhs_ranges(rhs, ["_mo0", "_mo1"], clips)
        @test out.ranges["b"] == Any[3, 5] && out.ranges["a"] == Any[2, 2]
        # A lower-rank right-hand side keeps the left-hand loops it names.
        low = RRT.OpExpr(
            "faq", RRT.ASTExpr[]; output_idx = Any["_mo1"],
            ranges = Dict{String, Any}("_mo1" => Any[1, ny]), expr_body = body
        )
        out = RRT._clip_rhs_ranges(low, ["_mo0", "_mo1"], clips)
        @test out.ranges["_mo1"] == Any[2, 2]
    end

    @testset "a selection of a selection composes" begin
        TO = TermOrigin
        sprob = esm_problem(joinpath(_RRT_FIXTURES, "selection_two_operator.esm"), (0.0, 1.0))
        sp = rhs_program(sprob)
        chem = select(sp; terms = [TO(component = "Chem")])
        both = select(sp; terms = [TO(component = "Chem"), TO(component = "Adv")])
        adv = select(sp; terms = [TO(component = "Adv")])
        # terms intersect: {Chem, Adv} ∩ {Chem} is Chem, Adv ∩ Chem is nothing.
        @test _rrt_bits.(_rrt_eval(select(both; terms = [TO(component = "Chem")]), sprob.p)) ==
            _rrt_bits.(_rrt_eval(chem, sprob.p))
        @test all(==(0.0), _rrt_eval(select(adv; terms = [TO(component = "Chem")]), sprob.p))
        @test _rrt_bits.(_rrt_eval(select(adv; terms = :all), sprob.p)) ==
            _rrt_bits.(_rrt_eval(adv, sprob.p))
        # writes = :all is the program's own writes.
        no2 = select(sp; writes = ["Chem.NO2"], terms = [TO(coupling = 0)])
        @test [b.name for b in tile_layout(no2).aux] == ["Chem.O3"]
        @test [b.name for b in tile_layout(select(no2)).u] == ["Chem.NO2"]
        @test _rrt_bits.(_rrt_eval(select(no2), sprob.p)) ==
            _rrt_bits.(_rrt_eval(no2, sprob.p))
        # A variable the program only reads cannot be written.
        err = caught(() -> select(no2; writes = ["Chem.O3"]))
        @test err isa SimulateError && occursin("Chem.O3", err.msg)
        # Kept contributions to a variable left out of `writes` still raise.
        emis = select(sp; writes = ["Chem.NO2", "Chem.O3"], terms = [TO(coupling = 0)])
        err = caught(() -> select(emis; writes = ["Chem.O3"]))
        @test err isa SimulateError && err.code == "range_selection_writes_incomplete"
        @test occursin("Chem.NO2", err.msg)
    end

    @testset "workspaces share nothing mutable" begin
        tile = restrict(
            prog, dec; owned = ("x" => 1:4, "y" => 1:6),
            storage = ("x" => 0:5, "y" => 0:7)
        )
        w1, w2 = rhs_workspace(tile), rhs_workspace(tile)
        @test w1.f! !== tile.f! && w2.f! !== w1.f!
        other = restrict(
            prog, dec; owned = ("x" => 5:10, "y" => 1:6),
            storage = ("x" => 4:11, "y" => 0:7)
        )
        T = tile_layout(tile)
        err = caught(
            () -> rhs!(
                zeros(T.n_u), tile, rhs_workspace(other), zeros(T.n_u),
                Float64[], prob.p, 0.0, default_forcing_set(tile)
            )
        )
        @test err isa ArgumentError

        # Lanes: concurrent calls through one workspace per task agree bitwise
        # with one caller's.
        lprob = esm_problem(joinpath(_RRT_FIXTURES, "lanes_column.esm"), (0.0, 1.0))
        lp = lanes(rhs_program(lprob), :columns, ["lon", "lat"]; chunk = 4)
        LL = lane_layout(lp)
        all_cells = Int32[Int32(c[d]) for d in 1:2, c in vec(collect(Iterators.product(1:5, 1:4)))]
        batches = [all_cells[:, circshift(1:20, k)[1:8]] for k in 0:7]
        state(L, nper, k) = [0.5 + 0.001 * k + j / (nper * L + 1) for j in 1:(nper * L)]
        function run!(ws, k)
            cells = batches[mod1(k, length(batches))]
            du = fill(NaN, LL.n_u * 8)
            rhs!(
                du, lp, ws, state(8, LL.n_u, k), state(8, LL.n_aux, k), lprob.p, 0.0,
                default_forcing_set(lp), cells, 7
            )
            return du
        end
        ws0 = rhs_workspace(lp)
        nt = 4
        want = [_rrt_bits.(run!(ws0, k)) for k in 1:(40 + nt)]
        wss = [rhs_workspace(lp) for _ in 1:nt]
        @test wss[1].lbufs[1] !== ws0.lbufs[1] && wss[1].f! !== ws0.f!
        got = Vector{Any}(undef, nt)
        @sync for w in 1:nt
            Threads.@spawn begin
                got[w] = [_rrt_bits.(run!(wss[w], k + w)) for k in 1:40]
            end
        end
        @test all(w -> all(k -> got[w][k] == want[k + w], 1:40), 1:nt)
    end

    @testset "a tile across the periodic seam stores only its storage" begin
        bx = 64
        bprob = esm_problem(_rrt_doc(bx, ny), (0.0, 1.0))
        bprog = rhs_program(bprob)
        BL = tile_layout(bprog)
        bu = 0.5 .+ (1:BL.n_u) ./ BL.n_u
        BG = fill(NaN, BL.n_u)
        rhs!(
            BG, bprog, rhs_workspace(bprog), bu, Float64[], bprob.p, 0.0,
            default_forcing_set(bprog)
        )
        bdec = Decomposition(axes = ["x" => (period = bx,), "y" => (period = nothing,)])
        for (xo, xs) in ((1:4, 0:5), ((bx - 3):bx, (bx - 4):(bx + 1)), (1:2, -1:3))
            tile = restrict(
                bprog, bdec; owned = ("x" => xo, "y" => 1:ny),
                storage = ("x" => xs, "y" => 0:(ny + 1))
            )
            # One slot per in-domain storage cell: the cells past the seam are
            # a block of their own, not the rest of the axis.
            @test length(tile.internal) == length(xs) * ny
            T = tile_layout(tile)
            b = only(T.u)
            uS = fill(NaN, T.n_u)
            for c in CartesianIndices(Tuple(b.storage))
                1 <= c[2] <= ny || continue
                uS[RRT._tile_slot(b, (c[1], c[2]))] = bu[(c[2] - 1) * bx + mod1(c[1], bx)]
            end
            duS = fill(NaN, T.n_u)
            rhs!(
                duS, tile, rhs_workspace(tile), uS, Float64[], bprob.p, 0.0,
                default_forcing_set(tile)
            )
            ok = true
            for c in CartesianIndices(Tuple(b.owned))
                ok &= _rrt_bits(duS[RRT._tile_slot(b, (c[1], c[2]))]) ==
                    _rrt_bits(BG[(c[2] - 1) * bx + c[1]])
            end
            @test ok
        end
    end

    @testset "a template body read past the seam is a seam instance" begin
        tx = 12
        dir = mktempdir()
        fix = joinpath(dir, "rrt_tpl_seam.esm")
        open(io -> RRT.JSON3.write(io, _rrt_tpl_seam_doc(tx)), fix, "w")
        tprob = esm_problem(fix, (0.0, 1.0))
        tprog = rhs_program(tprob)
        # The expanded document: the same right-hand side, every reference
        # replaced by its expansion.
        xprob = esm_problem(RRT.Expand(RRT.load_path(fix)), (0.0, 1.0))
        xprog = rhs_program(xprob)
        TL = tile_layout(tprog)
        tdec = Decomposition(axes = ["x" => (period = tx,)])
        @test halo(tprog, tdec) == Dict(("T.q", "x") => (1, 1))
        # Two states, so each boundary takes both branches of its condition.
        for tu in (0.5 .+ sin.(1:TL.n_u), 1.5 .- sin.(1:TL.n_u))
            whole(prog) = (
                du = fill(NaN, TL.n_u); rhs!(
                    du, prog, rhs_workspace(prog), tu, Float64[], tprob.p, 0.0,
                    default_forcing_set(prog)
                ); du
            )
            TG = whole(tprog)
            @test all(isfinite, TG)
            @test _rrt_bits.(TG) == _rrt_bits.(whole(xprog))
            seen = zeros(Int, tx)
            for (xo, xs) in ((1:4, 0:5), (5:8, 4:9), (9:tx, 8:(tx + 1)))
                tile = restrict(tprog, tdec; owned = ("x" => xo,), storage = ("x" => xs,))
                T = tile_layout(tile)
                # Only a tile whose storage crosses the seam has a far block.
                @test length(RRT._layout_blocks(tile.internal)) == (xo == 5:8 ? 1 : 2)
                uS = fill(NaN, T.n_u)
                for b in T.u, c in CartesianIndices(Tuple(b.storage))
                    uS[RRT._tile_slot(b, Tuple(c))] = tu[mod1(c[1], tx)]
                end
                duS = fill(NaN, T.n_u)
                rhs!(
                    duS, tile, rhs_workspace(tile), uS, Float64[], tprob.p, 0.0,
                    default_forcing_set(tile)
                )
                b = first(T.u)
                for c in xo
                    seen[c] += _rrt_bits(duS[RRT._tile_slot(b, (c,))]) == _rrt_bits(TG[c])
                end
            end
            @test all(==(1), seen)
        end
    end

    @testset "a template body read of an observed past the seam is evaluated lazily" begin
        # The body's read of `w` past the seam is the observed's definition on
        # the far side, bound to the seam instance as an array expression and
        # evaluated at the cell the body reads (no buffer, no inlined body).
        tx = 12
        dir = mktempdir()
        fix = joinpath(dir, "rrt_tpl_seam_obs.esm")
        open(io -> RRT.JSON3.write(io, _rrt_tpl_seam_obs_doc(tx)), fix, "w")
        tprob = esm_problem(fix, (0.0, 1.0))
        tprog = rhs_program(tprob)
        xprob = esm_problem(RRT.Expand(RRT.load_path(fix)), (0.0, 1.0))
        xprog = rhs_program(xprob)
        TL = tile_layout(tprog)
        tdec = Decomposition(axes = ["x" => (period = tx,)])
        @test halo(tprog, tdec) == Dict(("T.q", "x") => (1, 1))
        for tu in (0.5 .+ sin.(1:TL.n_u), 1.5 .- sin.(1:TL.n_u))
            whole(prog) = (
                du = fill(NaN, TL.n_u); rhs!(
                    du, prog, rhs_workspace(prog), tu, Float64[], tprob.p, 0.0,
                    default_forcing_set(prog)
                ); du
            )
            TG = whole(tprog)
            @test all(isfinite, TG)
            @test _rrt_bits.(TG) == _rrt_bits.(whole(xprog))
            seen = zeros(Int, tx)
            for (xo, xs) in ((1:4, 0:5), (5:8, 4:9), (9:tx, 8:(tx + 1)))
                tile = restrict(tprog, tdec; owned = ("x" => xo,), storage = ("x" => xs,))
                T = tile_layout(tile)
                # The far side of `w` reads the far block of `q`.
                @test length(RRT._layout_blocks(tile.internal)) == (xo == 5:8 ? 1 : 2)
                uS = fill(NaN, T.n_u)
                for b in T.u, c in CartesianIndices(Tuple(b.storage))
                    uS[RRT._tile_slot(b, Tuple(c))] = tu[mod1(c[1], tx)]
                end
                duS = fill(NaN, T.n_u)
                rhs!(
                    duS, tile, rhs_workspace(tile), uS, Float64[], tprob.p, 0.0,
                    default_forcing_set(tile)
                )
                b = first(T.u)
                for c in xo
                    seen[c] += _rrt_bits(duS[RRT._tile_slot(b, (c,))]) == _rrt_bits(TG[c])
                end
            end
            @test all(==(1), seen)
        end
    end

    @testset "a template body read of an end cell in a tile that shares its code" begin
        # The state array is passed to the boundary bodies addressed through
        # the tile's own layout: the tile that owns cell `tx` reads the cells
        # it stores, and the boxes a tile owns no cell of (still evaluated
        # ahead of their empty loops) read nothing outside its storage.
        tx = 12
        dir = mktempdir()
        fix = joinpath(dir, "rrt_tpl_edge.esm")
        open(io -> RRT.JSON3.write(io, _rrt_tpl_edge_doc(tx)), fix, "w")
        tprob = esm_problem(fix, (0.0, 1.0))
        tprog = rhs_program(tprob)
        TL = tile_layout(tprog)
        tdec = Decomposition(axes = ["x" => (;)])
        @test halo(tprog, tdec) == Dict(("T.q", "x") => (2, 2))
        for tu in (0.5 .+ sin.(1:TL.n_u), 1.5 .- sin.(1:TL.n_u))
            TG = fill(NaN, TL.n_u)
            rhs!(
                TG, tprog, rhs_workspace(tprog), tu, Float64[], tprob.p, 0.0,
                default_forcing_set(tprog)
            )
            @test all(isfinite, TG)
            seen = zeros(Int, tx)
            for (xo, xs) in ((1:4, 1:6), (5:8, 3:10), (9:tx, 7:tx))
                tile = restrict(tprog, tdec; owned = ("x" => xo,), storage = ("x" => xs,))
                T = tile_layout(tile)
                b = only(T.u)
                uS = fill(NaN, T.n_u)
                for c in xs
                    uS[RRT._tile_slot(b, (c,))] = tu[c]
                end
                duS = fill(NaN, T.n_u)
                rhs!(
                    duS, tile, rhs_workspace(tile), uS, Float64[], tprob.p, 0.0,
                    default_forcing_set(tile)
                )
                for c in xo
                    seen[c] += _rrt_bits(duS[RRT._tile_slot(b, (c,))]) == _rrt_bits(TG[c])
                end
            end
            @test all(==(1), seen)
        end
    end

    @testset "an observed read past the seam is evaluated there" begin
        fx = 40
        fprob = esm_problem(_rrt_flux_doc(fx), (0.0, 1.0))
        fprog = rhs_program(fprob)
        FL = tile_layout(fprog)
        fu = 0.5 .+ (1:FL.n_u) ./ (FL.n_u + 7)
        FG = fill(NaN, FL.n_u)
        rhs!(
            FG, fprog, rhs_workspace(fprog), fu, Float64[], fprob.p, 0.0,
            default_forcing_set(fprog)
        )
        fdec = Decomposition(axes = ["x" => (period = fx,)])
        @test halo(fprog, fdec) == Dict(("Flux.u", "x") => (1, 1))
        seen = zeros(Int, fx)
        for (xo, xs) in ((1:4, 0:5), (5:(fx - 4), 4:(fx - 3)), ((fx - 3):fx, (fx - 4):(fx + 1)))
            tile = restrict(fprog, fdec; owned = ("x" => xo,), storage = ("x" => xs,))
            @test length(tile.internal) <= length(xs)
            b = only(tile_layout(tile).u)
            uS = [fu[mod1(c, fx)] for c in xs]
            duS = fill(NaN, length(xs))
            rhs!(
                duS, tile, rhs_workspace(tile), uS, Float64[], fprob.p, 0.0,
                default_forcing_set(tile)
            )
            for c in xo
                seen[c] += _rrt_bits(duS[RRT._tile_slot(b, (c,))]) == _rrt_bits(FG[c])
            end
        end
        @test all(==(1), seen)
        # The last tile reads `F[1]`, and through it `u[1]`, past the seam.
        hi = restrict(
            fprog, fdec; owned = ("x" => (fx - 3):fx,),
            storage = ("x" => (fx - 4):(fx + 1),)
        )
        @test [(b.name, b.lo, b.hi) for b in RRT._layout_blocks(hi.internal)] ==
            [("Flux.u", [fx - 4], [fx]), ("__seam_1__Flux.u", [1], [1])]
    end
end

# U19: lanes each at their own time. Every lane equals the one-time call and
# the whole-domain program at its own time, bit for bit, whatever the other
# lanes' times: `t` read directly, through a 0-d observed, a 0-d observed of an
# observed and an array observed, all in one call.
# One model `M` over `index_sets` whose `D(u[i])` reads the observed `rate[i]`,
# built from `defs`, the equations that define `rate` and what it reads.
function _rrt_rate_doc(index_sets, cells, variables, defs)
    ix(v, i) = Dict("op" => "index", "args" => Any[v, i])
    du = Dict(
        "lhs" => Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
            "ranges" => Dict("i" => Dict("from" => cells)),
            "expr" => Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t")
        ),
        "rhs" => Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
            "ranges" => Dict("i" => Dict("from" => cells)),
            "expr" => Dict("op" => "*", "args" => Any[-1.0, ix("rate", "i"), ix("u", "i")])
        )
    )
    vars = merge(
        Dict{String, Any}(
            "u" => Dict("type" => "unknown", "units" => "1", "shape" => [cells], "default" => 1.0),
            "rate" => Dict("type" => "unknown", "units" => "1", "shape" => [cells])
        ),
        variables
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "rrt_names"),
        "index_sets" => index_sets,
        "models" => Dict("M" => Dict("variables" => vars, "equations" => Any[defs..., du]))
    )
end

# A selection keeps a definition a kept one names by a string rather than an
# expression: a `join.on` key column, a ragged set's `offsets`.
@testset "a selection keeps the definitions a node names by string" begin
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    p(shape, default) = Dict("type" => "parameter", "units" => "1", "shape" => [shape], "default" => default)
    o(shape...) = Dict("type" => "unknown", "units" => "1", "shape" => collect(shape))
    konst(v) = Dict("op" => "const", "args" => Any[], "value" => v)
    # `rate[c] = Σ_k cap[k]` over the classes whose id is the cell's computed
    # `cell_class[c]`, which only the `join.on` pair reads.
    join_doc = _rrt_rate_doc(
        Dict("cell" => Dict("kind" => "interval", "size" => 4), "cls" => Dict("kind" => "interval", "size" => 2)),
        "cell",
        Dict{String, Any}(
            "frac" => p("cell", [0.2, 0.7, 0.9, 0.1]), "cls_id" => p("cls", [1, 2]),
            "cap" => p("cls", [3.0, 5.0]), "cell_class" => o("cell")
        ),
        Any[
            Dict(
                "lhs" => "cell_class", "rhs" => Dict(
                    "op" => "faq", "args" => Any[], "output_idx" => Any["c"],
                    "ranges" => Dict("c" => Dict("from" => "cell")),
                    "expr" => Dict(
                        "op" => "ifelse",
                        "args" => Any[Dict("op" => ">", "args" => Any[ix("frac", "c"), 0.5]), 2, 1]
                    )
                )
            ),
            Dict(
                "lhs" => "rate", "rhs" => Dict(
                    "op" => "faq", "args" => Any[], "reduce" => "+", "output_idx" => Any["c"],
                    "ranges" => Dict("c" => Dict("from" => "cell"), "k" => Dict("from" => "cls")),
                    "join" => Any[Dict("on" => Any[Any["cell_class", "cls_id"]])],
                    "expr" => ix("cap", "k")
                )
            ),
        ]
    )
    # `rate[i]` sums each parent's members over the ragged set whose `offsets`
    # is the observed `count`, which no expression reads.
    ragged_doc = _rrt_rate_doc(
        Dict(
            "parents" => Dict("kind" => "interval", "size" => 3),
            "slots" => Dict("kind" => "interval", "size" => 3),
            "flat" => Dict("kind" => "interval", "size" => 6),
            "members_of_parent" => Dict(
                "kind" => "ragged", "of" => ["parents"], "offsets" => "count", "values" => "member"
            )
        ),
        "parents",
        Dict{String, Any}("count" => o("parents"), "member" => o("parents", "slots"), "value" => o("flat")),
        Any[
            Dict("lhs" => "count", "rhs" => konst([1, 2, 3])),
            Dict("lhs" => "member", "rhs" => konst([[1, 0, 0], [2, 3, 0], [4, 5, 6]])),
            Dict("lhs" => "value", "rhs" => konst([10, 20, 30, 40, 50, 60])),
            Dict(
                "lhs" => "rate", "rhs" => Dict(
                    "op" => "faq", "args" => Any[], "semiring" => "sum_product", "output_idx" => Any["i"],
                    "ranges" => Dict(
                        "i" => Dict("from" => "parents"),
                        "j" => Dict("from" => "members_of_parent", "of" => ["i"])
                    ),
                    "expr" => ix("value", ix("member", "i", "j"))
                )
            ),
        ]
    )
    @testset "keeps $named" for (doc, named, rate) in (
            (join_doc, "M.cell_class", [3.0, 5.0, 5.0, 3.0]),
            (ragged_doc, "M.count", [10.0, 50.0, 150.0]),
        )
        prob = esm_problem(doc, (0.0, 1.0))
        prog = rhs_program(prob)
        sel = select(prog)
        @test haskey(sel.flat.observed_variables, named)
        whole = _rrt_eval(prog, prob.p)
        @test _rrt_bits.(_rrt_eval(sel, prob.p)) == _rrt_bits.(whole)
        L = tile_layout(prog)
        @test whole == -rate .* (0.5 .+ (1:L.n_u) ./ (L.n_u + 1))
    end

    @testset "uses the scoped ragged factor" begin
        doc = deepcopy(ragged_doc)
        model = doc["models"]["M"]
        model["variables"]["count"] = p("parents", [1, 2, 3])
        filter!(eq -> eq["lhs"] != "count", model["equations"])
        model["subsystems"] = Dict(
            "Child" => Dict(
                "variables" => Dict(
                    "w" => Dict("type" => "unknown", "default" => 1.0),
                    "count" => Dict("type" => "unknown")
                ),
                "equations" => [
                    Dict("lhs" => jD("w"), "rhs" => 0.0),
                    Dict("lhs" => "count", "rhs" => "w"),
                ]
            )
        )
        prob = esm_problem(doc, (0.0, 1.0))
        sel = select(rhs_program(prob); writes = ["M.u"], terms = [TermOrigin(component = "M")])
        @test tile_layout(sel).n_aux == 0
        @test !haskey(sel.flat.observed_variables, "M.Child.count")
        @test _rrt_eval(sel, prob.p) == -[10.0, 50.0, 150.0] .* (0.5 .+ (1:3) ./ 4)
    end

    @testset "keeps the bare offsets when declared factors tie" begin
        doc = deepcopy(ragged_doc)
        model = doc["models"]["M"]
        model["equations"][1]["rhs"] = konst([1, 1, 1])
        rate = only(eq["rhs"] for eq in model["equations"] if eq["lhs"] == "rate")
        rate["expr"] = jop("*", ix("count", "i"), rate["expr"])
        doc["models"]["Other"] = Dict{String, Any}(
            "variables" => Dict("count" => o("parents")),
            "equations" => [Dict("lhs" => "count", "rhs" => konst([2, 2, 2]))]
        )
        prob = esm_problem(doc, (0.0, 1.0); const_arrays = Dict("count" => [1, 2, 3]))
        prog = rhs_program(prob)
        whole = _rrt_eval(prog, prob.p)
        @test whole == -[10.0, 50.0, 150.0] .* (0.5 .+ (1:3) ./ 4)
        sel = select(prog)
        @test !haskey(sel.flat.observed_variables, "Other.count")
        @test _rrt_eval(sel, prob.p) == whole
        @test _rrt_eval(select(sel), prob.p) == whole
    end
end

@testset "selection follows a derived range in a specialized operator" begin
    call(name, set) = jop("apply_operator"; name, bindings = Dict("S" => set))
    doc = jdoc(
        Dict(
            "u" => Dict("type" => "unknown", "default" => 0.0),
            "active" => Dict("type" => "unknown", "shape" => ["active_cells"])
        ),
        [
            Dict(
                "lhs" => "active",
                "rhs" => jop(
                    "faq"; id = "active_producer", semiring = "bool_and_or", distinct = true,
                    output_idx = ["p"], ranges = Dict("i" => Dict("from" => "cells")),
                    key = "i", expr = jop("true")
                )
            ),
            Dict("lhs" => jD("u"), "rhs" => call("count", "active_cells")),
        ];
        index_sets = Dict(
            "cells" => Dict("kind" => "interval", "size" => 3),
            "active_cells" => Dict("kind" => "derived", "from_faq" => "active_producer")
        ),
        operators = Dict(
            "count" => Dict("params" => ["S"], "body" => call("reduce", "S")),
            "reduce" => Dict("params" => ["S"], "body" => jfaq(1, [], Dict("i" => Dict("from" => "S"))))
        )
    )
    prob = esm_problem(doc, (0.0, 1.0))
    prog = rhs_program(prob)
    @test _rrt_eval(prog, prob.p) == [3.0]
    @test _rrt_eval(select(prog), prob.p) == [3.0]
end

@testset "an index set does not read a same-named observed" begin
    axis = "Ocean.depth"
    ranges = Dict("i" => Dict("from" => axis))
    doc = jdoc(
        Dict("u" => Dict("type" => "unknown", "shape" => [axis], "default" => 1.0)),
        [
            Dict(
                "lhs" => jfaq(jD(jidx("u", "i")), ["i"], ranges),
                "rhs" => jfaq(jop("-", jidx("u", "i")), ["i"], ranges)
            ),
        ];
        name = "Tracer", index_sets = Dict(axis => Dict("kind" => "interval", "size" => 2))
    )
    doc["models"]["Ocean"] = Dict{String, Any}(
        "variables" => Dict(
            "surface" => Dict("type" => "unknown", "default" => 1.0),
            "depth" => Dict("type" => "unknown")
        ),
        "equations" => [
            Dict("lhs" => jD("surface"), "rhs" => 0.0),
            Dict("lhs" => "depth", "rhs" => "surface"),
        ]
    )
    prob = esm_problem(doc, (0.0, 1.0))
    sel = select(rhs_program(prob); writes = ["Tracer.u"], terms = [TermOrigin(component = "Tracer")])
    @test tile_layout(sel).n_aux == 0
    @test !haskey(sel.flat.observed_variables, axis)
    @test _rrt_eval(sel, prob.p) == -(0.5 .+ (1:2) ./ 3)
end

@testset "lanes at their own times" begin
    ix(v, i) = Dict("op" => "index", "args" => Any[v, i])
    doc = Dict(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "lanetime", "authors" => ["test"]),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => 5)),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"], "default" => 1.0),
                    "c" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => ["x"],
                        "default" => [0.5, 1.5, 2.5, 3.5, 4.5]
                    ),
                    "k" => Dict("type" => "unknown", "units" => "1"),
                    "k0" => Dict("type" => "unknown", "units" => "1"),
                    "a" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"])
                ),
                "equations" => Any[
                    Dict("lhs" => "k0", "rhs" => Dict("op" => "+", "args" => Any[1.0, Dict("op" => "sin", "args" => Any["t"])])),
                    Dict("lhs" => "k", "rhs" => Dict("op" => "*", "args" => Any[0.5, "k0"])),
                    # An array observed of `t` and of a 0-d observed of `t`.
                    Dict(
                        "lhs" => "a", "rhs" => Dict(
                            "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
                            "ranges" => Dict("i" => Dict("from" => "x")),
                            "expr" => Dict("op" => "+", "args" => Any[Dict("op" => "*", "args" => Any[ix("c", "i"), "t"]), "k0"])
                        )
                    ),
                    Dict(
                        "lhs" => Dict(
                            "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
                            "ranges" => Dict("i" => Dict("from" => "x")),
                            "expr" => Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t")
                        ),
                        "rhs" => Dict(
                            "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
                            "ranges" => Dict("i" => Dict("from" => "x")),
                            "expr" => Dict(
                                "op" => "+", "args" => Any[
                                    Dict("op" => "*", "args" => Any[-1.0, "k", ix("u", "i")]),
                                    ix("a", "i"),
                                ]
                            )
                        )
                    ),
                ]
            )
        )
    )
    path = joinpath(mktempdir(), "lanetime.esm")
    write(path, EarthSciAST.JSON3.write(doc))
    prob = esm_problem(path, (0.0, 1.0))
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    LL = lane_layout(lp)
    L = 4
    cells = Int32[4 1 3 2]
    u = [0.7, 1.3, 2.1, 0.0]
    ts = [0.3, 2.0, 7.25]
    fs = default_forcing_set(lp)
    ws = rhs_workspace(lp)
    du = fill(NaN, LL.n_u * L)
    rhs!(du, lp, ws, u, Float64[], prob.p, ts, fs, cells, 3)
    for l in 1:3
        one = fill(NaN, LL.n_u * L)
        rhs!(one, lp, ws, u, Float64[], prob.p, ts[l], fs, cells, 3)
        @test reinterpret(UInt64, du[l]) == reinterpret(UInt64, one[l])
    end
    # The whole-domain program at each lane's own time: one pass over a batch
    # at mixed times (0-d observeds of `t` are computed per lane).
    prog = rhs_program(prob)
    uw = [1.0, 2.1, 0.7, 1.3, 0.9]    # cells 4, 1, 3 hold u[4], u[1], u[3]
    uw[4], uw[1], uw[3] = u[1], u[2], u[3]
    for l in 1:3
        dw = fill(NaN, 5)
        rhs!(dw, prog, rhs_workspace(prog), uw, Float64[], prob.p, ts[l], default_forcing_set(prog))
        @test reinterpret(UInt64, du[l]) == reinterpret(UInt64, dw[cells[1, l]])
    end
    # Equal times: the one-time call.
    du2 = fill(NaN, LL.n_u * L)
    rhs!(du2, lp, ws, u, Float64[], prob.p, [2.0, 2.0, 2.0], fs, cells, 3)
    one = fill(NaN, LL.n_u * L)
    rhs!(one, lp, ws, u, Float64[], prob.p, 2.0, fs, cells, 3)
    @test reinterpret.(UInt64, du2[1:3]) == reinterpret.(UInt64, one[1:3])
    @test_throws DimensionMismatch rhs!(du2, lp, ws, u, Float64[], prob.p, [1.0], fs, cells, 3)
end

# `:cells` lanes over no index set (a model of 0-d states, which
# EarthSciIntegrator runs under `dt_scope: cell`): each lane is the whole
# model, its states, its observed of a state and `t` its own. The Rust
# binding's `lanes_over_no_index_set_run_a_scalar_model` runs the same model.
@testset "lanes over no index set run a scalar model" begin
    doc = Dict(
        "esm" => "1.2.0",
        "metadata" => Dict("name" => "scalar_lanes", "authors" => ["test"]),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "units" => "1", "default" => 1.0),
                    "v" => Dict("type" => "unknown", "units" => "1", "default" => 2.0),
                    "w" => Dict("type" => "unknown", "units" => "1"),
                    "k" => Dict("type" => "parameter", "units" => "1/s", "default" => 2.0)
                ),
                "equations" => Any[
                    Dict("lhs" => "w", "rhs" => Dict("op" => "*", "args" => Any["u", "v"])),
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => Any["u"], "wrt" => "t"),
                        "rhs" => Dict(
                            "op" => "+", "args" => Any[
                                Dict("op" => "*", "args" => Any[Dict("op" => "-", "args" => Any["k"]), "u"]),
                                Dict("op" => "sin", "args" => Any[Dict("op" => "*", "args" => Any[3.0, "t"])]),
                            ]
                        )
                    ),
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => Any["v"], "wrt" => "t"),
                        "rhs" => Dict("op" => "-", "args" => Any["w", "v"])
                    ),
                ]
            )
        )
    )
    path = joinpath(mktempdir(), "scalar_lanes.esm")
    write(path, EarthSciAST.JSON3.write(doc))
    prob = esm_problem(path, (0.0, 1.0))
    prog = rhs_program(prob)
    L = 3
    lp = lanes(prog, :cells, String[]; chunk = 4)
    LL = lane_layout(lp)
    @test isempty(LL.sets) && LL.n_u == 2 && LL.n_aux == 0
    block(n) = only(b for b in LL.u if b.name == n).offset
    bu, bv = block("M.u"), block("M.v")
    whole = Dict(b.name => b.offset for b in state_layout(prog))
    iu, iv = whole["M.u"], whole["M.v"]
    cells = Matrix{Int32}(undef, 0, L)
    u = zeros(LL.n_u * L)
    for l in 1:L
        u[bu * L + l] = 0.5 + (l - 1)
        u[bv * L + l] = -1.0 + 0.25 * (l - 1)
    end
    ts = [0.0, 0.4, 1.3]
    fs = default_forcing_set(lp)
    ws = rhs_workspace(lp)
    du = fill(NaN, LL.n_u * L)
    rhs!(du, lp, ws, u, Float64[], prob.p, ts, fs, cells, L)
    for l in 1:L
        uw = zeros(length(state_layout(prog)))
        uw[iu] = u[bu * L + l]
        uw[iv] = u[bv * L + l]
        dw = fill(NaN, length(uw))
        rhs!(dw, prog, rhs_workspace(prog), uw, Float64[], prob.p, ts[l], default_forcing_set(prog))
        @test reinterpret(UInt64, du[bu * L + l]) == reinterpret(UInt64, dw[iu])
        @test reinterpret(UInt64, du[bv * L + l]) == reinterpret(UInt64, dw[iv])
    end
    # One time for every lane, and the pre-gathered call: the call at that time.
    one = fill(NaN, LL.n_u * L)
    rhs!(one, lp, ws, u, Float64[], prob.p, 0.4, fs, cells, L)
    li = lane_inputs(lp, L)
    gather_lane_inputs!(li, lp, prob.p, 0.4, fs, cells, L)
    two = fill(NaN, LL.n_u * L)
    rhs!(two, lp, ws, u, Float64[], prob.p, 0.4, li, cells, L)
    @test reinterpret.(UInt64, one) == reinterpret.(UInt64, two)
    @test reinterpret(UInt64, one[bu * L + 2]) == reinterpret(UInt64, du[bu * L + 2])
    # A cell row is refused: these lanes have none.
    @test_throws DimensionMismatch rhs!(one, lp, ws, u, Float64[], prob.p, 0.4, fs, ones(Int32, 1, L), L)
end

# The forms EarthSciIntegrator's derived documents write: a whole-array
# right-hand side `D(u) = faq{…}` and a `makearray` whose region value is an
# array `faq` (a Jacobian document's band field). Every lane equals the
# whole-domain program bit for bit.
@testset "lanes of whole-array faq right-hand sides" begin
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    whole(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
        "ranges" => Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "y")), "expr" => e
    )
    doc = Dict(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "wholefaq", "authors" => ["test"]),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => 3),
            "y" => Dict("kind" => "interval", "size" => 4)
        ),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "y"], "default" => 1.0),
                    "v" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "y"], "default" => 2.0),
                    "c" => Dict("type" => "parameter", "units" => "1", "shape" => ["x"], "default" => [0.5, 1.5, 2.5])
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => Any["u"], "wrt" => "t"),
                        "rhs" => whole(
                            Dict(
                                "op" => "-", "args" => Any[
                                    Dict("op" => "*", "args" => Any[ix("c", "i"), ix("u", "i", "j"), "t"]),
                                    Dict("op" => "*", "args" => Any["j", ix("v", "i", "j")]),
                                ]
                            )
                        )
                    ),
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => Any["v"], "wrt" => "t"),
                        "rhs" => Dict(
                            "op" => "makearray", "args" => Any[],
                            "regions" => Any[Any[Any[1, 3], Any[1, 4]]],
                            "values" => Any[whole(Dict("op" => "*", "args" => Any[ix("u", "i", "j"), ix("v", "i", "j")]))]
                        )
                    ),
                ]
            )
        )
    )
    # The region value with no `args`, and with an `args` list of its
    # operand names (the same rule as a whole-array right-hand side's): both
    # lower to the same lane form. One naming a bound index is refused.
    region_value = doc["models"]["M"]["equations"][2]["rhs"]["values"][1]
    for rargs in (Any[], Any["u", "v"])
        region_value["args"] = rargs
        path = joinpath(mktempdir(), "wholefaq.esm")
        write(path, EarthSciAST.JSON3.write(doc))
        prob = esm_problem(path, (0.0, 1.0))
        prog = rhs_program(prob)
        lp = lanes(prog, :cells, ["x", "y"]; chunk = 4)
        LL = lane_layout(lp)
        n = 12
        gu = [0.5 + ((k * 7919) % 101) / 37 for k in 1:(2n)]
        fs = default_forcing_set(prog)
        want = fill(NaN, 2n)
        rhs!(want, prog, rhs_workspace(prog), gu, Float64[], prob.p, 0.75, fs)
        offs = Dict(b.name => b.offset for b in LL.u)
        ws = rhs_workspace(lp)
        for batch in Iterators.partition(1:n, 4)
            L = 4
            u = zeros(LL.n_u * L)
            cells = ones(Int32, 2, L)
            for (l, c) in enumerate(batch)
                u[offs["M.u"] * L + l] = gu[c]
                u[offs["M.v"] * L + l] = gu[n + c]
                cells[1, l] = Int32((c - 1) % 3 + 1)
                cells[2, l] = Int32((c - 1) ÷ 3 + 1)
            end
            du = fill(NaN, LL.n_u * L)
            rhs!(du, lp, ws, u, Float64[], prob.p, 0.75, default_forcing_set(lp), cells, length(batch))
            for (l, c) in enumerate(batch)
                @test reinterpret(UInt64, du[offs["M.u"] * L + l]) == reinterpret(UInt64, want[c])
                @test reinterpret(UInt64, du[offs["M.v"] * L + l]) == reinterpret(UInt64, want[n + c])
            end
        end
    end
    region_value["args"] = Any["u", "i"]
    path = joinpath(mktempdir(), "wholefaq_bad_args.esm")
    write(path, EarthSciAST.JSON3.write(doc))
    err = try
        lanes(rhs_program(esm_problem(path, (0.0, 1.0))), :cells, ["x", "y"]; chunk = 4)
        nothing
    catch e
        e
    end
    @test err !== nothing && occursin("operand arrays", sprint(showerror, err))
end

# Every lane of the supplied lane program against the whole-domain
# program at the lane's cell, bit for bit, over every cell in batches of
# `batch` lanes plus one padding lane. `shapes` names each state's index sets,
# `ext` each set's extent. Returns the number of values compared and the
# number that differ. With `tsf`, lane `l` of a batch runs at time `tsf(l)`
# (a call with a time per lane) and is compared at that time. With
# `gathered`, the call reads its inputs from `gather_lane_inputs!`. The
# comparison harness is shared across the generated lane kernel types.
Base.@nospecializeinfer function _rrt_lanes_vs_whole(
        prob, @nospecialize(lp), sets, shapes, ext; batch = 3, t = 0.75, tsf = nothing, gathered = false
    )
    prog = rhs_program(prob)
    LL = lane_layout(lp)
    blocks = Dict(b.name => b for b in state_layout(prog))
    N = n_states(prog)
    gu = [0.5 + ((k * 7919) % 101) / 37 for k in 1:N]
    wants = Dict{Float64, Vector{Float64}}()
    want(tt) = get!(wants, tt) do
        w = fill(NaN, N)
        rhs!(w, prog, rhs_workspace(prog), gu, Float64[], prob.p, tt, default_forcing_set(prog))
        w
    end
    gslot(name, g) = blocks[name].offset + LinearIndices(Tuple(blocks[name].shape))[g...] - 1
    ws = rhs_workspace(lp)
    fs = default_forcing_set(lp)
    compared = differ = 0
    for bc in Iterators.partition(vec(collect(Iterators.product((1:ext[s] for s in sets)...))), batch)
        L = batch + 1
        cells = ones(Int32, length(sets), L)
        for (l, c) in enumerate(bc)
            cells[:, l] .= c
        end
        # The global index of element `nl` (over the non-lane sets) at cell `c`.
        function gidx(name, c, nl)
            k = 0
            return [s in sets ? c[findfirst(==(s), sets)] : nl[k += 1] for s in shapes[name]]
        end
        u = zeros(LL.n_u * L)
        for b in LL.u, (l, c) in enumerate(bc), (e, nl) in enumerate(CartesianIndices(Tuple(b.extents)))
            u[(b.offset + e - 1) * L + l] = gu[gslot(b.name, gidx(b.name, c, nl))]
        end
        du = fill(NaN, LL.n_u * L)
        tl = tsf === nothing ? t : [tsf(l) for l in eachindex(bc)]
        if gathered
            li = lane_inputs(lp, L)
            gather_lane_inputs!(li, lp, prob.p, t, fs, cells, length(bc))
            rhs!(du, lp, ws, u, Float64[], prob.p, tl, li, cells, length(bc))
        else
            rhs!(du, lp, ws, u, Float64[], prob.p, tl, fs, cells, length(bc))
        end
        for b in LL.u, (l, c) in enumerate(bc), (e, nl) in enumerate(CartesianIndices(Tuple(b.extents)))
            compared += 1
            got = du[(b.offset + e - 1) * L + l]
            w = want(tsf === nothing ? t : tsf(l))
            reinterpret(UInt64, got) == reinterpret(UInt64, w[gslot(b.name, gidx(b.name, c, nl))]) ||
                (differ += 1)
        end
    end
    return compared, differ
end

function _rrt_doc_of(name, sets, vars, eqs; program_build = true, kwargs...)
    doc = Dict(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => name, "authors" => ["test"]),
        "index_sets" => Dict(s => Dict("kind" => "interval", "size" => n) for (s, n) in sets),
        "models" => Dict("M" => Dict("variables" => vars, "equations" => eqs))
    )
    path = joinpath(mktempdir(), "$name.esm")
    write(path, EarthSciAST.JSON3.write(doc))
    # These callers exercise the RHS program and its lane projections.
    return esm_problem(path, (0.0, 1.0); program_build, kwargs...)
end

_rrt_lane_refusal(f) =
try
    f()
    nothing
catch e
    e isa RRT.EarthSciASTError && e.code == "compiler_refused_rule" &&
        occursin("lane", sprint(showerror, e)) ? :refused : e
end

# A lane spec for calling the lane rewrite directly: :cells lanes over `x` (3).
_rrt_lane_spec() = RRT._LaneSpec(
    :cells, ["x"], 4, Dict("u" => ["x"]), Dict("x" => zeros(4)), RRT._LaneGather[],
    Set{String}(["u"]), Dict{String, Vector{String}}(), Dict{String, Int}(), Dict("x" => 3), false,
    nothing, Set{String}(), String[], Set{String}()
)

# AST builders shared by the lane testsets below.
_rrt_ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
_rrt_op(o, a...) = Dict("op" => o, "args" => Any[a...])
_rrt_faq(outs, ranges, e) = Dict(
    "op" => "faq", "args" => Any[], "output_idx" => Any[outs...], "ranges" => ranges, "expr" => e
)
_rrt_st(shape) = Dict("type" => "unknown", "units" => "1", "shape" => shape, "default" => 1.0)
_rrt_xy() = Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "y"))
# The index sets x (3) × y (4) and the lane shape of a state `u` over them.
_rrt_xy_grid() = (Dict("x" => 3, "y" => 4), Dict("M.u" => ["x", "y"]))
# `faq(D(u[a, b])) = index(faq{i, j}(body), a, b)` over x × y: the output
# indices are renamed to `a`, `b`.
_rrt_eq_ab(body) = Dict(
    "lhs" => Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["a", "b"],
        "ranges" => Dict("a" => Dict("from" => "x"), "b" => Dict("from" => "y")),
        "expr" => Dict("op" => "D", "args" => Any[_rrt_ix("u", "a", "b")], "wrt" => "t")
    ),
    "rhs" => _rrt_ix(_rrt_faq(["i", "j"], _rrt_xy(), body), "a", "b")
)

# An array over lane sets carries the lane index on its first lane-set axis;
# read where another lane set carries the reader's lane index (`w[j]` in a
# scope whose lane index is `i`), it is read at the reader's lane, not at
# lane 1 (reseact's latitude coordinates in its solar zenith angle).
@testset "lanes read an array over another lane set at their own cells" begin
    ix, op, faq, st = _rrt_ix, _rrt_op, _rrt_faq, _rrt_st
    sets, shapes = _rrt_xy_grid()
    vars = Dict(
        "u" => st(["x", "y"]),
        "wy" => Dict("type" => "unknown", "units" => "1", "shape" => ["y"]),
        "wx" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"]),
        "cy" => Dict("type" => "parameter", "units" => "1", "shape" => ["y"], "default" => [1.0, 10.0, 100.0, 1000.0]),
        "cx" => Dict("type" => "parameter", "units" => "1", "shape" => ["x"], "default" => [2.0, 3.0, 5.0]),
    )
    eqs = Any[
        Dict("lhs" => "wy", "rhs" => faq(["j"], Dict("j" => Dict("from" => "y")), op("*", 2.0, ix("cy", "j")))),
        Dict("lhs" => "wx", "rhs" => faq(["i"], Dict("i" => Dict("from" => "x")), op("+", 1.0, ix("cx", "i")))),
        _rrt_eq_ab(op("*", -1.0, ix("wy", "j"), ix("wx", "i"), ix("u", "i", "j"))),
    ]
    prob = _rrt_doc_of("laneotherset", sets, vars, eqs)
    for lsets in (["x", "y"], ["y", "x"])
        lp = lanes(rhs_program(prob), :cells, lsets; chunk = 8)
        for batch in (3, 5)
            compared, differ = _rrt_lanes_vs_whole(prob, lp, lsets, shapes, sets; batch)
            @test compared == 12 && differ == 0
        end
    end
end

# An elementwise combination of whole arrays read at the lane's cell: the
# build folds an elementwise array observed (`s = 2u`) into a template call's
# binding as `index(2u, l)`, which the lane rewrite met with `u` bare and
# refused ("it reads the whole array"; the chem column's tiny map). The index
# pushes down to each array operand, as the whole-domain resolve pushes it;
# a lane-local array cannot be mixed with positional broadcasting.
@testset "lanes read an elementwise combination of arrays at their own cells" begin
    ESA, V, N = EarthSciAST, EarthSciAST.VarExpr, EarthSciAST.NumExpr
    op(o, a...) = ESA.OpExpr(o, ESA.ASTExpr[a...])
    spec = _rrt_lane_spec()
    scope = ESA._LaneScope(
        Dict("l" => "x"), "l", Dict{String, UnitRange{Int}}(), Dict{String, Any}("l" => Dict("from" => "x"))
    )
    ctx = (; arrays = Dict{String, Any}())
    rewrite(e) = ESA.serialize_expression(ESA._lane_rewrite(spec, ctx, e, scope, "rule"))
    at(e) = op("index", e, V("l"))
    @test rewrite(at(op("*", N(2.0), V("u")))) == ESA.serialize_expression(op("*", N(2.0), at(V("u"))))
    nested = op("ifelse", op(">", V("u"), N(1.0)), V("u"), op("*", N(2.0), V("u")))
    @test rewrite(at(nested)) ==
        ESA.serialize_expression(op("ifelse", op(">", at(V("u")), N(1.0)), at(V("u")), op("*", N(2.0), at(V("u")))))
    anonymous = ESA.OpExpr("const", ESA.ASTExpr[]; value = [1.0, 2.0, 3.0])
    @test _rrt_lane_refusal(() -> rewrite(at(op("+", V("u"), anonymous)))) === :refused
end

@testset "elementwise lane indexing shares gathers and preserves scalar data" begin
    spec = _rrt_lane_spec()
    scope = RRT._LaneScope(
        Dict("l" => "x"), "l", Dict{String, UnitRange{Int}}(), Dict{String, Any}("l" => Dict("from" => "x"))
    )
    ctx = (;
        arrays = Dict("a" => [1.0, 2.0, 3.0], "q" => [3.5], "p" => [4.5]),
        livein = Set(["a", "p"]), variables = Dict("p" => (; shape = String[])),
        live = Dict{String, Any}(), pregather = true,
    )
    # Rewriting the lane coordinate in the base operand rebuilds the chain.
    shared = _op("*", _n(2.0), _v("a"), _v("l"))
    for _ in 1:8
        shared = _op("+", shared, shared)
    end
    read = _op("index", _op("+", shared, _v("q"), _v("p")), _v("l"))
    cell = RRT._lane_rewrite(spec, ctx, read, scope, "rule")
    @test length(spec.gathers) == 1
    @test cell.args[1].args[1] === cell.args[1].args[2]
    @test cell.args[2] == _v("q")
    @test cell.args[3] == _v("p")

    # Positional broadcasting keeps the outer index and reads at the global
    # coordinate. Rewriting its target must still preserve the shared chain.
    literal = _const([1.0, 2.0, 3.0])
    read = _op("index", _op("+", shared, literal), _v("l"))
    cell = RRT._lane_rewrite(spec, ctx, read, scope, "rule")
    coord = RRT.serialize_expression(_idx("__lane_x", _v("l")))
    @test cell.op == "index"
    @test RRT.serialize_expression(cell.args[2]) == coord
    @test cell.args[1].args[2] === literal
    branch = cell.args[1].args[1]
    for _ in 1:8
        @test branch.args[1] === branch.args[2]
        branch = branch.args[1]
    end
    @test branch.args[2] == _v("a")
    @test RRT.serialize_expression(branch.args[3]) == coord
    @test length(spec.gathers) == 1

    # The positional fallback leaves the actual gather to the resolver.
    # Keep the same sharing through shape inference and index push-down.
    slots = Dict("l" => 1)
    globals = Dict{String, AbstractArray{Float64}}("__lane_x" => [2.0, 1.0, 3.0])
    forcing = Dict("a" => RRT._PGatherArray(ctx.arrays["a"], [3]))
    memo = RRT._BuildMemo()
    resolved = RRT._resolve_indices(cell, Dict{String, Tuple{Vector{Int}, Vector{Int}}}(), slots, globals, forcing, memo)
    branch = resolved.args[2].args[1]  # inside the positional bounds guard
    for _ in 1:8
        @test branch.args[1] === branch.args[2]
        branch = branch.args[1]
    end
    node = RRT._compile(resolved, slots, Set{Symbol}(), memo)
    @test RRT._eval_node(node, [1.0], NamedTuple(), 0.0) == 2^8 * (2 * 2 * 2) + 2
end

@testset "elementwise lane indexing preserves guards on hoisted reads" begin
    spec = _rrt_lane_spec()
    scope = RRT._LaneScope(
        Dict("l" => "x"), "l", Dict{String, UnitRange{Int}}(), Dict{String, Any}("l" => Dict("from" => "x"))
    )
    ctx = (;
        # One element more than the axis has cells: only a read in range is hoisted.
        arrays = Dict("a" => [1.0, 2.0, 3.0, 4.0]), livein = Set{String}(),
        live = Dict{String, Any}(), pregather = true,
    )
    build = RRT._new_build_ctx(RRT._compiler_plan(:native), nothing)
    build.state.calls = RRT._CallTable(Dict("read" => Dict("params" => String[], "body" => 1.0)))
    lane = RRT._TPL_LANE * "1"
    offset = _op("+", _v("l"), _i(1))
    call = _op("apply_operator"; name = "read", bindings = Dict{String, RRT.ASTExpr}(lane => _idx("a", offset)))
    cond = _op("<", _v("u"), _n(3.0))
    target = _op("+", call, _op("ifelse", cond, call, _n(0.0)))
    cell = RRT._with_build_ctx(build) do
        RRT._lane_rewrite(spec, ctx, _op("index", target, _v("l")), scope, "rule")
    end
    @test length(spec.gathers) == 1
    @test cell.args[1].bindings[lane].args[1] == _v("__lane_in_1")
    guarded = cell.args[2].args[2].bindings[lane]
    @test RRT.serialize_expression(guarded) ==
        RRT.serialize_expression(_idx("a", _op("+", _idx("__lane_x", _v("l")), _i(1))))
end

@testset "cell_program reads a folded observation in a template binding" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    literal = merge(op("const"), Dict("value" => [2.0, 4.0, 6.0, 8.0]))
    call = merge(
        op("apply_operator"), Dict(
            "name" => "scale",
            "bindings" => Dict(
                # A computed subscript keeps the gather from being replaced by a faq.
                "a" => ix("s", "i", op("floor", "j")),
                "b" => ix(op("+", literal, "p"), "i"),
            ),
        )
    )
    doc = Dict(
        "esm" => "2.6.0",
        "metadata" => Dict("name" => "folded_lane_binding"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => 4),
            "y" => Dict("kind" => "interval", "size" => 3),
        ),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict("scale" => Dict("params" => ["a", "b"], "body" => op("*", "a", "b"))),
                "variables" => Dict(
                    "u" => _rrt_st(["x", "y"]),
                    "s" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "y"]),
                    "p" => Dict("type" => "parameter", "units" => "1", "shape" => [], "default" => 0.5),
                    "q" => Dict("type" => "parameter", "units" => "1", "shape" => []),
                ),
                "equations" => Any[
                    Dict("lhs" => "s", "rhs" => op("+", op("*", 2.0, "u"), "q")),
                    Dict(
                        "lhs" => faq(["i", "j"], _rrt_xy(), jD(ix("u", "i", "j"))),
                        "rhs" => faq(["i", "j"], _rrt_xy(), call)
                    ),
                ],
            ),
        ),
    )
    prob = esm_problem(doc, (0.0, 1.0); const_arrays = Dict("M.q" => [3.5]))
    prog = rhs_program(prob)
    cp = cell_program(prog, ["x"]; chunk = 2)
    u = collect(1.0:12.0)
    whole, du = similar(u), fill(NaN, length(u))
    fs = default_forcing_set(prog)
    rhs!(whole, prog, rhs_workspace(prog), u, Float64[], prob.p, 0.0, fs)
    rhs!(du, cp, rhs_workspace(cp), u, Float64[], prob.p, 0.0, fs, Int32[4 1 3])
    for j in 1:3, i in 1:4
        slot = prob.var_map["M.u[$i,$j]"]
        @test i == 2 ? isnan(du[slot]) : _rrt_bits(du[slot]) == _rrt_bits(whole[slot])
    end
end

# The renaming of an array faq's output indices to the subscripts it is read
# at, and where the faq sits in a `makearray` region (#780 review).
@testset "lanes read an array faq at exactly its own cells" begin
    ix, op, faq, st = _rrt_ix, _rrt_op, _rrt_faq, _rrt_st
    cpar = Dict("type" => "parameter", "units" => "1", "shape" => ["x"], "default" => [0.5, 1.5, 2.5])
    xy = _rrt_xy()
    eq_ab = _rrt_eq_ab
    sets, shapes = _rrt_xy_grid()

    # A nested faq rebinding the output index `i` keeps its own `i`.
    shadow = op(
        "-", op("*", ix("u", "i", "j"), "t"),
        op("*", "j", faq(String[], Dict("i" => Dict("from" => "x")), op("*", ix("c", "i"), "i")))
    )
    prob = _rrt_doc_of("lanecapture", sets, Dict("u" => st(["x", "y"]), "c" => cpar), Any[eq_ab(shadow)])
    lp = lanes(rhs_program(prob), :cells, ["x", "y"]; chunk = 4)
    compared, differ = _rrt_lanes_vs_whole(prob, lp, ["x", "y"], shapes, sets)
    @test compared == 12 && differ == 0

    # A nested faq binding the subscript `b` (on the non-lane axis of a
    # :columns lane) where `k` is free would capture the renamed index:
    # refused.
    xz = Dict("i" => Dict("from" => "x"), "k" => Dict("from" => "z"))
    capture = Dict(
        "lhs" => Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any["a", "b"],
            "ranges" => Dict("a" => Dict("from" => "x"), "b" => Dict("from" => "z")),
            "expr" => Dict("op" => "D", "args" => Any[ix("u", "a", "b")], "wrt" => "t")
        ),
        "rhs" => ix(
            faq(
                ["i", "k"], xz, op(
                    "*", ix("u", "i", "k"),
                    faq(String[], Dict("b" => Dict("from" => "z")), op("*", ix("cz", "b"), "k"))
                )
            ), "a", "b"
        )
    )
    czpar = Dict("type" => "parameter", "units" => "1", "shape" => ["z"], "default" => [0.5, 1.5, 2.5, 3.5, 4.5])
    prob = _rrt_doc_of(
        "lanecapture2", Dict("x" => 3, "z" => 5), Dict("u" => st(["x", "z"]), "cz" => czpar), Any[capture]
    )
    @test _rrt_lane_refusal(() -> lanes(rhs_program(prob), :columns, ["x"]; chunk = 4)) === :refused

    # An array faq whose `args` name only its operand arrays (esm-spec
    # §4.3.1) builds lanes; any other `args` is refused (below).
    withargs = merge(faq(["i", "j"], xy, op("*", -1.0, ix("u", "i", "j"))), Dict("args" => Any["u"]))
    prob = _rrt_doc_of(
        "laneargs", sets, Dict("u" => st(["x", "y"])), Any[
            Dict("lhs" => Dict("op" => "D", "args" => Any["u"], "wrt" => "t"), "rhs" => withargs),
        ]
    )
    @test lanes(rhs_program(prob), :cells, ["x", "y"]; chunk = 4) isa EarthSciAST.LaneProgram

    # An array faq carrying `join` or `distinct` is refused. No whole-domain
    # program reads one this way (it is a value-invention producer), so the
    # lane rewrite is called directly.
    let ESA = EarthSciAST, V = EarthSciAST.VarExpr
        spec = _rrt_lane_spec()
        scope = ESA._LaneScope(
            Dict("l" => "x"), "l", Dict{String, UnitRange{Int}}(), Dict{String, Any}("l" => Dict("from" => "x"))
        )
        for extra in ((; distinct = true), (; join = Any[Dict("on" => Any["i"])]))
            F = ESA.OpExpr(
                "faq", ESA.ASTExpr[]; output_idx = Any["i"],
                ranges = Dict{String, Any}("i" => Dict("from" => "x")),
                expr_body = ESA.OpExpr("index", ESA.ASTExpr[V("u"), V("i")]), extra...
            )
            read = ESA.OpExpr("index", ESA.ASTExpr[F, V("l")])
            @test _rrt_lane_refusal(
                () -> ESA._lane_rewrite(spec, (; arrays = Dict{String, Any}()), read, scope, "rule")
            ) === :refused
        end
        # `args` holding anything but operand variables is refused too.
        F = ESA.OpExpr(
            "faq", ESA.ASTExpr[ESA.NumExpr(1.0)]; output_idx = Any["i"],
            ranges = Dict{String, Any}("i" => Dict("from" => "x")),
            expr_body = ESA.OpExpr("index", ESA.ASTExpr[V("u"), V("i")])
        )
        read = ESA.OpExpr("index", ESA.ASTExpr[F, V("l")])
        @test _rrt_lane_refusal(
            () -> ESA._lane_rewrite(spec, (; arrays = Dict{String, Any}()), read, scope, "rule")
        ) === :refused
    end

    # A bare read on a non-lane axis whose subscript runs over a range that
    # does not start at 1 is refused (a read by position).
    lhs_b(name, brange) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["a", "b"],
        "ranges" => Dict("a" => Dict("from" => "x"), "b" => brange),
        "expr" => Dict("op" => "D", "args" => Any[ix(name, "a", "b")], "wrt" => "t")
    )
    xk25 = Dict("i" => Dict("from" => "x"), "k" => Any[2, 5])
    prob = _rrt_doc_of(
        "laneoffset", Dict("x" => 3, "z" => 5), Dict("u" => st(["x", "z"])), Any[
            Dict("lhs" => lhs_b("u", Any[1, 1]), "rhs" => op("*", -1.0, ix("u", "a", "b"))),
            Dict(
                "lhs" => lhs_b("u", Any[2, 5]),
                "rhs" => ix(faq(["i", "k"], xk25, op("*", "k", ix("u", "i", "k"))), "a", "b")
            ),
        ]
    )
    @test _rrt_lane_refusal(() -> lanes(rhs_program(prob), :columns, ["x"]; chunk = 4)) === :refused

    # A makearray band whose value fits its region on a non-lane axis that
    # starts above 1: read at the absolute subscript, as the whole domain does.
    band(klo, khi) = Dict(
        "lhs" => Dict("op" => "D", "args" => Any["v"], "wrt" => "t"),
        "rhs" => Dict(
            "op" => "makearray", "args" => Any[],
            "regions" => Any[Any[Any[1, 3], Any[1, 5]], Any[Any[1, 3], Any[2, 5]]],
            "values" => Any[
                faq(["i", "k"], xz, op("*", -1.0, ix("v", "i", "k"))),
                faq(
                    ["i", "k"], Dict("i" => Dict("from" => "x"), "k" => Any[klo, khi]),
                    op("*", ix("u", "i", "k"), "k", "t")
                ),
            ]
        )
    )
    deq_u = Dict(
        "lhs" => Dict("op" => "D", "args" => Any["u"], "wrt" => "t"),
        "rhs" => faq(["i", "k"], xz, op("-", ix("v", "i", "k"), ix("u", "i", "k")))
    )
    zsets = Dict("x" => 3, "z" => 5)
    zvars = Dict("u" => st(["x", "z"]), "v" => st(["x", "z"]))
    prob = _rrt_doc_of("laneband", zsets, zvars, Any[deq_u, band(2, 5)])
    lp = lanes(rhs_program(prob), :columns, ["x"]; chunk = 4)
    compared, differ = _rrt_lanes_vs_whole(
        prob, lp, ["x"], Dict("M.u" => ["x", "z"], "M.v" => ["x", "z"]), zsets; batch = 2
    )
    @test compared == 30 && differ == 0
    # The same value placed one off its region is refused.
    prob = _rrt_doc_of("laneband2", zsets, zvars, Any[deq_u, band(1, 4)])
    @test _rrt_lane_refusal(() -> lanes(rhs_program(prob), :columns, ["x"]; chunk = 4)) === :refused
end

# A time per lane in every position a 0-d observed of `t` can be read (#781
# review): a right-hand side that is no faq, states of different shapes in
# :columns lanes, a band field and a contraction. Each lane equals the
# whole-domain program at its own time, bit for bit.
@testset "lanes at their own times read 0-d observeds of t anywhere" begin
    ix, op, faq, st = _rrt_ix, _rrt_op, _rrt_faq, _rrt_st
    obs(shape = nothing) = shape === nothing ? Dict("type" => "unknown", "units" => "1") :
        Dict("type" => "unknown", "units" => "1", "shape" => shape)
    faqd(name, idx, ranges, body) = Dict(
        "lhs" => Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[idx...], "ranges" => ranges,
            "expr" => Dict("op" => "D", "args" => Any[ix(name, idx...)], "wrt" => "t")
        ),
        "rhs" => body
    )
    tsf(l) = (0.3, 2.0, 7.25)[l]
    k_eqs = Any[
        Dict("lhs" => "k0", "rhs" => op("+", 1.0, op("sin", "t"))),
        Dict("lhs" => "k", "rhs" => op("*", 0.5, "k0")),
    ]
    k_vars = Dict("k0" => obs(), "k" => obs())

    # A: `faq(D(u[i])) = -k·c[i]·u[i]`, a right-hand side that is no faq,
    # with a pre-gathered read of `c`; also through the pre-gathered call.
    xr = Dict("i" => Dict("from" => "x"))
    cpar = Dict("type" => "parameter", "units" => "1", "shape" => ["x"], "default" => [0.5, 1.5, 2.5, 3.5, 4.5])
    prob = _rrt_doc_of(
        "lanetA", Dict("x" => 5), merge(k_vars, Dict("u" => st(["x"]), "c" => cpar)),
        vcat(k_eqs, Any[faqd("u", ["i"], xr, op("*", -1.0, "k", ix("c", "i"), ix("u", "i")))])
    )
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    for f in (nothing, tsf), g in (false, true)
        compared, differ = _rrt_lanes_vs_whole(
            prob, lp, ["x"], Dict("M.u" => ["x"]), Dict("x" => 5); tsf = f, gathered = g
        )
        @test compared == 5 && differ == 0
    end
    # Padding lanes take the first lane's time, in both calls.
    ws = rhs_workspace(lp)
    du = fill(NaN, 4)
    rhs!(du, lp, ws, [0.7, 1.3, 2.1, 0.0], Float64[], prob.p, [0.3, 2.0, 7.25], default_forcing_set(lp), Int32[4 1 3 2], 3)
    @test ws.lbufs[end] == [0.3, 2.0, 7.25, 0.3]
    @test isnan(du[4])
    li = lane_inputs(lp, 4)
    gather_lane_inputs!(li, lp, prob.p, 0.0, default_forcing_set(lp), Int32[4 1 3 2], 3)
    ws = rhs_workspace(lp)
    rhs!(du, lp, ws, [0.7, 1.3, 2.1, 0.0], Float64[], prob.p, [7.25, 2.0, 0.3], li, Int32[4 1 3 2], 3)
    @test ws.lbufs[end] == [7.25, 2.0, 0.3, 7.25]
    @test_throws DimensionMismatch rhs!(
        du, lp, ws, [0.7, 1.3, 2.1, 0.0], Float64[], prob.p, [0.3, 2.0], li, Int32[4 1 3 2], 3
    )
    # At most L times.
    @test_throws DimensionMismatch rhs!(
        du, lp, ws, [0.7, 1.3, 2.1, 0.0], Float64[], prob.p, [0.3, 2.0, 7.25, 1.0, 2.0],
        default_forcing_set(lp), Int32[4 1 3 2], 3
    )

    # B: states of different shapes in :columns lanes over x, a band field
    # (makearray of an array faq) and a contraction, all reading `k`.
    xz = Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "z"))
    xy = _rrt_xy()
    sets = Dict("x" => 3, "y" => 4, "z" => 2)
    prob = _rrt_doc_of(
        "lanetB", sets, merge(k_vars, Dict("a" => st(["x", "z"]), "b" => st(["x", "y"]))),
        vcat(
            k_eqs, Any[
                faqd("a", ["i", "j"], xz, faq(["i", "j"], xz, op("*", -1.0, "k", ix("a", "i", "j")))),
                Dict(
                    "lhs" => Dict("op" => "D", "args" => Any["b"], "wrt" => "t"),
                    "rhs" => Dict(
                        "op" => "makearray", "args" => Any[],
                        "regions" => Any[Any[Any[1, 3], Any[1, 4]], Any[Any[1, 3], Any[2, 4]]],
                        "values" => Any[
                            faq(["i", "j"], xy, op("*", -2.0, "k", ix("b", "i", "j"))),
                            faq(
                                ["i", "j"], Dict("i" => Dict("from" => "x"), "j" => Any[2, 4]),
                                op(
                                    "+", op("*", "k", ix("b", "i", "j")),
                                    faq(String[], Dict("m" => Dict("from" => "z")), op("*", "k", ix("a", "i", "m")))
                                )
                            ),
                        ]
                    )
                ),
            ]
        )
    )
    shapes = Dict("M.a" => ["x", "z"], "M.b" => ["x", "y"])
    lp = lanes(rhs_program(prob), :columns, ["x"]; chunk = 4)
    for f in (nothing, tsf), g in (false, true)
        compared, differ = _rrt_lanes_vs_whole(prob, lp, ["x"], shapes, sets; tsf = f, gathered = g)
        @test compared == 18 && differ == 0
    end
end

# `t` reaching the right-hand side through an observed with no lane set (#781
# review): it is evaluated once per call, so the build and the one-time call
# are unchanged, a call at equal times equals the one-time call, and a call at
# mixed times is refused naming the observed.
@testset "lane observeds of t with no lane set" begin
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    faq(outs, ranges, e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[outs...], "ranges" => ranges, "expr" => e
    )
    xr = Dict("i" => Dict("from" => "x"))
    wr = Dict("w" => Dict("from" => "w"))
    faqd(body) = Dict(
        "lhs" => Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => xr,
            "expr" => Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t")
        ),
        "rhs" => faq(["i"], xr, body)
    )
    f_eq = Dict("lhs" => "f", "rhs" => faq(["w"], wr, op("*", "w", "t")))
    vars = Dict(
        "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"], "default" => 1.0),
        "f" => Dict("type" => "unknown", "units" => "1", "shape" => ["w"]),
        "k" => Dict("type" => "unknown", "units" => "1")
    )
    sets = Dict("x" => 5, "w" => 3)
    docs = [
        # Read directly, contracted over w.
        _rrt_doc_of(
            "lanesh1", sets, vars, Any[
                f_eq, Dict("lhs" => "k", "rhs" => op("sin", "t")),
                faqd(faq(String[], wr, op("*", ix("f", "w"), ix("u", "i")))),
            ]
        ),
        # Read through a 0-d observed.
        _rrt_doc_of(
            "lanesh2", sets, vars, Any[
                f_eq, Dict("lhs" => "k", "rhs" => faq(String[], wr, ix("f", "w"))),
                faqd(op("*", "k", ix("u", "i"))),
            ]
        ),
    ]
    cells = Int32[4 1 3 2]
    u = [0.7, 1.3, 2.1, 0.0]
    for prob in docs
        lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
        @test _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.u" => ["x"]), sets)[2] == 0
        ws = rhs_workspace(lp)
        fs = default_forcing_set(lp)
        one = fill(NaN, 4)
        rhs!(one, lp, ws, u, Float64[], prob.p, 2.0, fs, cells, 3)
        same = fill(NaN, 4)
        rhs!(same, lp, ws, u, Float64[], prob.p, [2.0, 2.0, 2.0], fs, cells, 3)
        @test reinterpret.(UInt64, same[1:3]) == reinterpret.(UInt64, one[1:3])
        err = try
            rhs!(same, lp, ws, u, Float64[], prob.p, [0.3, 2.0, 7.25], fs, cells, 3)
            nothing
        catch e
            e
        end
        @test err isa ArgumentError && occursin("'M.f'", err.msg)
        # The pre-gathered call: the same at equal times, the same refusal.
        li = lane_inputs(lp, 4)
        gather_lane_inputs!(li, lp, prob.p, 2.0, fs, cells, 3)
        gsame = fill(NaN, 4)
        rhs!(gsame, lp, ws, u, Float64[], prob.p, [2.0, 2.0, 2.0], li, cells, 3)
        @test reinterpret.(UInt64, gsame[1:3]) == reinterpret.(UInt64, one[1:3])
        err = try
            rhs!(gsame, lp, ws, u, Float64[], prob.p, [0.3, 2.0, 7.25], li, cells, 3)
            nothing
        catch e
            e
        end
        @test err isa ArgumentError && occursin("'M.f'", err.msg)
    end
end

# An observed of `t` on the lane set read at other cells of it (a contraction
# over the set, as Rust's lane program handles it): the lane program computes
# it over the whole domain once per call, and its reader at each lane's cell. A
# call at one time equals the whole-domain program; a call at mixed times is
# refused naming both. An observed of a state that reads other
# cells is still refused at build.
@testset "lane observeds of t that read other cells" begin
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    faq(outs, ranges, e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[outs...], "ranges" => ranges, "expr" => e
    )
    xr = Dict("i" => Dict("from" => "x"))
    xm = Dict("i" => Dict("from" => "x"), "m" => Dict("from" => "x"))
    arr = Dict("type" => "unknown", "units" => "1", "shape" => ["x"])
    vars = Dict(
        "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"], "default" => 1.0),
        "s" => arr, "q" => arr, "r" => arr
    )
    dudt(body) = Dict(
        "lhs" => Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => xr,
            "expr" => Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t")
        ),
        "rhs" => faq(["i"], xr, body)
    )
    sets = Dict("x" => 5)
    prob = _rrt_doc_of(
        "lanefall", sets, vars, Any[
            Dict("lhs" => "s", "rhs" => faq(["i"], xr, op("cos", op("+", "t", "i")))),
            Dict("lhs" => "q", "rhs" => faq(["i"], xm, op("/", ix("s", "m"), op("+", "i", "m")))),
            Dict("lhs" => "r", "rhs" => faq(["i"], xr, op("sin", op("*", "t", "i")))),
            dudt(op("*", op("+", ix("q", "i"), ix("r", "i")), ix("u", "i"))),
        ]
    )
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    for g in (false, true)
        @test _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.u" => ["x"]), sets; gathered = g)[2] == 0
        @test _rrt_lanes_vs_whole(
            prob, lp, ["x"], Dict("M.u" => ["x"]), sets; tsf = _ -> 0.75, gathered = g
        )[2] == 0
    end
    ws = rhs_workspace(lp)
    fs = default_forcing_set(lp)
    cells = Int32[4 1 3 2]
    u = [0.7, 1.3, 2.1, 0.0]
    du = fill(NaN, 4)
    err = try
        rhs!(du, lp, ws, u, Float64[], prob.p, [0.3, 2.0, 7.25], fs, cells, 3)
        nothing
    catch e
        e
    end
    @test err isa ArgumentError && occursin("'M.q'", err.msg) && occursin("'M.s'", err.msg) &&
        !occursin("'M.r'", err.msg)
    # Only `s` is computed over the whole domain: `q` sums it at each lane's cell.
    @test lp.tshared == ["M.s"]
    # The same read in an observed of the state has no fallback.
    sprob = _rrt_doc_of(
        "lanefall_state", sets, vars, Any[
            Dict("lhs" => "s", "rhs" => faq(["i"], xr, op("*", "t", ix("u", "i")))),
            Dict("lhs" => "q", "rhs" => faq(["i"], xm, op("/", ix("s", "m"), op("+", "i", "m")))),
            Dict("lhs" => "r", "rhs" => faq(["i"], xr, op("sin", op("*", "t", "i")))),
            dudt(op("*", op("+", ix("q", "i"), ix("r", "i")), ix("u", "i"))),
        ]
    )
    @test _rrt_lane_refusal(() -> lanes(rhs_program(sprob), :cells, ["x"]; chunk = 4)) === :refused
end

struct _RRTCountedKeys <: AbstractVector{Int}
    values::Vector{Int}
    reads::Ref{Int}
end
Base.size(keys::_RRTCountedKeys) = size(keys.values)
function Base.getindex(keys::_RRTCountedKeys, i::Int)
    keys.reads[] += 1
    return keys.values[i]
end

# A sum whose terms the cell chooses (a `join` that matches on the cell's index,
# or a range the cell bounds) folds the terms of the lane's own cell, whatever
# it reads and wherever it is written, never those of the lane's position in the
# batch, and no observed is computed over the whole domain for it.
@testset "lanes give a sum the terms of their own cells ($kind)" for kind in (:cells, :columns)
    ix, op = _rrt_ix, _rrt_op
    sets = Dict("x" => 5, "src" => 7)
    jr = Dict("j" => Dict("from" => "x"))
    ijr = Dict("i" => Dict("from" => "src"), "j" => Dict("from" => "x"))
    par(v) = Dict("type" => "parameter", "units" => "1", "default" => v)
    par(v, sh) = merge(par(v), Dict("shape" => [sh]))
    unk(sh...) = Dict("type" => "unknown", "units" => "1", "shape" => [sh...])
    # The envelopes of source `i` (width 2) and cell `j` (width 1) along a line.
    line = Dict{String, Any}(
        "sw" => par([0.0, 1.5, 3.0, 4.5, 6.0, 7.5, 9.0], "src"),
        "se" => par([2.0, 3.5, 5.0, 6.5, 8.0, 9.5, 11.0], "src"),
        "tw" => par([0.25, 2.25, 4.25, 6.25, 8.25], "x"),
        "te" => par([1.25, 3.25, 5.25, 7.25, 9.25], "x"),
        "s0" => par(zeros(7), "src"), "s1" => par(ones(7), "src"),
        "t0" => par(zeros(5), "x"), "t1" => par(ones(5), "x"),
    )
    keyed = Dict("join" => Any[Dict("on" => Any[Any["ks", "kt"]])])
    overlap = Dict(
        "join" => Any[
            Dict(
                "overlap" => Dict(
                    "src_env" => ["sw", "s0", "se", "s1"], "tgt_env" => ["tw", "t0", "te", "t1"]
                )
            ),
        ]
    )
    bounded = Dict("ranges" => Dict("i" => Any[1, "j"], "j" => Dict("from" => "x")))
    dudt(body) = Dict(
        "lhs" => _rrt_faq(["j"], jr, Dict("op" => "D", "args" => Any[ix("u", "j")], "wrt" => "t")),
        "rhs" => body
    )
    # `D(u) = F - u`, `F[j] = Σ_i factor · f · q[i]` over the terms `terms`
    # admits; `write` puts the sum in the equation of `u` (`:inline`), under an
    # operator beside a read (`:nested`, `:indexed`: a sum indexed at `j`), or
    # in an observed (`:observed`). `plus` is added to it.
    function program(factor, terms; write = :observed, plus = 0, offcell = false, kwargs...)
        vars = Dict{String, Any}(
            "u" => _rrt_st(["x"]), "S" => unk("x"),
            "q" => par([1.5, 2.25, 3.125, 4.0, 5.5, 6.25, 7.75], "src"),
            "ks" => par([5, 1, 3, 3, 2, 4, 1], "src"), "kt" => par([1, 2, 3, 4, 5], "x"),
            "k" => par(1.25), "f" => delete!(unk(), "shape")
        )
        terms === overlap && merge!(vars, line)
        term = op("*", factor, "f", ix("q", "i"))
        sum = if write === :nested
            inner = Dict(k => v for (k, v) in terms["ranges"] if k != "j")
            _rrt_faq(["j"], jr, op("+", plus, _rrt_faq([], inner, term)))
        elseif write === :indexed
            inner = Dict("i" => Any["p", op("+", "p", 1)], "p" => Dict("from" => "x"))
            _rrt_faq(["j"], jr, op("+", plus, ix(_rrt_faq(["p"], inner, term), "j")))
        else
            merge(_rrt_faq(["j"], ijr, plus == 0 ? term : op("+", plus, term)), terms)
        end
        eqs = Any[
            Dict("lhs" => "f", "rhs" => op("+", 1, op("*", 0.1, "k"))),
            Dict("lhs" => "S", "rhs" => _rrt_faq(["j"], jr, op("cos", op("+", "t", "j")))),
        ]
        if write === :inline
            push!(eqs, dudt(sum))
        else
            vars["F"] = unk("x")
            push!(eqs, Dict("lhs" => "F", "rhs" => sum))
            read = offcell ? op("+", ix("F", "j"), ix("F", 1)) : ix("F", "j")
            push!(eqs, dudt(_rrt_faq(["j"], jr, op("-", read, ix("u", "j")))))
        end
        return _rrt_doc_of("lanesum", sets, vars, eqs; kwargs...)
    end
    # Lanes, plain and pre-gathered, each at its own time (or all at one), and
    # the cell program, against the whole domain. Returns the lane program.
    function agrees(prob, chunk; tsf = l -> 0.1 + 0.25l)
        prog = rhs_program(prob)
        lp = lanes(prog, kind, ["x"]; chunk)
        for gathered in (false, true)
            @test _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.u" => ["x"]), sets; gathered, tsf) == (5, 0)
        end
        cp = cell_program(prog, ["x"]; chunk)
        u, du, whole = [0.5, 1.5, -2.0, 3.0, 4.0], fill(NaN, 5), zeros(5)
        fs = default_forcing_set(prog)
        rhs!(whole, prog, rhs_workspace(prog), u, Float64[], prob.p, 0.5, fs)
        rhs!(du, cp, rhs_workspace(cp), u, Float64[], prob.p, 0.5, fs, Int32[4 2])
        @test _rrt_bits.(du[[4, 2]]) == _rrt_bits.(whole[[4, 2]]) && whole[4] != whole[1]
        return lp
    end
    window = Dict("ranges" => Dict("i" => Any["j", op("+", "j", 1)], "j" => Dict("from" => "x")))
    for terms in (keyed, overlap, bounded, window), factor in (2, "k", "t", ix("u", "j")),
            write in (:observed, :inline), chunk in (1, 4)
        lp = agrees(program(factor, terms; write), chunk)
        @test isempty(lp.tshared)
    end
    for terms in (bounded, window), chunk in (1, 4)
        @test isempty(agrees(program("t", terms; write = :nested), chunk).tshared)
    end
    @test isempty(agrees(program("t", window; write = :indexed), 4).tshared)
    # A read of another cell of an observed of `t` takes that observed over the
    # whole domain, and only it: the sum beside the read stays the cell's.
    for (terms, write) in ((keyed, :observed), (window, :nested), (window, :indexed))
        lp = agrees(program("t", terms; write, plus = ix("S", 1)), 4; tsf = _ -> 0.75)
        @test lp.tshared == ["M.S"]
    end
    # The same sum as the value of a `makearray`'s regions, and of a `faq` with
    # an axis of one cell written as a literal, has a lane form too.
    windowed(lo, hi, f = "t"; outs = ["p"]) = _rrt_faq(
        outs, Dict("i" => Any["p", op("+", "p", 1)], "p" => Any[lo, hi]), op("*", f, ix("q", "i"))
    )
    regions(cuts...) = Dict(
        "op" => "makearray", "args" => Any[], "regions" => [Any[Any[c...]] for c in cuts],
        "values" => [windowed(c...) for c in cuts]
    )
    # The same with a filter that makes the second region's sum a reverse window.
    downward = regions((1, 2), (3, 5))
    downward["values"][2] = merge(
        _rrt_faq(["p"], Dict("i" => Dict("from" => "src"), "p" => Any[3, 5]), op("*", "t", ix("q", "i"))),
        Dict("filter" => op(">=", "i", "p"))
    )
    literal = _rrt_faq(["j"], jr, ix(windowed(1, 5; outs = [1, "p"]), 1, "j"))
    function shaped(def; offcell = false)
        # The reverse fold keeps the final unit after cancellation.
        q = def === downward ? [1.5, 2.25, 3.125, 4.0, 1.0, -1.0e16, 1.0e16] :
            [1.5, 2.25, 3.125, 4.0, 5.5, 6.25, 7.75]
        vars = Dict{String, Any}(
            "u" => _rrt_st(["x"]), "F" => unk("x"),
            "q" => par(q, "src")
        )
        read = offcell ? op("+", ix("F", "j"), ix("F", 1)) : ix("F", "j")
        return _rrt_doc_of(
            "laneshape", sets, vars, Any[
                Dict("lhs" => "F", "rhs" => def), dudt(_rrt_faq(["j"], jr, op("-", read, ix("u", "j")))),
            ]
        )
    end
    for def in (regions((1, 5)), regions((1, 2), (3, 5)), regions((4, 5), (1, 2), (3, 3)), downward, literal)
        prob = shaped(def)
        for chunk in (1, 4)
            lp = lanes(rhs_program(prob), kind, ["x"]; chunk)
            @test isempty(lp.tshared)
            for gathered in (false, true)
                tsf = l -> def === downward ? 0.5^l : 0.1 + 0.25l
                @test _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.u" => ["x"]), sets; gathered, tsf) == (5, 0)
            end
        end
        def === downward && continue
        prog = rhs_program(shaped(def; offcell = true))
        @test_throws "the range of 'i' depends on the lane index" lanes(prog, kind, ["x"]; chunk = 1)
        @test_throws "the range of 'i' depends on the lane index" cell_program(prog, ["x"]; chunk = 1)
    end
    # Moving F itself to the whole domain would refold every cell at each time.
    joined = rhs_program(program("t", keyed; offcell = true))
    @test_throws "a `join` matches on the lane index" lanes(joined, kind, ["x"]; chunk = 1)
    indexed = rhs_program(program("t", window; write = :indexed, plus = ix("S", 1), offcell = true))
    @test_throws "the range of 'i' depends on the lane index" lanes(indexed, kind, ["x"]; chunk = 1)
    # A reducer with no numeric fold and terms that are not known at build are
    # refused, never folded over the whole domain at a cell's time.
    prog = rhs_program(program("t", keyed))
    @test_throws "cell chooses the terms" RRT._lanes(prog, kind, ["x"], 4; form = :oop)

    # `K` joined observeds, each reading the one before it at its own cell: the
    # lane build reads the key columns once per join, not once per join and
    # retry.
    keys = _RRTCountedKeys([5, 1, 3, 3, 2, 4, 1], Ref(0))
    function chain(K; first = "t")
        vars = Dict{String, Any}(
            "u" => _rrt_st(["x"]), "q" => par([1.5, 2.25, 3.125, 4.0, 5.5, 6.25, 7.75], "src"),
            "ks" => par([5, 1, 3, 3, 2, 4, 1], "src"), "kt" => par([1, 2, 3, 4, 5], "x"),
            "k" => par(1.25)
        )
        eqs = Any[]
        for n in 1:K
            vars["F$n"] = unk("x")
            before = n == 1 ? first : ix("F$(n - 1)", "j")
            push!(eqs, Dict("lhs" => "F$n", "rhs" => merge(_rrt_faq(["j"], ijr, op("*", before, ix("q", "i"))), keyed)))
        end
        push!(eqs, dudt(_rrt_faq(["j"], jr, op("-", ix("F$K", "j"), ix("u", "j")))))
        prob = _rrt_doc_of("lanechain", sets, vars, eqs; const_arrays = Dict("M.ks" => keys))
        prog = rhs_program(prob)
        keys.reads[] = 0
        lp = lanes(prog, kind, ["x"]; chunk = 4)
        reads = keys.reads[]
        @test _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.u" => ["x"]), sets) == (5, 0)
        return reads
    end
    reads = chain.((1, 2, 4))
    @test 0 < reads[1] && reads[2] <= 2reads[1] && reads[3] <= 4reads[1]
    reads = [chain(K; first = "k") for K in (1, 2, 4, 8)]
    @test 0 < reads[1] && all(reads[2:4] .<= [2, 4, 8] .* reads[1])
end

@testset "lanes preserve pointwise join admission and signed zero" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 2, "y" => 2)
    ranges(a, b) = Dict(a => Dict("from" => "x"), b => Dict("from" => "y"))
    par(v, sh) = Dict("type" => "parameter", "units" => "1", "default" => v, "shape" => [sh])
    vars = Dict("u" => _rrt_st(["x", "y"]), "kx" => par([1, 2], "x"), "ky" => par([1, 2], "y"))
    join = Dict("join" => Any[Dict("on" => Any[Any["kx", "ky"]])])
    out = ranges("j", "k")
    lhs = faq(["j", "k"], out, Dict("op" => "D", "args" => Any[ix("u", "j", "k")], "wrt" => "t"))
    for indexed in (true, false)
        rhs = if indexed
            inner = merge(faq(["a", "b"], ranges("a", "b"), op("+", "t", 1)), join)
            # The native whole-domain build needs concrete subscripts for an indexed join.
            pick = op("ifelse", op("==", "j", 1), ix(inner, 1, 1), ix(inner, 2, 1))
            faq(["j", "k"], out, pick)
        else
            merge(faq(["j", "k"], out, op("-", "t")), join)
        end
        prob = _rrt_doc_of("pointwise_join", sets, vars, [Dict("lhs" => lhs, "rhs" => rhs)])
        lp = lanes(rhs_program(prob), :cells, ["x", "y"]; chunk = 2)
        # The first cell misses and the second matches, in reversed global order.
        cells = Int32[2 1; 1 1]
        du = fill(NaN, 2)
        rhs!(du, lp, rhs_workspace(lp), ones(2), Float64[], prob.p, 0.0, default_forcing_set(lp), cells, 2)
        @test isequal(du, [0.0, indexed ? 1.0 : -0.0])
        @test _rrt_lanes_vs_whole(prob, lp, ["x", "y"], Dict("M.u" => ["x", "y"]), sets; t = 0.0) == (4, 0)
    end
end

# A subscript that has no value where a join rejects the cell, or where the cell
# has no terms, is not evaluated there: the read is not gathered ahead of the
# program. One with a value at every cell still is.
@testset "lanes evaluate no subscript of a term the cell leaves out ($name)" for (name, throws) in
    (("quotient by zero", true), ("defined everywhere", false))
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 4, "y" => 3, "src" => 5)
    from(s) = Dict("from" => s)
    par(v, sh) = Dict("type" => "parameter", "units" => "1", "default" => v, "shape" => [sh])
    vars = Dict{String, Any}(
        "u" => _rrt_st(["x", "y"]), "q" => par([1.5, 2.5, 3.5, 4.5, 5.5], "src"),
        # No key matches the first cell's.
        "kx" => par([9, 2, 3, 1], "x"), "ky" => par([1, 2, 3], "y"), "ks" => par([2, 2, 3, 1, 1], "src")
    )
    # `q` at a subscript that divides by zero at `j = 1`.
    at(j) = ix("q", op("+", 1, op("floor", op("/", 2, throws ? op("-", j, 1) : j))))
    out = Dict("j" => from("x"), "k" => from("y"))
    on(l, r) = Dict("join" => Any[Dict("on" => Any[Any[l, r]])])
    term = op("*", at("j"), op("+", "t", ix("u", "j", "k")))
    cases = (
        merge(faq(["j", "k"], out, term), on("kx", "ky")),
        merge(faq(["j", "k"], out, term), on("kx", "ky"), Dict("filter" => op(">", "k", 1))),
        merge(faq(["j", "k"], merge(out, Dict("i" => from("src"))), op("*", term, ix("q", "i"))), on("ks", "kx")),
        faq(["j", "k"], merge(out, Dict("i" => Any[2, "j"])), op("*", term, ix("q", "i"))),
    )
    lhs = faq(["j", "k"], out, Dict("op" => "D", "args" => Any[ix("u", "j", "k")], "wrt" => "t"))
    for rhs in cases
        prob = _rrt_doc_of("lanerejected", sets, vars, [Dict("lhs" => lhs, "rhs" => rhs)])
        for chunk in (1, 4)
            lp = lanes(rhs_program(prob), :cells, ["x", "y"]; chunk)
            @test any(g -> g.name == "M.q", lp.gathers) == !throws
            for gathered in (false, true)
                @test _rrt_lanes_vs_whole(
                    prob, lp, ["x", "y"], Dict("M.u" => ["x", "y"]), sets; gathered, tsf = l -> 0.1 + 0.25l
                ) == (12, 0)
            end
        end
    end
end

# The same with several lane sets, a column, more than one contracted index, a
# filter, a reverse window and every numeric reducer: the lane folds the
# whole-domain build's terms in its order, from its seed, bit for bit.
@testset "lanes fold the terms of their own cells: shapes and reducers ($kind)" for kind in (:cells, :columns)
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 4, "y" => 3, "lev" => 3, "src" => 8)
    lanesets = kind === :cells ? ["x", "y", "lev"] : ["x", "y"]
    from(s) = Dict("from" => s)
    out = Dict("a" => from("x"), "b" => from("y"), "l" => from("lev"))
    par(v, sh) = Dict("type" => "parameter", "units" => "1", "default" => v, "shape" => [sh])
    vars = Dict{String, Any}(
        "u" => _rrt_st(["x", "y", "lev"]),
        "q" => par([0.1, -2.25, 3.3, -0.0, 5.7, 6.1, -7.9, 1.0e-3], "src"),
        "ks" => par([4, 1, 3, 3, 1, 4, 1, 3], "src"), "kx" => par([1, 2, 3, 4], "x"),
        "ms" => par([1, 2, 3, 1, 2, 3, 1, 2], "src"), "ky" => par([1, 2, 3], "y")
    )
    here = ix("u", "a", "b", "l")
    onx = Dict("join" => Any[Dict("on" => Any[Any["ks", "kx"]])])
    onxy = Dict("join" => Any[Dict("on" => Any[Any["ks", "kx"]]), Dict("on" => Any[Any["ms", "ky"]])])
    sum(ranges, body; kw...) = merge(
        faq(["a", "b", "l"], merge(out, ranges), body), Dict{String, Any}(String(k) => v for (k, v) in kw)
    )
    q = ix("q", "i")
    i = Dict("i" => from("src"))
    cases = Any[
        merge(sum(i, op("*", here, q); filter = op(">=", "i", 2)), onx),
        merge(sum(i, op("*", op("+", "t", "l"), q)), onxy),
        # Two contracted indices, one of them the cell's sources.
        merge(sum(merge(i, Dict("m" => Any[1, 3])), op("*", op("+", here, "m"), q)), onx),
        sum(Dict("i" => Any["a", op("+", "a", 1)], "m" => Any[1, 2]), op("*", op("+", here, "m"), q)),
        # Bounds of a lane set and of the column's index; empty rows.
        sum(Dict("i" => Any["a", op("+", "a", "l")]), op("*", here, q)),
        sum(Dict("i" => Any[op("+", "a", 1), op("*", 2, "b")]), op("*", here, q)),
        # A reverse window, which folds from the top.
        sum(Dict("i" => Any[1, op("+", "a", 4)]), op("*", here, q); filter = op(">=", "i", "l")),
    ]
    for r in ("max_product", "min_sum")
        push!(cases, merge(sum(i, op("*", here, q); semiring = r), onx))
        push!(cases, sum(Dict("i" => Any[op("+", "a", 1), op("*", 2, "b")]), op("*", here, q); semiring = r))
    end
    # A column's state read at a contracted index.
    kind === :columns && push!(
        cases, merge(
            sum(merge(i, Dict("m" => from("lev"))), op("*", ix("u", "a", "b", "m"), q)), onx
        ), sum(Dict("m" => Any[1, op("-", "a", 1)]), ix("u", "a", "b", "m"))
    )
    for def in cases, observed in (true, false)
        eqs = observed ? Any[
                Dict("lhs" => "F", "rhs" => def),
            ] : Any[]
        v = observed ? merge(
                vars, Dict("F" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "y", "lev"]))
            ) : vars
        push!(
            eqs, Dict(
                "lhs" => faq(["a", "b", "l"], out, Dict("op" => "D", "args" => Any[here], "wrt" => "t")),
                "rhs" => observed ? faq(["a", "b", "l"], out, op("-", ix("F", "a", "b", "l"), here)) : def
            )
        )
        prob = _rrt_doc_of("lanefolds", sets, v, eqs)
        for chunk in (1, 4)
            lp = lanes(rhs_program(prob), kind, lanesets; chunk)
            @test _rrt_lanes_vs_whole(
                prob, lp, lanesets, Dict("M.u" => ["x", "y", "lev"]), sets; tsf = l -> 0.1 + 0.25l
            ) == (36, 0)
            @test isempty(lp.tshared)
        end
    end
end

# What one lane costs to read a `makearray` at its cell: every operation and
# array read its program evaluates there, plus one read per pre-gathered input
# (a call gathers each of them for every lane, whichever region the lane is in).
# The makearray is read at `subs`, the cell's own indices `i_<set>` unless given,
# and `arrays` is the data its values name. Returns the function from a cell to
# the value the lane computes there and that count.
function _rrt_region_reads(ma, sets, arrays; subs = ["i_" * s for (s, _) in sets])
    S = String[s for (s, _) in sets]
    ext = Dict{String, Int}(s => n for (s, n) in sets)
    spec = RRT._LaneSpec(
        :cells, S, 1, Dict{String, Vector{String}}(), Dict{String, Vector{Float64}}(s => [0.0] for s in S),
        RRT._LaneGather[], Set{String}(), Dict{String, Vector{String}}(), Dict{String, Int}(), ext, false,
        [0.0], Set{String}(), String[], Set{String}()
    )
    known = Dict{String, Any}(arrays)
    need = RRT._NeedCtx(
        :lane, RRT._AxisModel(
            Dict{String, Tuple{String, Bool}}(), Dict{String, Int}(), Dict{String, Union{Nothing, Int}}()
        ), Dict{String, UnitRange{Int}}(), Dict{String, UnitRange{Int}}(), Dict{String, Vector{String}}(),
        Dict{String, Vector{Int}}(), Set{String}(), Dict{String, RRT.ASTExpr}(), Dict{String, RRT.ASTExpr}(),
        Set{String}(), Dict{String, Int}(), known, Set{String}(), Dict{Tuple{String, String}, Tuple{Int, Int}}(),
        Set{String}(), Dict{String, Vector{RRT._Bind}}(), String[], Set{String}()
    )
    ctx = (;
        arrays = known, live = Dict{String, Any}(), livein = Set{String}(),
        variables = Dict{String, RRT.ModelVariable}(), need, pregather = true, consts = known,
    )
    var(s) = "i_" * s
    ranges = Dict{String, Any}(var(s) => Any[1, n] for (s, n) in sets)
    sc = RRT._LaneScope(
        Dict(var(s) => s for s in S), var(S[1]), Dict{String, UnitRange{Int}}(), ranges
    )
    read = RRT.OpExpr("index", RRT.ASTExpr[ma, (s isa String ? RRT.VarExpr(s) : s for s in subs)...])
    out = RRT._lane_rewrite(spec, ctx, read, sc, "F")
    work = Ref(0)
    function at(cell::Dict{String, Int})
        # A pre-gather's subscripts name the document's loop variables.
        env = Dict{String, Int}(var(s) => i for (s, i) in cell)
        lane = merge(env, Dict(var(s) => 1 for s in S))
        get1(a, subs) = checkbounds(Bool, a, subs...) ? Float64(a[subs...]) : 0.0
        gathered = map(spec.gathers) do g
            get1(g.src, [RRT._eval_const_int(e, env, known) for e in g.subs])
        end
        function ev(e)
            e isa RRT.VarExpr && return Float64(lane[e.name])
            e isa RRT.OpExpr || return Float64(e.value)
            work[] += 1
            if e.op == "index"
                n = e.args[1].name
                subs = [round(Int, ev(a)) for a in e.args[2:end]]
                k = findfirst(s -> n == "__lane_" * s, S)
                k === nothing || return Float64(cell[S[k]])
                startswith(n, "__lane_in_") && return gathered[parse(Int, n[11:end])]
                # Not gathered ahead, so a read out of range raises.
                return Float64(known[n][subs...])
            end
            e.op == "ifelse" && return ev(e.args[1]) != 0 ? ev(e.args[2]) : ev(e.args[3])
            e.op == "and" && return Float64(all(a -> ev(a) != 0, e.args))
            f = getfield(Base, Symbol(e.op))
            return Float64(foldl(f, [ev(a) for a in e.args]))
        end
        work[] = length(gathered)
        v = ev(out)
        return v, work[]
    end
    return at
end

# The `makearray` of `values` over `regions`, and its elements by the rule of
# esm-spec §4.3.2: the last region holding a cell gives its value, none is 0.
_rrt_ma(regions, values) = RRT.OpExpr(
    "makearray", RRT.ASTExpr[];
    regions = [[Any[lo, hi] for (lo, hi) in r] for r in regions], values = RRT.ASTExpr[v for (v, _) in values]
)
function _rrt_ma_at(regions, values, cell...)
    k = findlast(r -> all(((c, (lo, hi)),) -> lo <= c <= hi, zip(cell, r)), regions)
    return k === nothing ? 0.0 : Float64(values[k][2](cell...))
end

# Layouts of regions over `n` cells whose number grows with `n`, as boxes in
# document order.
_rrt_layouts(n) = (
    disjoint = [[(i, i)] for i in reverse(1:n)],
    default_and_overrides = [[[(1, n)]]; [[(i, i)] for i in 1:n]],
    nested = [[(1, n + 1 - i)] for i in 1:n],
    staggered = [[(i, min(i + 3, n))] for i in 1:n],
    gaps = [[(i, i)] for i in 1:2:n],
)

# A region number that counts how often one is written or compared.
struct _RRTOwner <: Integer
    r::Int
end
const _RRT_OWNER_WORK = Ref(0)
Base.zero(::Type{_RRTOwner}) = _RRTOwner(0)
Base.convert(::Type{_RRTOwner}, x::_RRTOwner) = x
Base.convert(::Type{_RRTOwner}, r::Int) = (_RRT_OWNER_WORK[] += 1; _RRTOwner(r))
Base.max(a::_RRTOwner, b::_RRTOwner) = (_RRT_OWNER_WORK[] += 1; a.r >= b.r ? a : b)

_rrt_owner_probe() = (_RRT_OWNER_WORK[] += 1)

# Doubling the side must not increase work per cell for dense prefixes or
# singleton overrides. Include the steps before a region number is written.
@testset "lanes: owner construction scales with cells and regions" begin
    for D in 1:3, prefixes in (true, false)
        sizes = D == 1 ? (8, 64, 512, 4096) : (4, 8, 16, 32)
        rates = map(sizes) do m
            cells = vec(CartesianIndices(ntuple(_ -> m, D)))
            bounds = [[(prefixes ? 1 : x, x) for x in Tuple(c)] for c in reverse(cells)]
            _RRT_OWNER_WORK[] = 0
            owners, _ = RRT._lane_region_owners(bounds, fill(1:m, D), _RRTOwner, _rrt_owner_probe)
            @test [o.r for o in vec(owners)] == length(cells):-1:1
            _RRT_OWNER_WORK[] / length(cells)
        end
        @test maximum(rates) <= 1.25 * first(rates)
    end
end

# Check the work and last-region semantics of mixed layouts too.
@testset "lanes: finding each cell's region is linear work in $D dimensions" for D in 1:3
    m = (512, 128, 20)[D]
    cube(lo, hi) = fill((lo, hi), D)
    corners = [collect(Tuple(i)) for i in vec(CartesianIndices(ntuple(_ -> m, D)))]
    layouts = (
        nested = [cube(1, m - i + 1) for i in 1:m],
        staggered = [cube(i, min(m, i + m ÷ 2)) for i in 1:m],
        overrides = [[cube(1, m)]; [[(x, x) for x in c] for c in corners]],
        # Each region gives one cell its value, whichever axis is looked along.
        prefixes = [[(1, x) for x in c] for c in reverse(corners)],
        slabs = [[(1, d == mod1(i, D) ? cld(m * (3m - i), 3m) : m) for d in 1:D] for i in 1:3m],
    )
    for (name, bounds) in pairs(layouts)
        _RRT_OWNER_WORK[] = 0
        owners, cuts = RRT._lane_region_owners(bounds, fill(1:m, D), _RRTOwner, _rrt_owner_probe)
        @test _RRT_OWNER_WORK[] <= 16 * (length(owners) + length(bounds))
        # The last region written over a cell is the one the table gives.
        last_region = zeros(Int, ntuple(_ -> m, D))
        for (r, b) in enumerate(bounds)
            last_region[(lo:hi for (lo, hi) in b)...] .= r
        end
        at = [[searchsortedlast(cut, x) for x in 1:m] for cut in cuts]
        @test [o.r for o in owners[at...]] == last_region
    end
end

# Stepping a cell costs the same however many regions the makearray has and
# however they overlap, and regions that write one expression with their own
# numbers are one compiled branch.
@testset "lanes: a makearray read does one region's work, whatever the regions" begin
    x, ix, op = RRT.VarExpr("i_x"), (n, s...) -> RRT.OpExpr("index", RRT.ASTExpr[RRT.VarExpr(n), s...]), _op
    lit(v) = v isa Int ? RRT.IntExpr(v) : RRT.NumExpr(v)
    q, w = (i -> 0.1 + 1.7i), (i -> 3.0 - 0.3i)
    data(n) = Dict{String, Any}("q" => q.(1:n), "w" => w.(1:n))
    # A region's value, by its number `k` and first cell `lo`: the expression and
    # its value at a cell.
    same = (
        number = (k, lo) -> (lit(1.5k), i -> 1.5k),
        term = (k, lo) -> (op("+", op("*", lit(0.1k), ix("q", x)), lit(k)), i -> 0.1k * q(i) + k),
        fixed_read = (k, lo) -> (op("*", ix("q", lit(lo)), ix("w", x)), i -> q(lo) * w(i)),
        moved_read = (k, lo) -> (ix("q", op("+", op("-", x, lit(lo)), lit(1))), i -> q(i - lo + 1)),
    )
    for name in keys(_rrt_layouts(8)), value in keys(same)
        most = map((8, 512)) do n
            regions = _rrt_layouts(n)[name]
            values = [same[value](k, r[1][1]) for (k, r) in enumerate(regions)]
            at = _rrt_region_reads(_rrt_ma(regions, values), ["x" => n], data(n))
            cells = [at(Dict("x" => i)) for i in 1:n]
            @test all(i -> cells[i][1] === _rrt_ma_at(regions, values, i), 1:n)
            maximum(last, cells)
        end
        @test most[2] == most[1] <= 25
    end
    # Values of different shapes (each reads an array of its own) are a branch
    # each, found by halving; a lane reads the arrays of its own branch only.
    for name in keys(_rrt_layouts(8))
        most = map((16, 512)) do n
            regions = _rrt_layouts(n)[name]
            arrays = Dict{String, Any}("a$k" => [k + 0.01i for i in 1:n] for k in eachindex(regions))
            values = [(ix("a$k", x), i -> k + 0.01i) for k in eachindex(regions)]
            at = _rrt_region_reads(_rrt_ma(regions, values), ["x" => n], arrays)
            cells = [at(Dict("x" => i)) for i in 1:n]
            @test all(i -> cells[i][1] === _rrt_ma_at(regions, values, i), 1:n)
            maximum(last, cells)
        end
        @test most[2] - most[1] <= 3 * log2(512 / 16)
    end
    # Boxes over two and three axes: a default with one-cell overrides on the
    # diagonal, and rows and columns that cross.
    y = RRT.VarExpr("i_y")
    for (name, shape) in (
            "diagonal" => n -> [[[(1, n), (1, n)]]; [[(i, i), (i, i)] for i in 1:n]],
            "crossing" => n -> [[[(i, i), (1, n)] for i in 1:n]; [[(1, n), (i, i)] for i in 1:2:n]],
        )
        most = map((4, 32)) do n
            regions = shape(n)
            values = [(op("*", lit(0.5k), op("+", ix("q", x), ix("w", y))), (i, j) -> 0.5k * (q(i) + w(j))) for k in eachindex(regions)]
            at = _rrt_region_reads(_rrt_ma(regions, values), ["x" => n, "y" => n], data(n))
            cells = [at(Dict("x" => i, "y" => j)) for i in 1:n, j in 1:n]
            @test all(c -> cells[c][1] === _rrt_ma_at(regions, values, Tuple(c)...), CartesianIndices(cells))
            maximum(last, cells)
        end
        @test most[2] == most[1]
    end
    regions = [[[(1, 9), (1, 9), (1, 9)]]; [[(i, i), (10 - i, 10 - i), (i, 9)] for i in 1:9]]
    values = [(lit(2.0k), (c...) -> 2.0k) for k in eachindex(regions)]
    # A subscript that is a literal, or computed and outside every region at
    # some cells.
    for (sub, cell) in ((lit(4), i -> 4), (op("-", op("*", lit(2), x), lit(5)), i -> 2i - 5))
        at = _rrt_region_reads(_rrt_ma(regions, values), ["x" => 9, "y" => 9], Dict(); subs = ["i_x", sub, "i_y"])
        @test all(CartesianIndices((9, 9))) do c
            at(Dict("x" => c[1], "y" => c[2]))[1] === _rrt_ma_at(regions, values, c[1], cell(c[1]), c[2])
        end
    end
    at = _rrt_region_reads(_rrt_ma(regions, values), ["x" => 9, "y" => 9, "z" => 9], Dict())
    @test all(CartesianIndices((9, 9, 9))) do c
        at(Dict("x" => c[1], "y" => c[2], "z" => c[3]))[1] === _rrt_ma_at(regions, values, Tuple(c)...)
    end
end

# The same layouts through `lanes`, against the whole domain, bit for bit: values
# that read the state at a one-cell region's own cell, data at a fixed or a moved
# cell, `t`, a template, and a sum whose terms move with the region.
@testset "lanes match the whole domain for many overlapping regions" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    n = 12
    sets = Dict("x" => n, "y" => 3, "src" => 2n)
    par(v, sh...) = Dict("type" => "parameter", "units" => "1", "default" => v, "shape" => [sh...])
    q = [sin(1.3i) for i in 1:2n]
    wave(a) = Dict(
        "op" => "apply_operator", "args" => Any[], "name" => "wave", "bindings" => Dict("a" => a, "s" => "t")
    )
    function value(kind, k, lo, hi)
        lo == hi && kind === :state && return op("*", 0.3k, ix("u", lo, "j"))
        kind === :state && return op("*", 0.3k, "t")
        kind === :data && return op("+", op("*", 0.1k, ix("q", lo), "t"), op("/", k, op("^", "t", 3 + k % 2)))
        kind === :template && return wave(0.25k)
        kind === :shapes && return foldl((e, b) -> op(b ? "+" : "*", e, ix("q", "i")), digits(Bool, k; base = 2); init = "t")
        # An array over the region's cells counted from 1, so its reads and the
        # bounds of its sum move with the region.
        len = hi - lo + 1
        rows = Any[1, 1 + k % 3]
        kind === :moved && return faq(["p", "r"], Dict("p" => Any[1, len], "r" => rows), op("*", ix("q", "p"), "t", "r"))
        return faq(
            ["p", "r"], Dict("m" => Any["p", op("+", "p", 2)], "p" => Any[1, len], "r" => rows),
            op("*", ix("q", "m"), op("+", "t", 0.5k))
        )
    end
    out = Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "y"))
    kinds = (:state, :data, :template, :shapes, :moved, :window)
    for name in keys(_rrt_layouts(n))
        regions = _rrt_layouts(n)[name]
        # The regions cover one, two or all three cells of `y`.
        F(kind) = Dict(
            "op" => "makearray", "args" => Any[],
            "regions" => [Any[Any[r[1]...], Any[1, 1 + k % 3]] for (k, r) in enumerate(regions)],
            "values" => [value(kind, k, r[1]...) for (k, r) in enumerate(regions)]
        )
        doc = Dict(
            "esm" => "2.6.0", "metadata" => Dict("name" => "laneregions"),
            "index_sets" => Dict(k => Dict("kind" => "interval", "size" => v) for (k, v) in sets),
            "models" => Dict(
                "M" => Dict(
                    "operators" => Dict(
                        "wave" => Dict("params" => ["a", "s"], "body" => op("+", op("sin", op("*", "a", "s")), "a"))
                    ),
                    "variables" => Dict("u" => _rrt_st(["x", "y"]), "q" => par(q, "src")),
                    "equations" => Any[
                        Dict(
                            "lhs" => faq(["i", "j"], out, Dict("op" => "D", "args" => Any[ix("u", "i", "j")], "wrt" => "t")),
                            "rhs" => faq(["i", "j"], out, op("-", op("+", (ix(F(kind), "i", "j") for kind in kinds)...), ix("u", "i", "j")))
                        ),
                    ]
                )
            )
        )
        path = joinpath(mktempdir(), "laneregions.esm")
        write(path, EarthSciAST.JSON3.write(doc))
        prob = esm_problem(path, (0.0, 1.0))
        for (lk, lsets) in ((:cells, ["x", "y"]), (:columns, ["x"]))
            lp = lanes(rhs_program(prob), lk, lsets; chunk = 4)
            @test _rrt_lanes_vs_whole(
                prob, lp, lsets, Dict("M.u" => ["x", "y"]), sets; tsf = l -> 0.1 + 0.25l
            ) == (3n, 0)
        end
    end
end

# The tables of a region lookup follow the regions, not the domain, and never
# hold more than the domain's cells.
@testset "lanes: a region lookup's tables follow the regions" begin
    sizes = Tuple{Int, Int}[(400, 300), (4000, 3000)]
    coords(nx, ny) = [1:nx, 1:ny]
    few = [[(1, 400), (1, 300)], [(3, 7), (1, 300)], [(5, 5), (9, 11)]]
    for (nx, ny) in sizes
        owners, cuts = RRT._lane_region_owners(few, coords(nx, ny))
        @test length(owners) <= 6 * 5 && length.(cuts) == [size(owners)...]
    end
    cells = [[(i, i), (j, j)] for i in 1:20 for j in 1:20]
    owners, _ = RRT._lane_region_owners(cells, coords(20, 20))
    @test owners == [20 * (i - 1) + j for i in 1:20, j in 1:20]
end

@testset "lanes refuse a makearray with a region bound not known at build" begin
    for bound in (_v("m"), _op("+", _v("m"), _n(1.0)))
        ma = RRT.OpExpr(
            "makearray", RRT.ASTExpr[]; regions = [Vector{Any}[Any[1, 6]], Vector{Any}[Any[3, bound]]],
            values = RRT.ASTExpr[_n(1.0), _n(2.0)]
        )
        err = try
            _rrt_region_reads(ma, ("x" => 6,), Dict{String, Any}())
        catch e
            e
        end
        @test err isa RRT.EarthSciASTError && err.code == "compiler_refused_rule"
        @test occursin("a makearray has a symbolic region bound", sprint(showerror, err))
    end
end

# A lane raises for a read out of range that its cell takes, and only then, as
# the whole domain does: under a plain guard, in a region of a makearray however
# many branches its regions make, and in an arrayed observed, which a consumer's
# guard does not protect.
@testset "lanes: a read out of range raises where it is taken ($name)" for (name, branches, write) in (
        ("no makearray", 0, :guard), ("template argument", 0, :template),
        ("2 branches", 2, :guard), ("8 branches", 8, :guard), ("9 branches", 9, :guard), ("12 branches", 12, :guard),
        ("one branch for all regions", 12, :alike), ("arrayed observed, 2 branches", 2, :observed),
        ("arrayed observed, 12 branches", 12, :observed),
    )
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    n = 24
    jr = Dict("j" => Dict("from" => "x"))
    guard(x) = op("ifelse", op(">", ix("u", "j"), 0), x, 7.0)
    beyond = ix("q", op("+", "j", 1))
    body = if branches == 0
        write === :template ? guard(Dict("op" => "apply_operator", "args" => Any[], "name" => "twice", "bindings" => Dict("x" => beyond))) :
            guard(beyond)
    else
        w = n ÷ branches
        last_value(m) = write === :alike ? guard(op("*", Float64(m), ix("q", op("+", "j", m == branches ? 1 : 0)))) :
            m == branches ? guard(beyond) : foldl((e, _) -> op("+", op("*", e, 2.0), "t"), 1:m; init = ix("q", "j"))
        ix(
            Dict(
                "op" => "makearray", "args" => Any[],
                "regions" => [Any[Any[(m - 1) * w + 1, m == branches ? n : m * w]] for m in 1:branches],
                "values" => [last_value(m) for m in 1:branches]
            ), "j"
        )
    end
    vars = Dict{String, Any}(
        "u" => _rrt_st(["x"]),
        "q" => Dict("type" => "parameter", "units" => "1", "shape" => ["x"], "default" => [10.0 + i for i in 1:n])
    )
    D(e) = Dict(
        "lhs" => faq(["j"], jr, Dict("op" => "D", "args" => Any[ix("u", "j")], "wrt" => "t")), "rhs" => faq(["j"], jr, e)
    )
    eqs = Any[D(body)]
    if write === :observed
        vars["F"] = Dict("type" => "unknown", "units" => "1", "shape" => ["x"])
        eqs = Any[
            Dict("lhs" => "F", "rhs" => faq(["j"], jr, op("*", "t", body))),
            D(op("ifelse", op("<", ix("u", "j"), 0), ix("F", "j"), 3.0)),
        ]
    end
    model = Dict{String, Any}("variables" => vars, "equations" => eqs)
    write === :template && (
        model["operators"] = Dict("twice" => Dict("params" => ["x"], "body" => op("*", 2.0, "x")))
    )
    doc = Dict(
        "esm" => "2.0.0", "metadata" => Dict("name" => "laneoob", "authors" => ["test"]),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => n)), "models" => Dict("M" => model)
    )
    path = joinpath(mktempdir(), "laneoob.esm")
    Base.write(path, EarthSciAST.JSON3.write(doc))
    prob = esm_problem(path, (0.0, 1.0))
    prog = rhs_program(prob)
    code(f) = try
        f()
        ""
    catch e
        e isa RRT.TreeWalkError || rethrow()
        e.code
    end
    whole(u) = (du = fill(NaN, n); rhs!(du, prog, rhs_workspace(prog), u, Float64[], prob.p, 0.5, default_forcing_set(prog)); du)
    on, off = fill(1.0, n), fill(-1.0, n)
    # Every cell but the last takes the guarded value; the last does not.
    most = [on[1:(n - 1)]; -1.0]
    @test code(() -> whole(on)) == "E_TREEWALK_CONSTARRAY_OOB"
    for C in (1, 4), gathered in (false, true)
        lp = lanes(prog, :cells, ["x"]; chunk = C)
        ws, fs = rhs_workspace(lp), default_forcing_set(lp)
        function lane(u, cs)
            m = length(cs)
            du, cells = fill(NaN, m), Int32.(reshape(cs, 1, m))
            inputs = fs
            if gathered
                inputs = lane_inputs(lp, m)
                gather_lane_inputs!(inputs, lp, prob.p, 0.5, fs, cells, m)
            end
            rhs!(du, lp, ws, u[cs], Float64[], prob.p, 0.5, inputs, cells, m)
            return du
        end
        for u in (off, most)
            @test isequal(lane(u, 1:n), whole(u))
        end
        @test isequal(lane(on, 1:(n - 1)), whole(most)[1:(n - 1)])
        @test code(() -> lane(on, [n])) == "E_TREEWALK_CONSTARRAY_OOB"
        @test code(() -> lane(on, [1, n, 2])) == "E_TREEWALK_CONSTARRAY_OOB"
        # The raise leaves the workspace usable.
        @test isequal(lane(off, 1:n), whole(off))
    end
end

# A read that stays in range at the cells of its own region is still gathered
# ahead of the program, though it would leave its array at the other cells.
@testset "lanes: a region's in-range read is gathered ahead" begin
    shifted(k) = _op("index", _v("q"), _op("+", _v("i_x"), RRT.IntExpr(k)))
    ma(vals) = RRT.OpExpr(
        "makearray", RRT.ASTExpr[];
        regions = [Vector{Any}[Any[2, 5]], Vector{Any}[Any[1, 1]], Vector{Any}[Any[6, 6]]], values = RRT.ASTExpr[vals...]
    )
    q = Dict{String, Any}("q" => [1.0, 2.0, 4.0, 8.0, 16.0, 32.0])
    at = _rrt_region_reads(ma((_op("-", shifted(1), shifted(-1)), shifted(1), shifted(-1))), ("x" => 6,), q)
    @test [at(Dict("x" => i))[1] for i in 1:6] == [2.0, 3.0, 6.0, 12.0, 24.0, 16.0]
    bounds(e, cells) = RRT._lane_subscript_bounds(e, cells, Dict("m" => 3), Dict("k" => [4, 2, 9]))
    j = Dict("j" => 2:5)
    @test bounds(_op("-", _v("m"), _op("*", _v("j"), RRT.IntExpr(-2))), j) == (7, 13)
    @test bounds(_op("max", _op("min", _v("j"), RRT.IntExpr(4)), RRT.IntExpr(3)), j) == (3, 4)
    @test bounds(_op("index", _v("k"), _v("j")), j) == (2, 9)
    half = _op("/", _v("j"), RRT.IntExpr(2))
    @test bounds(_op("floor", half), j) == (1, 2) && bounds(_op("ceil", half), j) == (1, 3)
    @test bounds(half, j) === nothing
end

# A number that counts the arithmetic done on it.
struct _RRTCounted <: Real
    v::Float64
end
const _RRT_OPS = Ref(0)
_RRTCounted(x::_RRTCounted) = x
Base.convert(::Type{_RRTCounted}, x::Real) = _RRTCounted(Float64(x))
Base.convert(::Type{_RRTCounted}, x::_RRTCounted) = x
Base.promote_rule(::Type{_RRTCounted}, ::Type{<:Real}) = _RRTCounted
Base.Float64(x::_RRTCounted) = x.v
Base.zero(::Type{_RRTCounted}) = _RRTCounted(0.0)
Base.one(::Type{_RRTCounted}) = _RRTCounted(1.0)
Base.:(==)(a::_RRTCounted, b::_RRTCounted) = a.v == b.v
for f in (:+, :-, :*, :/)
    @eval Base.$f(a::_RRTCounted, b::_RRTCounted) = (_RRT_OPS[] += 1; _RRTCounted($f(a.v, b.v)))
end

# The work of a call is that of its own cells' terms: stepping one cell of a
# larger domain costs no more, for a sum of a time, of a state, or of neither
# (which only a program's first call computes, for the whole domain).
@testset "lanes: a cell's call does its own terms' work, whatever the domain" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    jr = Dict("j" => Dict("from" => "x"))
    function ops(n, factor, write)
        par(v, sh...) = merge(
            Dict("type" => "parameter", "units" => "1", "default" => v),
            isempty(sh) ? Dict() : Dict("shape" => [sh...])
        )
        arr = Dict("type" => "unknown", "units" => "1", "shape" => ["x"])
        vars = Dict{String, Any}(
            "u" => _rrt_st(["x"]), "F" => arr, "k" => par(1.25), "q" => par([1.0 + i for i in 1:2n], "src"),
            "ks" => par([mod1(i, n) for i in 1:2n], "src"), "kt" => par(collect(1:n), "x")
        )
        term = op("*", op("+", factor, "k"), ix("q", "i"))
        near = Any["p", op("+", "p", 1)]
        sum = if write === :joined
            merge(
                faq(["j"], Dict("i" => Dict("from" => "src"), "j" => Dict("from" => "x")), term),
                Dict("join" => Any[Dict("on" => Any[Any["ks", "kt"]])])
            )
        elseif write === :window
            faq(["p"], Dict("i" => near, "p" => Dict("from" => "x")), term)
        elseif write === :literal
            faq(["j"], jr, ix(faq([1, "p"], Dict("i" => near, "p" => Dict("from" => "x")), term), 1, "j"))
        elseif write in (:region, :regions, :each, :overrides)
            each = [i:i for i in 1:n]
            cuts = (region = [1:n], regions = [1:3, 4:n], each, overrides = [[1:n]; each])[write]
            Dict(
                "op" => "makearray", "args" => Any[], "regions" => [Any[Any[first(c), last(c)]] for c in cuts],
                "values" => [faq(["p"], Dict("i" => near, "p" => Any[first(c), last(c)]), term) for c in cuts]
            )
        else
            faq(["j"], jr, ix(faq(["p"], Dict("i" => near, "p" => Dict("from" => "x")), term), "j"))
        end
        prob = _rrt_doc_of(
            "lanework", Dict("x" => n, "src" => 2n), vars, Any[
                Dict("lhs" => "F", "rhs" => sum),
                Dict(
                    "lhs" => faq(["j"], jr, Dict("op" => "D", "args" => Any[ix("u", "j")], "wrt" => "t")),
                    "rhs" => faq(["j"], jr, op("-", ix("F", "j"), ix("u", "j")))
                ),
            ]
        )
        lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 1)
        # Each is read for every lane at every new cell.
        @test length(lp.gathers) <= 6
        ws, fs = rhs_workspace(lp), default_forcing_set(lp)
        p = _RRTCounted.(collect(Float64, values(prob.p)))
        du = [_RRTCounted(0.0)]
        return map(1:4) do l
            _RRT_OPS[] = 0
            rhs!(du, lp, ws, [_RRTCounted(1.0)], _RRTCounted[], p, _RRTCounted(0.1l), fs, Int32[l;;], 1)
            _RRT_OPS[]
        end
    end
    inner = (:window, :region, :regions, :each, :overrides)
    for write in (:joined, :indexed, :literal, inner...), factor in ("t", ix("u", write in inner ? "p" : "j"))
        # `u` read inside an indexed sum would name the outer index.
        write in (:indexed, :literal) && factor != "t" && continue
        few, many = ops(8, factor, write), ops(512, factor, write)
        @test 0 < few[1] <= 12 && many == few
    end
    few, many = ops(8, 2, :joined), ops(512, 2, :joined)
    @test many[2:4] == few[2:4] && maximum(many[2:4]) <= 2 && many[1] >= 1024
end

# A 0-d observed of `t` is one value per lane, held in an array, but it is a
# scalar wherever the document reads it: bound to a template's parameter, the
# call passes the lane's value. One with no lane form (it sums an observed of
# `t` over the cells) stays one value for the whole call.
@testset "lanes read 0-d observeds of t bound to a template or summed over cells" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 5)
    xr = Dict("i" => Dict("from" => "x"))
    unk(sh...) = Dict("type" => "unknown", "units" => "1", "shape" => [sh...])
    dudt = Dict(
        "lhs" => faq(["i"], xr, Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t")),
        "rhs" => faq(["i"], xr, op("-", ix("F", "i"), ix("u", "i")))
    )
    F = Dict("lhs" => "F", "rhs" => faq(["i"], xr, op("*", "m", "i")))
    scalar = Dict("type" => "unknown", "units" => "1")
    vars() = Dict{String, Any}("u" => _rrt_st(["x"]), "F" => unk("x"), "m" => scalar)
    # `m = wave(s: s)`, `s = t + 0.25`.
    doc = Dict(
        "esm" => "2.6.0", "metadata" => Dict("name" => "laneclock"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => 5)),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict(
                    "wave" => Dict("params" => ["s"], "body" => op("+", op("sin", "s"), op("*", "s", "s")))
                ),
                "variables" => merge(vars(), Dict("s" => scalar)),
                "equations" => Any[
                    Dict("lhs" => "s", "rhs" => op("+", "t", 0.25)),
                    Dict(
                        "lhs" => "m", "rhs" => merge(
                            op("apply_operator"), Dict("name" => "wave", "bindings" => Dict("s" => "s"))
                        )
                    ),
                    F, dudt,
                ]
            )
        )
    )
    path = joinpath(mktempdir(), "laneclock.esm")
    write(path, EarthSciAST.JSON3.write(doc))
    prob = esm_problem(path, (0.0, 1.0))
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    @test isempty(lp.tshared)
    @test _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.u" => ["x"]), sets)[2] == 0
    @test _rrt_lanes_vs_whole(
        prob, lp, ["x"], Dict("M.u" => ["x"]), sets; tsf = l -> 0.3 + 1.7 * l
    )[2] == 0
    # `m = Σ_n s[n]`, `s[i] = cos(t + i)`.
    prob = _rrt_doc_of(
        "lanetotal", sets, merge(vars(), Dict("s" => unk("x"))), Any[
            Dict("lhs" => "s", "rhs" => faq(["i"], xr, op("cos", op("+", "t", "i")))),
            Dict("lhs" => "m", "rhs" => faq([], Dict("n" => Dict("from" => "x")), ix("s", "n"))),
            F, dudt,
        ]
    )
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    @test "M.m" in lp.tshared
    @test _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.u" => ["x"]), sets)[2] == 0
end

# An observed of `t` declared with no shape and defined whole by an array `faq`
# over an interval (the planner's derivative observeds, `_dt_x = faq{…}` over
# `[1, n]`), where another index set has the same extent: its axis is the set
# the body reads the output index along, so the lane program computes it per
# lane, and lanes at their own times equal the whole-domain program bit for
# bit (the Rust test `an_interval_faq_observed_takes_the_set_its_body_reads`).
@testset "an interval faq observed of t takes the set its body reads" begin
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    faq(outs, ranges, e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[outs...], "ranges" => ranges, "expr" => e
    )
    n = 5
    xr = Dict("i" => Dict("from" => "x"))
    sets = Dict("x" => n, "w" => n)
    vars = Dict(
        "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"], "default" => 1.0),
        "s" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"]),
        "g" => Dict("type" => "unknown", "units" => "1")
    )
    prob = _rrt_doc_of(
        "lanedt", sets, vars, Any[
            Dict("lhs" => "s", "rhs" => faq(["i"], xr, op("cos", op("+", "t", "i")))),
            Dict("lhs" => "g", "rhs" => faq(["r"], Dict("r" => Any[1, n]), op("*", 2.0, ix("s", "r")))),
            Dict(
                "lhs" => Dict(
                    "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => xr,
                    "expr" => Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t")
                ),
                "rhs" => faq(["i"], xr, op("*", ix("g", "i"), ix("u", "i")))
            ),
        ]
    )
    tsf(l) = (0.25, 3.0, 0.75)[l]
    # A chunk of more lanes than `x` has cells holds the per-lane buffer of
    # `g` too.
    for chunk in (4, 8)
        lp = lanes(rhs_program(prob), :cells, ["x"]; chunk)
        @test isempty(lp.tshared)
        for f in (nothing, tsf), gth in (false, true)
            compared, differ = _rrt_lanes_vs_whole(
                prob, lp, ["x"], Dict("M.u" => ["x"]), sets; tsf = f, gathered = gth
            )
            @test compared == n && differ == 0
        end
    end
end

# Which observeds `_range_name_faq_axes` names: only a shapeless observed with
# one definition, an array faq over distinct output indices, each of which its
# body reads as a plain subscript along exactly one index set of that extent.
@testset "an interval faq observed's axis is named only from a plain read" begin
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    faq(outs, ranges, e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[outs...], "ranges" => ranges, "expr" => e
    )
    n = 5
    r5 = Dict("r" => Any[1, n])
    s_eq = Dict("lhs" => "s", "rhs" => faq(["i"], Dict("i" => Dict("from" => "x")), op("cos", "t")))
    function named(eqs; vars = Dict{String, Any}())
        V = merge(
            Dict{String, Any}(
                "s" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"]),
                "g" => Dict("type" => "unknown", "units" => "1")
            ), vars
        )
        doc = Dict(
            "esm" => "2.0.0", "metadata" => Dict("name" => "named", "authors" => ["test"]),
            "index_sets" => Dict(s => Dict("kind" => "interval", "size" => n) for s in ("x", "w", "k")),
            "models" => Dict("M" => Dict("variables" => V, "equations" => Any[s_eq, eqs...]))
        )
        file = RRT.load_string(RRT.JSON3.write(doc))
        spec = RRT._LaneSpec(
            :cells, ["x"], 4, Dict{String, Vector{String}}(), Dict("x" => zeros(4)),
            RRT._LaneGather[], Set{String}(), Dict{String, Vector{String}}(),
            Dict{String, Int}(), Dict("x" => n, "w" => n), false, nothing, Set{String}(),
            String[], Set{String}()
        )
        return RRT._range_name_faq_axes(spec, file.models["M"], file.index_sets)
    end
    g_eq(outs, body) = Dict("lhs" => "g", "rhs" => faq(outs, r5, body))
    # Read plainly along `x` (`w` has the same extent): named `x`.
    m = named([g_eq(["r"], op("*", 2.0, ix("s", "r")))])
    @test m.variables["g"].shape == ["x"]
    # Read only reversed, or bare: it is read along no set, so the axis stays
    # anonymous though index sets of its extent exist.
    for body in (ix("s", op("-", n + 1, "r")), op("*", 2.0, "r"))
        @test named([g_eq(["r"], body)]).variables["g"].shape === nothing
    end
    # A repeated output index is a diagonal, not a rank-2 array.
    @test named([g_eq(["r", "r"], op("*", 2.0, ix("s", "r")))]).variables["g"].shape === nothing
    # A declared shape on a set outside the program is kept.
    q = Dict("q" => Dict("type" => "unknown", "units" => "1", "shape" => ["k"]))
    m = named(
        [Dict("lhs" => "q", "rhs" => faq(["r"], r5, ix("s", "r")))]; vars = q
    )
    @test m.variables["q"].shape == ["k"]
    # Two definitions are left for the validator to report.
    m = named([g_eq(["r"], ix("s", "r")), g_eq(["r"], op("*", 2.0, ix("s", "r")))])
    @test m.variables["g"].shape === nothing
    gdefs = [eq.rhs for eq in m.equations if eq.lhs isa RRT.VarExpr && eq.lhs.name == "g"]
    @test length(gdefs) == 2 && gdefs[1] != gdefs[2]
end

# An observed with no lane set is computed over the whole domain, where a lane
# array holds only the chunk's lanes: one reading an observed computed per lane
# takes it over the whole domain too, and one reading a state is refused.
@testset "an observed computed over the whole domain reads no lane array" begin
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    faq(outs, ranges, e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[outs...], "ranges" => ranges, "expr" => e
    )
    n = 5
    xr = Dict("i" => Dict("from" => "x"))
    sets = Dict("x" => n, "k" => n)
    dlhs = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => xr,
        "expr" => Dict("op" => "D", "args" => Any[ix("u", "i")], "wrt" => "t")
    )
    function doc(name, read)
        vars = Dict(
            "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"], "default" => 1.0),
            "s" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"]),
            "q" => Dict("type" => "unknown", "units" => "1", "shape" => ["k"])
        )
        return _rrt_doc_of(
            name, sets, vars, Any[
                Dict("lhs" => "s", "rhs" => faq(["i"], xr, op("cos", op("+", "t", "i")))),
                Dict("lhs" => "q", "rhs" => faq(["j"], Dict("j" => Dict("from" => "k")), ix(read, "j"))),
                Dict("lhs" => dlhs, "rhs" => faq(["i"], xr, op("*", ix("q", "i"), ix("u", "i")))),
            ]
        )
    end
    prob = doc("wholeobs", "s")
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    @test lp.tshared == ["M.q", "M.s"]
    compared, differ = _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.u" => ["x"]), sets)
    @test compared == n && differ == 0
    @test _rrt_lane_refusal(
        () -> lanes(rhs_program(doc("wholestate", "u")), :cells, ["x"]; chunk = 4)
    ) === :refused
end

_rrt_lane_allocated(du, lp, ws, u, aux, p, t, x, cells, n) =
    @allocated rhs!(du, lp, ws, u, aux, p, t, x, cells, n)
_rrt_gather_allocated(li, lp, p, fs, cells, n) =
    @allocated gather_lane_inputs!(li, lp, p, 0.25, fs, cells, n)

# A lane call is straight-line work over its lanes: it allocates nothing, it
# computes a value derived from forcing data alone (a whole-domain contraction
# of a forcing array) once per forcing set rather than on every call or chunk,
# and it still recomputes it for a new forcing set. The document is the
# conformance suite's `lanes_forcing_contraction`.
@testset "lane calls: no allocation, forcing-only values once per forcing set" begin
    path = joinpath(
        @__DIR__, "..", "..", "..", "tests", "conformance", "range_restricted_rhs",
        "fixtures", "lanes_forcing_contraction.esm"
    )
    prob = esm_problem(path, (0.0, 1.0); compiler = :native)
    prog = rhs_program(prob)
    lp = lanes(prog, :cells, ["lon", "lat", "lev"]; chunk = 4)
    LL = lane_layout(lp)
    L = 6                                   # two chunks of 4, the second padded
    cells = Int32[
        3 6 1 2 5 4
        2 5 1 3 4 1
        1 1 2 1 3 1
    ]
    n = 6
    u = [0.5 + 0.1 * l for l in 1:(LL.n_u * L)]
    fs = default_forcing_set(lp)
    ws = rhs_workspace(lp)
    du = fill(NaN, LL.n_u * L)
    # The whole-domain values at each lane's cell.
    function whole(fs_whole)
        W = tile_layout(prog)
        b = only(W.u)
        uw = fill(1.0, W.n_u)
        for l in 1:n
            uw[RRT._tile_slot(b, Tuple(Int.(cells[:, l])))] = u[l]
        end
        dw = fill(NaN, W.n_u)
        rhs!(dw, prog, rhs_workspace(prog), uw, Float64[], prob.p, 0.25, fs_whole)
        return [dw[RRT._tile_slot(b, Tuple(Int.(cells[:, l])))] for l in 1:n]
    end
    bits(x) = reinterpret(UInt64, x)
    rhs!(du, lp, ws, u, Float64[], prob.p, 0.25, fs, cells, n)
    ref = whole(default_forcing_set(prog))
    @test bits.(du[1:n]) == bits.(ref)
    # Steady state: nothing allocated, at a new time and at the same one.
    noaux = Float64[]
    _rrt_lane_allocated(du, lp, ws, u, noaux, prob.p, 0.5, fs, cells, n)
    @test _rrt_lane_allocated(du, lp, ws, u, noaux, prob.p, 0.75, fs, cells, n) == 0
    @test _rrt_lane_allocated(du, lp, ws, u, noaux, prob.p, 0.75, fs, cells, n) == 0
    li = lane_inputs(lp, L)
    _rrt_gather_allocated(li, lp, prob.p, fs, cells, n)
    _rrt_lane_allocated(du, lp, ws, u, noaux, prob.p, 0.25, li, cells, n)
    @test _rrt_gather_allocated(li, lp, prob.p, fs, cells, n) == 0
    @test _rrt_lane_allocated(du, lp, ws, u, noaux, prob.p, 0.5, li, cells, n) == 0
    @test bits.(du[1:n]) == bits.(ref)
    # The forcing-only contraction E is not recomputed by a call under the
    # same forcing set: scribble over the workspace's copy of F (which only
    # E reads; the pre-gathered reads of F come from the set itself) and the
    # lanes still hold the values of the set's F.
    kF = findfirst(s -> s.name == "Emis.F", forcing_slots(lp))
    saved = copy(ws.fbufs[kF])
    ws.fbufs[kF] .= 1.0e6
    rhs!(du, lp, ws, u, Float64[], prob.p, 0.9, fs, cells, n)
    @test bits.(du[1:n]) == bits.(ref)
    ws.fbufs[kF] .= saved
    # A new forcing set: E is recomputed from it.
    F2 = [1.0 + 0.5 * s for s in 1:40]
    fs2 = replace_forcing(fs, kF, F2)
    rhs!(du, lp, ws, u, Float64[], prob.p, 0.25, fs2, cells, n)
    ref2 = whole(replace_forcing(default_forcing_set(prog), kF, F2))
    @test bits.(du[1:n]) == bits.(ref2)
    @test bits.(ref2) != bits.(ref)
    # The lane form of the array observed Exy is materialized once per lane
    # into a buffer its readers gather (a fill level run on every call, or the
    # lane tier's, filled when the lanes' cells move), not spliced into each
    # reader.
    @test lp.f!.observed !== nothing &&
        !(isempty(lp.f!.observed.levels) && isempty(lp.f!.observed.lane_levels))
    # A cell outside its lane set's range is refused.
    bad = copy(cells)
    bad[2, 3] = 6
    @test_throws ArgumentError rhs!(du, lp, ws, u, Float64[], prob.p, 0.25, fs, bad, n)
    @test_throws ArgumentError gather_lane_inputs!(li, lp, prob.p, 0.25, fs, bad, n)
end

# The lane gathers read a forcing set's buffers unchecked, so a set whose
# buffer is shorter than its slot is refused before any read, naming the slot.
# `forcing_set` checks lengths itself; the constructor does not.
@testset "lane calls refuse a forcing buffer of the wrong length" begin
    path = joinpath(
        @__DIR__, "..", "..", "..", "tests", "conformance", "range_restricted_rhs",
        "fixtures", "lanes_forcing_contraction.esm"
    )
    prob = esm_problem(path, (0.0, 1.0); compiler = :native)
    prog = rhs_program(prob)
    lp = lanes(prog, :cells, ["lon", "lat", "lev"]; chunk = 4)
    LL = lane_layout(lp)
    cells = Int32[3 6; 2 5; 1 1]
    u = fill(0.5, LL.n_u * 2)
    du = similar(u)
    fs = default_forcing_set(lp)
    kF = findfirst(s -> s.name == "Emis.F", forcing_slots(lp))
    bufs = copy(fs.bufs)
    bufs[kF] = fs.bufs[kF][1:(end - 1)]
    short = ForcingSet(fs.slots, bufs, RRT._next_set_epoch())
    err = try
        rhs!(du, lp, rhs_workspace(lp), u, Float64[], prob.p, 0.25, short, cells, 2)
        nothing
    catch e
        e
    end
    @test err isa ArgumentError && occursin("'Emis.F'", err.msg)
    @test_throws ArgumentError gather_lane_inputs!(
        lane_inputs(lp, 2), lp, prob.p, 0.25, short, cells, 2
    )
    # The same set with full-length buffers is accepted.
    ok = ForcingSet(fs.slots, copy(fs.bufs), RRT._next_set_epoch())
    rhs!(du, lp, rhs_workspace(lp), u, Float64[], prob.p, 0.25, ok, cells, 2)
    @test all(isfinite, du)
end

@testset "short column call refreshes padding for a full-width contraction" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    nz = 16
    ranges = Dict{String, Any}(
        "i" => Dict("from" => "x"), "j" => Dict("from" => "z"), "k" => [nz, -1, 1]
    )
    weight = Dict("op" => "const", "args" => Any[], "value" => [ones(nz) for _ in 1:nz])
    # A stale padding lane would call acosh(-1) and throw before scattering.
    term = op("+", 1.0, op("acosh", op("-", ix("u", "i", "k"), op("*", "p", ix(weight, "j", "k")))))
    prob = withenv("ESS_ARRAY_CONTRACTION_MIN" => "8") do
        _rrt_doc_of(
            "lane_padding", Dict("x" => 2, "z" => nz),
            Dict(
                "u" => _rrt_st(["x", "z"]),
                "p" => Dict("type" => "parameter", "default" => 0.0)
            ),
            [
                Dict(
                    "lhs" => Dict("op" => "D", "args" => ["u"], "wrt" => "t"),
                    "rhs" => faq(["i", "j"], ranges, term)
                ),
            ]
        )
    end
    prog = rhs_program(prob)
    lp = withenv("ESS_ARRAY_CONTRACTION_MIN" => "8") do
        lanes(prog, :columns, ["x"]; chunk = 2)
    end
    @test !isempty(lp.f!.state.contractions)
    cells = Int32[1 2]
    u = repeat([3.0, 1.0], nz)
    du = similar(u)
    fs = default_forcing_set(lp)
    p0 = parameter_vector(prog)
    p2 = parameter_vector(prog, Dict("M.p" => 2.0))
    li = lane_inputs(lp, 2)
    gather_lane_inputs!(li, lp, p0, 0.0, fs, cells, 2)
    for inputs in (fs, li)
        ws = rhs_workspace(lp)
        rhs!(du, lp, ws, u, Float64[], p0, 0.0, inputs, cells, 2)
        @test du[2:2:end] == fill(Float64(nz), nz)
        fill!(du, NaN)
        rhs!(du, lp, ws, u, Float64[], p2, 0.0, inputs, cells, 1)
        @test du[1:2:end] == fill(Float64(nz), nz)
        @test all(isnan, du[2:2:end])
    end
end

# A non-affine pre-gathered subscript whose table would be larger than
# `_LANE_SUBSCRIPT_TABLE_MAX` is evaluated per lane at the call instead; the
# values are the table's, bit for bit.
@testset "lane subscripts too large to table are evaluated per call" begin
    path = joinpath(
        @__DIR__, "..", "..", "..", "tests", "conformance", "range_restricted_rhs",
        "fixtures", "lanes_forcing_contraction.esm"
    )
    prob = esm_problem(path, (0.0, 1.0); compiler = :native)
    prog = rhs_program(prob)
    sets = ["lon", "lat", "lev"]
    lp_tab = lanes(prog, :cells, sets; chunk = 4)
    cap = RRT._LANE_SUBSCRIPT_TABLE_MAX[]
    lp_eval = try
        RRT._LANE_SUBSCRIPT_TABLE_MAX[] = 0
        lanes(prog, :cells, sets; chunk = 4)
    finally
        RRT._LANE_SUBSCRIPT_TABLE_MAX[] = cap
    end
    nonaffine(lp) = [s for gp in lp.gplans for s in gp.subs if !s.affine]
    @test !isempty(nonaffine(lp_tab)) && all(s -> s.tabled, nonaffine(lp_tab))
    @test !isempty(nonaffine(lp_eval)) && all(s -> !s.tabled && isempty(s.table), nonaffine(lp_eval))
    LL = lane_layout(lp_tab)
    cells = Int32[
        3 6 1 2 5 4
        2 5 1 3 4 1
        1 1 2 1 3 1
    ]
    n = 6
    u = [0.5 + 0.1 * l for l in 1:(LL.n_u * n)]
    bits(x) = reinterpret(UInt64, x)
    fs = default_forcing_set(lp_tab)
    function run(lp)
        du = fill(NaN, LL.n_u * n)
        rhs!(du, lp, rhs_workspace(lp), u, Float64[], prob.p, 0.25, fs, cells, n)
        li = lane_inputs(lp, n)
        gather_lane_inputs!(li, lp, prob.p, 0.25, fs, cells, n)
        dg = fill(NaN, LL.n_u * n)
        rhs!(dg, lp, rhs_workspace(lp), u, Float64[], prob.p, 0.25, li, cells, n)
        return du, dg, li.gathered
    end
    du_t, dg_t, g_t = run(lp_tab)
    du_e, dg_e, g_e = run(lp_eval)
    @test bits.(du_e) == bits.(du_t)
    @test bits.(dg_e) == bits.(dg_t)
    @test all(k -> bits.(g_e[k]) == bits.(g_t[k]), eachindex(g_t))
    # Reusing the gathered values avoids the allocating subscript evaluation.
    ws = rhs_workspace(lp_eval)
    li = lane_inputs(lp_eval, n)
    aux = Float64[]
    p = prob.p
    gather_lane_inputs!(li, lp_eval, p, 0.25, fs, cells, n)
    gathered_call() = rhs!(dg_e, lp_eval, ws, u, aux, p, 0.25, li, cells, n)
    gathered_call()
    @test minimum(_ -> @allocated(gathered_call()), 1:3) == 0
end

# #840: :cells lanes over x leave out a state over x × z that no lane rule
# reads and whose rows are zero (`D(b) = 0`): the layout holds `a` alone and
# every lane of `a` equals the whole-domain program bit for bit. A state over
# other sets that a rule reads, or whose own rows are not zero, is refused by
# the state and the rule.
@testset "lanes carry a state over other index sets" begin
    ix(v, i...) = Dict("op" => "index", "args" => Any[v, i...])
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    faq(outs, ranges, e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[outs...], "ranges" => ranges, "expr" => e
    )
    xr = Dict("i" => Dict("from" => "x"))
    xzr = Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "z"))
    deq(v, outs, ranges, body) = Dict(
        "lhs" => faq(outs, ranges, Dict("op" => "D", "args" => Any[ix(v, outs...)], "wrt" => "t")),
        "rhs" => faq(outs, ranges, body)
    )
    vars = Dict(
        "a" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"], "default" => 1.0),
        "b" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "z"], "default" => 2.0),
        "k" => Dict("type" => "parameter", "units" => "1", "default" => 0.5)
    )
    sets = Dict("x" => 4, "z" => 3)
    decay = op("*", -1.0, "k", ix("a", "i"))
    doc(name, a_body, b_eq) = _rrt_doc_of(name, sets, vars, Any[deq("a", ["i"], xr, a_body), b_eq])
    b_whole(rhs) = Dict("lhs" => Dict("op" => "D", "args" => Any["b"], "wrt" => "t"), "rhs" => rhs)
    zero_sum = faq([], Dict("m" => Dict("from" => "z")), 0.0)
    for (name, b_eq) in (
            ("carry0", b_whole(0.0)),
            ("carry1", deq("b", ["i", "j"], xzr, 0.0)),
            # Every zero form: a negated zero and a sum of zeros, nested.
            ("carryneg", b_whole(op("-", 0))),
            ("carrynested", deq("b", ["i", "j"], xzr, op("-", zero_sum))),
        )
        prob = doc(name, decay, b_eq)
        for chunk in (8, 3)
            lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = chunk)
            LL = lane_layout(lp)
            @test [b.name for b in vcat(LL.u, LL.aux)] == ["M.a"]
            @test LL.n_u == 1 && LL.n_aux == 0
        end
        lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
        compared, differ = _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.a" => ["x"]), sets)
        @test compared == 4 && differ == 0
    end
    # An unused array observed defined by a bare-index left-hand side that
    # reads only `b` is dropped with it.
    dvars = merge(vars, Dict("d" => Dict("type" => "unknown", "units" => "1", "shape" => ["z"])))
    d_eq = Dict(
        "lhs" => ix("d", "j"),
        "rhs" => faq(["j"], Dict("j" => Dict("from" => "z")), ix("b", 1, "j"))
    )
    prob = _rrt_doc_of("carryobs", sets, dvars, Any[deq("a", ["i"], xr, decay), b_whole(0.0), d_eq])
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    @test [b.name for b in vcat(lane_layout(lp).u, lane_layout(lp).aux)] == ["M.a"]
    compared, differ = _rrt_lanes_vs_whole(prob, lp, ["x"], Dict("M.a" => ["x"]), sets)
    @test compared == 4 && differ == 0
    reads_b = op("+", decay, ix("b", "i", 2))
    # A left-hand side's filter that reads `b`.
    filtered_a = Dict(
        "lhs" => merge(
            faq(["i"], xr, Dict("op" => "D", "args" => Any[ix("a", "i")], "wrt" => "t")),
            Dict("filter" => op(">", ix("b", "i", 1), 0.0))
        ),
        "rhs" => faq(["i"], xr, decay)
    )
    # A fold of zeros under `max` is not taken as zero: filtered out, it is -Inf.
    max_zero = merge(zero_sum, Dict("reduce" => "max"))
    for (name, eqs, rule) in (
            ("refuse1", Any[deq("a", ["i"], xr, reads_b), deq("b", ["i", "j"], xzr, 0.0)], "'D(M.a)'"),
            ("refuse2", Any[deq("a", ["i"], xr, decay), deq("b", ["i", "j"], xzr, op("*", -1.0, "k", ix("b", "i", "j")))], "'D(M.b)'"),
            ("refuse3", Any[deq("a", ["i"], xr, decay), deq("b", ["i", "j"], xzr, 1.0)], "'D(M.b)'"),
            ("refuse4", Any[filtered_a, b_whole(0.0)], "'D(M.a)'"),
            ("refuse5", Any[deq("a", ["i"], xr, decay), deq("b", ["i", "j"], xzr, max_zero)], "'D(M.b)'"),
        )
        prob = _rrt_doc_of(name, sets, vars, eqs)
        err = try
            lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
            nothing
        catch e
            e
        end
        @test err isa SimulateError && err.code == "range_box_invalid"
        msg = err === nothing ? "" : sprint(showerror, err)
        @test occursin("'M.b'", msg)
        @test occursin(rule, msg)
    end
end

# A lane program's state is each call's input, so its build evaluates no
# initial state: inline array defaults (esm-spec §6.3), which cover the
# domain's cells, are not read over its lane-shaped blocks, whose first lane
# set spans `chunk` lanes. A chunk wider than that set builds and runs as one
# that fits.
@testset "lanes of states with inline array defaults" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 5, "z" => 3)
    decay(v, outs, ranges) = Dict(
        "lhs" => faq(outs, ranges, Dict("op" => "D", "args" => Any[ix(v, outs...)], "wrt" => "t")),
        "rhs" => faq(outs, ranges, op("*", -1.0, "k", ix(v, outs...)))
    )
    st(shape, default) = Dict("type" => "unknown", "units" => "1", "shape" => shape, "default" => default)
    k = Dict("type" => "parameter", "units" => "1", "default" => 0.5)
    xr = Dict("i" => Dict("from" => "x"))
    xzr = Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "z"))
    for (name, var, shape, default, ranges, lsets) in (
            ("inline1", "u", ["x"], Any[1.0, 2.0, 3.0, 4.0, 5.0], xr, ["x"]),
            (
                "inline2", "w", ["x", "z"], Any[Any[3(i - 1) + j for j in 1:3] for i in 1:5],
                xzr, ["x", "z"],
            ),
        )
        prob = _rrt_doc_of(
            name, sets, Dict(var => st(shape, default), "k" => k),
            Any[decay(var, ["i", "j"][1:length(shape)], ranges)]
        )
        # The whole-domain problem still starts from the inline data.
        @test prob.u0 == Float64.(vec(permutedims(reduce(hcat, default))))
        for chunk in (8, 4)
            lp = lanes(rhs_program(prob), :cells, lsets; chunk)
            compared, differ = _rrt_lanes_vs_whole(
                prob, lp, lsets, Dict("M.$var" => shape), sets; batch = chunk - 1
            )
            @test compared == prod(sets[s] for s in shape) && differ == 0
        end
    end
end

@testset "lane builds skip initialization system seeds" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 8)
    field(e) = faq(["i"], Dict("i" => Dict("from" => "x")), e)
    vars = Dict(
        "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"]),
        "v" => merge(_rrt_st(["x"]), Dict("default" => 4.0))
    )
    eqs = Any[
        Dict("lhs" => field(jD(ix(v, "i"))), "rhs" => field(op("-", ix(v, "i"))))
            for v in ("u", "v")
    ]
    seed = field(op("sqrt", op("-", ix(op("ic", "v"), "i"), 1)))
    push!(eqs, Dict("lhs" => op("ic", "u"), "rhs" => seed))
    prob = _rrt_doc_of("lane_init_system", sets, vars, eqs)
    @test all(prob.u0[prob.var_map["M.u[$i]"]] == sqrt(3.0) for i in 1:8)
    shapes = Dict("M.u" => ["x"], "M.v" => ["x"])
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 8)
    @test _rrt_lanes_vs_whole(prob, lp, ["x"], shapes, sets) == (16, 0)
end

@testset "lanes skip start-of-run observed fields" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 8)
    field(e) = faq(["i"], Dict("i" => Dict("from" => "x")), e)
    vars = Dict(
        "u" => _rrt_st(["x"]),
        "initial_temperature" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"]),
        "forcing" => Dict("type" => "parameter", "units" => "1", "shape" => ["x"])
    )
    eqs = Any[
        Dict("lhs" => field(jD(ix("u", "i"))), "rhs" => field(op("-", ix("u", "i")))),
        Dict("lhs" => "initial_temperature", "rhs" => field(op("sqrt", ix("forcing", "i")))),
        Dict("lhs" => op("ic", "u"), "rhs" => "initial_temperature"),
    ]
    forcing = fill(4.0, 8)
    prob = _rrt_doc_of(
        "lane_ic_field", sets, vars, eqs;
        param_arrays = Dict("M.forcing" => forcing), program_build = true
    )
    @test prob.u0 == fill(2.0, 8)
    # Use a forcing sample that makes the start-only expression invalid both
    # when building the lanes and when running them.
    fill!(forcing, -1.0)
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    refreshed_forcing = forcing_set(lp, [forcing])
    u = [1.0, 2.0, 3.0, 4.0]
    du = similar(u)
    rhs!(du, lp, rhs_workspace(lp), u, Float64[], prob.p, 0.75, refreshed_forcing, Int32[1 3 5 7], 4)
    @test du == -u
end

@testset "mixed-time lanes promote scalars shared with initialization" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 8, "z" => 3)
    field(e) = faq(["i"], Dict("i" => Dict("from" => "x")), e)
    vars = Dict(
        "u" => _rrt_st(["x"]),
        "k" => Dict("type" => "unknown", "units" => "1"),
        "profile" => Dict("type" => "unknown", "units" => "1", "shape" => ["z"])
    )
    eqs = Any[
        Dict("lhs" => "k", "rhs" => op("+", 1.0, "t")),
        Dict("lhs" => "profile", "rhs" => faq(["j"], Dict("j" => Dict("from" => "z")), op("*", "k", "j"))),
        Dict("lhs" => op("ic", "u"), "rhs" => field(ix("profile", 2))),
        Dict("lhs" => field(jD(ix("u", "i"))), "rhs" => field(op("*", -1.0, "k", ix("u", "i")))),
    ]
    prob = _rrt_doc_of("lane_time_ic_shared_scalar", sets, vars, eqs)
    @test prob.u0 == fill(2.0, 8)
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    u = [1.0, 2.0, 3.0, 4.0]
    ts = [0.0, 0.25, 0.5, 0.75]
    du = fill(NaN, 4)
    rhs!(du, lp, rhs_workspace(lp), u, Float64[], prob.p, ts, default_forcing_set(lp), Int32[1 3 5 7], 4)
    @test du == -(1 .+ ts) .* u
end

@testset "lanes at mixed times skip initialization-only observeds" begin
    ix, op, faq = _rrt_ix, _rrt_op, _rrt_faq
    sets = Dict("x" => 8, "z" => 3)
    field(e) = faq(["i"], Dict("i" => Dict("from" => "x")), e)
    vars = Dict(
        "u" => _rrt_st(["x"]),
        "profile" => Dict("type" => "unknown", "units" => "1", "shape" => ["z"])
    )
    eqs = Any[
        Dict("lhs" => field(jD(ix("u", "i"))), "rhs" => field(op("-", ix("u", "i")))),
        Dict("lhs" => "profile", "rhs" => faq(["j"], Dict("j" => Dict("from" => "z")), op("+", "t", "j"))),
        Dict("lhs" => op("ic", "u"), "rhs" => field(ix("profile", 2))),
    ]
    prob = _rrt_doc_of("lane_time_ic_field", sets, vars, eqs)
    @test prob.u0 == fill(2.0, 8)
    lp = lanes(rhs_program(prob), :cells, ["x"]; chunk = 4)
    u = [1.0, 2.0, 3.0, 4.0]
    du = fill(NaN, 4)
    rhs!(
        du, lp, rhs_workspace(lp), u, Float64[], prob.p, [0.0, 0.25, 0.5, 0.75],
        default_forcing_set(lp), Int32[1 3 5 7], 4
    )
    @test du == -u
end
