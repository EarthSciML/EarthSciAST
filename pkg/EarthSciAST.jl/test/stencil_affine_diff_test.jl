# End-to-end differential test for the affine polyhedral build.
# Build the SAME model two ways and require bit-identical du:
#   * default build       → the affine access-kernel path (_try_affine_stencil)
#   * `compiler=:interpreter` → the byte-identical per-cell reference path
# Also assert the affine path actually FIRED (n_acc_kernels ≥ 1), so a silent
# fallback can't make the comparison pass trivially.
using Test
using EarthSciAST
include("testutils.jl")
const ESM = EarthSciAST

@testset "an affine map must agree with the interior of a plain layout" begin
    layout = Dict("u[$i]" => i for i in 1:6)
    @test ESM._derive_var_affine("u", [1], [6], layout) == (0, [1])
    layout["u[3]"], layout["u[4]"] = layout["u[4]"], layout["u[3]"]
    @test ESM._derive_var_affine("u", [1], [6], layout) === nothing
    @test_throws ESM._Decline ESM._derive_output_affine(
        "u", ESM.ASTExpr[ESM.VarExpr("i")], ["i"], [1:6], layout
    )
end

@testset "separable strides locate region transitions without scanning each cell" begin
    subscript_i = ESM.OpExpr(
        "+", ESM.ASTExpr[ESM.OpExpr("*", ESM.ASTExpr[ESM.IntExpr(2), ESM.VarExpr("i")]), ESM.IntExpr(1)]
    )
    subscript_j = ESM.OpExpr(
        "-", ESM.ASTExpr[ESM.IntExpr(10), ESM.OpExpr("*", ESM.ASTExpr[ESM.IntExpr(2), ESM.VarExpr("j")])]
    )
    producer = ESM.OpExpr(
        "makearray", ESM.ASTExpr[];
        regions = [[Any[3, 9], Any[2, 8]]], values = ESM.ASTExpr[ESM.IntExpr(1)]
    )
    gather = ESM.OpExpr("index", ESM.ASTExpr[producer, subscript_i, subscript_j])
    candidates, full, _ = ESM._region_cut_candidates(gather, ["i", "j"], [1:100, 1:100])
    @test candidates == [Set([1, 5]), Set([1, 5])]
    @test full == [false, false]
end

# 2-D 5-point Laplacian stencil over the FULL i×j range → ghost neighbours on all
# four edges. Exercises multi-dim boxes (interior + 4 edges + 4 corners) and the
# row-major state layout the affine map must DERIVE (stride_i=N, stride_j=1).
function _stencil2d_model(N)
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable; shape = ["i", "j"]))
    body = _op(
        "+",
        _idx("u", _op("-", _v("i"), _i(1)), _v("j")),
        _op("*", _n(-4.0), _idx("u", _v("i"), _v("j"))),
        _idx("u", _op("+", _v("i"), _i(1)), _v("j")),
        _idx("u", _v("i"), _op("-", _v("j"), _i(1))),
        _idx("u", _v("i"), _op("+", _v("j"), _i(1)))
    )
    lhs = ESM.OpExpr(
        "faq", ESM.ASTExpr[]; output_idx = Any["i", "j"],
        expr_body = _Didx("u", _v("i"), _v("j")), ranges = Dict("i" => [1, N], "j" => [1, N])
    )
    rhs = ESM.OpExpr(
        "faq", ESM.ASTExpr[]; output_idx = Any["i", "j"],
        expr_body = body, ranges = Dict("i" => [1, N], "j" => [1, N])
    )
    return ESM.Model(vars, [ESM.Equation(lhs, rhs)])
end

# 1-D piecewise stencil via a makearray with THREE regions (one-sided at the two
# ends, centered in the interior) — the region-selection structure that drives the
# per-cell/per-branch over-split. The affine build must cut at the region
# boundaries and emit ONE box per region (no ghosts: each region stays in bounds).
function _makearray_region_model(N)
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable))
    fwd = _op("-", _idx("u", _op("+", _v("i"), _i(1))), _idx("u", _v("i")))
    ctr = _op(
        "+", _idx("u", _op("-", _v("i"), _i(1))),
        _op("*", _n(-2.0), _idx("u", _v("i"))),
        _idx("u", _op("+", _v("i"), _i(1)))
    )
    bwd = _op("-", _idx("u", _v("i")), _idx("u", _op("-", _v("i"), _i(1))))
    mk = ESM.OpExpr(
        "makearray", ESM.ASTExpr[];
        regions = [[[1, 1]], [[2, N - 1]], [[N, N]]],
        values = ESM.ASTExpr[fwd, ctr, bwd]
    )
    return ESM.Model(
        vars, [
            ESM.Equation(
                _ao1(_Didx("u", _v("i")), "i", 1, N),
                _ao1(_op("index", mk, _v("i")), "i", 1, N)
            ),
        ]
    )
end

# 1-D variable-coefficient diffusion D(u[i]) = K[i]·(u[i-1] − 2u[i] + u[i+1]),
# K a const array. Exercises `_AccConstBox` (the per-cell coefficient addressed by
# the loop multi-index) alongside boundary-ghost boxes.
function _const_coef_model(N)
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable))
    lap = _op(
        "+", _idx("u", _op("-", _v("i"), _i(1))),
        _op("*", _n(-2.0), _idx("u", _v("i"))),
        _idx("u", _op("+", _v("i"), _i(1)))
    )
    body = _op("*", _idx("K", _v("i")), lap)
    return ESM.Model(
        vars, [
            ESM.Equation(
                _ao1(_Didx("u", _v("i")), "i", 1, N),
                _ao1(body, "i", 1, N)
            ),
        ]
    )
end

# 1-D GUARDED-SINGULARITY stencil (gordian total-vectorize, Stage 1): the body
# guards a log AND a sqrt behind `ifelse` so that OUT-of-domain cells take the
# else arm. The per-cell reference is LAZY (never evaluates the singular op off
# its domain); the affine build's runners (codegen tier / interpreter) keep
# the same lazy semantics, so the two must be bit-identical. A neighbour term
# keeps it on the stencil/affine path (interior + 2 boundary boxes).
function _guarded_stencil_model(N)
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable))
    ui = _idx("u", _v("i"))
    # ifelse(u[i] > 0, log(u[i]), -1) + ifelse(u[i] >= 0.25, sqrt(u[i]-0.25), 0)
    guarded = _op(
        "+",
        _op("ifelse", _op(">", ui, _n(0.0)), _op("log", ui), _n(-1.0)),
        _op(
            "ifelse", _op(">=", ui, _n(0.25)),
            _op("sqrt", _op("-", ui, _n(0.25))), _n(0.0)
        )
    )
    lap = _op(
        "+", _idx("u", _op("-", _v("i"), _i(1))),
        _op("*", _n(-2.0), ui),
        _idx("u", _op("+", _v("i"), _i(1)))
    )
    body = _op("+", guarded, lap)
    return ESM.Model(
        vars, [
            ESM.Equation(
                _ao1(_Didx("u", _v("i")), "i", 1, N),
                _ao1(body, "i", 1, N)
            ),
        ]
    )
end

# 1-D stencil whose guarded arm reads only a PARAMETER: `log(c)` is loop
# invariant, and with `c < 0` only the lazy `ifelse` keeps it from raising. No
# invariant hoist may evaluate it ahead of the guard.
function _guarded_invariant_model(N)
    vars = Dict(
        "u" => ESM.ModelVariable(ESM.UnknownVariable),
        "c" => ESM.ModelVariable(ESM.ParameterVariable; default = -1.0)
    )
    lap = _op(
        "+", _idx("u", _op("-", _v("i"), _i(1))),
        _op("*", _n(-2.0), _idx("u", _v("i"))),
        _idx("u", _op("+", _v("i"), _i(1)))
    )
    guarded = _op("ifelse", _op(">", _v("c"), _n(1.0)), _op("acosh", _v("c")), _n(0.0))
    return ESM.Model(
        vars, [
            ESM.Equation(
                _ao1(_Didx("u", _v("i")), "i", 1, N),
                _ao1(_op("+", guarded, lap), "i", 1, N)
            ),
        ]
    )
end

# 2-D equation selecting a makearray region bounded in BOTH dims, away from the
# low / mid / high probe lines of each: rows 1:3 × columns `jlo:jhi` take `b`,
# every other cell `a`.
function _makearray_2d_region_model(N, ilo, ihi, jlo, jhi)
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable; shape = ["i", "j"]))
    a = _op("*", _n(-1.0), _idx("u", _v("i"), _v("j")))
    b = _op("*", _n(3.0), _idx("u", _v("i"), _v("j")))
    mk = ESM.OpExpr(
        "makearray", ESM.ASTExpr[];
        regions = [[[1, N], [1, N]], [[ilo, ihi], [jlo, jhi]]],
        values = ESM.ASTExpr[a, b]
    )
    ranges = Dict("i" => [1, N], "j" => [1, N])
    lhs = ESM.OpExpr(
        "faq", ESM.ASTExpr[]; output_idx = Any["i", "j"],
        expr_body = _Didx("u", _v("i"), _v("j")), ranges = ranges
    )
    rhs = ESM.OpExpr(
        "faq", ESM.ASTExpr[]; output_idx = Any["i", "j"],
        expr_body = _op("index", mk, _v("i"), _v("j")), ranges = ranges
    )
    return ESM.Model(vars, [ESM.Equation(lhs, rhs)])
end

# (du, u0, vmap, diag) for a model, under the affine path or the per-cell path.
function _affine_build(model, ics; affine::Bool, form = :inplace, const_arrays = Dict())
    f!, u0, p, _tspan, vmap, rep =
        ESM.Internal.build(
        model; initial_conditions = ics, form = form,
        const_arrays = const_arrays,
        compiler = affine ? :native : :interpreter
    )
    du = zero(u0)
    f!(du, u0, p, 0.0)
    return (du, u0, vmap, rep.stats)
end

@testset "affine stencil ≡ per-cell (differential)" begin

    @testset "1D second-difference stencil (N=$N)" for N in (8, 32, 64)
        ics = Dict("M.u[$k]" => sin(0.3k) + 0.1k for k in 1:N)
        du_aff, _, _, d = _affine_build(_stencil_model(N), ics; affine = true)
        du_ref, _, _, _ = _affine_build(_stencil_model(N), ics; affine = false)
        @test d.n_acc_kernels >= 1          # affine path fired, not a silent fallback
        @test du_aff == du_ref              # bit-identical
    end

    # N-independence: the affine kernel count must NOT grow with the grid size
    # (it is the number of structural boxes: interior + 2 boundary), unlike the
    # per-cell / over-split paths.
    @testset "affine kernel count is N-independent" begin
        counts = map((8, 16, 64, 256)) do N
            ics = Dict("M.u[$k]" => 0.1k for k in 1:N)
            _, _, _, d = _affine_build(_stencil_model(N), ics; affine = true)
            d.n_acc_kernels
        end
        @test all(==(counts[1]), counts)
    end

    @testset "2D 5-point Laplacian (N=$N)" for N in (5, 16, 33)
        ics = Dict(
            "M.u[$i,$j]" => sin(0.2i) + 0.3cos(0.1j) + 0.01i * j
                for i in 1:N, j in 1:N
        )
        du_aff, _, _, d = _affine_build(_stencil2d_model(N), ics; affine = true)
        du_ref, _, _, _ = _affine_build(_stencil2d_model(N), ics; affine = false)
        @test d.n_acc_kernels >= 1
        @test du_aff == du_ref                      # bit-identical, derived row-major layout
    end

    @testset "2D kernel count N-independent (interior+edges+corners)" begin
        counts = map((5, 16, 40)) do N
            ics = Dict("M.u[$i,$j]" => 0.01i * j for i in 1:N, j in 1:N)
            _, _, _, d = _affine_build(_stencil2d_model(N), ics; affine = true)
            d.n_acc_kernels
        end
        @test all(==(counts[1]), counts)
    end

    @testset "makearray 3-region piecewise (N=$N)" for N in (6, 24, 50)
        ics = Dict("M.u[$k]" => cos(0.25k) + 0.05k for k in 1:N)
        du_aff, _, _, d = _affine_build(_makearray_region_model(N), ics; affine = true)
        du_ref, _, _, _ = _affine_build(_makearray_region_model(N), ics; affine = false)
        @test d.n_acc_kernels >= 1
        @test du_aff == du_ref              # bit-identical across region boundaries
    end

    @testset "makearray region kernel count N-independent" begin
        counts = map((6, 24, 100)) do N
            ics = Dict("M.u[$k]" => 0.05k for k in 1:N)
            _, _, _, d = _affine_build(_makearray_region_model(N), ics; affine = true)
            d.n_acc_kernels
        end
        @test all(==(counts[1]), counts)    # 3 region boxes regardless of N
    end

    @testset "variable-coefficient K[i]·Δ²u (_AccConstBox, N=$N)" for N in (8, 32)
        K = Float64[0.5 + 0.3sin(0.2k) for k in 1:N]
        ics = Dict("M.u[$k]" => sin(0.3k) + 0.1k for k in 1:N)
        ca = Dict("K" => K)
        du_aff, _, _, d = _affine_build(_const_coef_model(N), ics; affine = true, const_arrays = ca)
        du_ref, _, _, _ = _affine_build(_const_coef_model(N), ics; affine = false, const_arrays = ca)
        @test d.n_acc_kernels >= 1
        @test du_aff == du_ref              # bit-identical with per-cell const coefficient
    end

    # End-to-end guard oracle: a guarded singularity on the default affine
    # build (codegen tier's lazy emission) ≡ the lazy per-cell reference, bit
    # for bit.
    @testset "guarded singularity: affine tape ≡ per-cell (N=$N)" for N in (8, 32, 64)
        # sin dips negative and below 0.25, so BOTH guards exclude real cells
        ics = Dict("M.u[$k]" => sin(0.4k) + 0.05k for k in 1:N)
        du_aff, _, _, d = _affine_build(_guarded_stencil_model(N), ics; affine = true)
        du_ref, _, _, _ = _affine_build(_guarded_stencil_model(N), ics; affine = false)
        @test d.n_acc_kernels >= 1          # affine path owned the guarded equation
        @test all(isfinite, du_aff)         # eager eval did not produce NaN from a throw
        @test du_aff == du_ref              # bit-identical to the lazy scalar reference
    end

    # A loop-invariant operation that occurs only under a guard stays under it:
    # the invariant tier runs unconditionally, so hoisting `acosh(c)` there would
    # raise a DomainError the lazy reference never meets (`acosh` below 1 still
    # throws; `log` of a negative is NaN, esm-spec §4.2).
    @testset "guarded invariant is not hoisted (N=$N)" for N in (8, 32)
        ics = Dict("M.u[$k]" => sin(0.4k) + 0.05k for k in 1:N)
        du_aff, _, _, d = _affine_build(_guarded_invariant_model(N), ics; affine = true)
        du_ref, _, _, _ = _affine_build(_guarded_invariant_model(N), ics; affine = false)
        @test d.n_acc_kernels >= 1
        @test du_aff == du_ref
    end

    # A region bounded in both dims, crossing none of the other dim's low / mid
    # / high probe lines: the cut scan must still open its box, or the cells
    # beside it take its value (and an interior region is never applied).
    @testset "makearray region bounded in two dims ($ilo:$ihi × $jlo:$jhi)" for (ilo, ihi, jlo, jhi) in
        ((1, 3, 8, 10), (5, 7, 5, 7))
        N = 24
        ics = Dict("M.u[$i,$j]" => 1.0 + 0.01i + 0.001j for i in 1:N, j in 1:N)
        model = _makearray_2d_region_model(N, ilo, ihi, jlo, jhi)
        du_aff, _, vmap, d = _affine_build(model, ics; affine = true)
        du_ref, _, _, _ = _affine_build(model, ics; affine = false)
        @test d.n_acc_kernels >= 1
        @test du_aff == du_ref
        u(i, j) = 1.0 + 0.01i + 0.001j
        @test du_aff[vmap["M.u[$(ilo),$(jlo)]"]] == 3.0 * u(ilo, jlo)
        @test du_aff[vmap["M.u[$(ihi + 1),$(jlo)]"]] == -1.0 * u(ihi + 1, jlo)
    end
end


@testset "nested region producers give periodic flux derivatives" begin
    function flux_document(nx::Int)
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
        F = faq(ix(ma(Any[Any[Any[2, nx]], Any[Any[1, 1]]], Any[flux("i", sub("i", 1)), flux(1, nx)]), "i"))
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
            "esm" => "1.2.0",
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
    nx = 40
    state = collect(0.5 .+ (1:nx) ./ 47)
    function derivatives(compiler)
        p = esm_problem(flux_document(nx), (0.0, 1.0); compiler)
        du = zeros(nx)
        p.f!(du, state, p.p, 0.0)
        return du
    end
    oracle = derivatives(:interpreter)
    @test first(oracle) ≈ 0.21808510638297865
    @test isequal(derivatives(:native), oracle)
end
