# Differential oracle for the B1 Julia-codegen tier (tree_walk/codegen_kernel.jl).
#
# Build the SAME model two ways and require BIT-identical du (`===` on every
# element, so NaN and -0.0 count) across several (u, t) probes, at Float64 AND
# under ForwardDiff Dual:
#   * default                 → the codegen tier (RuntimeGeneratedFunctions)
#   * compiler=:interpreter   → the pre-codegen runner (per-cell interpreter)
# Every case asserts the codegen tier actually FIRED (`:codegen_kernel` in
# the build's counts), so a silent decline cannot make the comparison pass
# trivially. Fixtures deliberately span the descriptor/op surface: affine
# stencils (1-D/2-D, ghosts), makearray regions, const-array coefficients,
# lazy guards over singular ops, scalar parameters, constant-bound
# contractions (unrolled einsum), and the
# compile-once template fixture (transport_3axis_7cubed_fullrank).
using Test
using JSON3
using EarthSciAST
using ForwardDiff
include("testutils.jl")
const ESM = EarthSciAST

@testset "gather subscript proofs share template targets" begin
    arg = ESM._mknode(kind = ESM._NK_ARG, idx = 1)
    other = ESM._mknode(kind = ESM._NK_ARG, idx = 2)
    cond = ESM._mknode(kind = ESM._NK_ARG, idx = 3)
    lo = ESM._mknode(kind = ESM._NK_LITERAL, literal = 1.0)
    hi = ESM._mknode(kind = ESM._NK_LITERAL, literal = 8.0)
    op(o, args...) = ESM._mknode(kind = ESM._NK_OP, op = o, children = ESM._Node[args...])
    function target(body)
        return ESM._CallTarget(
            "sub", "sub", ["i", "j", "cond"], String[], Symbol[], Vector{Int}[], body,
            ESM._ArgStack(), 0, 1, ESM._ArrArg[], Int[], Int[], Any[], Bool[]
        )
    end
    call(t, i, j = other) = ESM._mknode(
        kind = ESM._NK_CALL, payload = ESM._CallSite(t, ESM._ArrArg[]), children = [i, j, cond]
    )
    depth = 10
    t = target(arg)
    for _ in 1:depth
        # Different expressions at each call site yield the same argument span.
        t = target(op(:ifelse, cond, call(t, op(:min, arg, hi)), call(t, op(:max, arg, lo))))
    end
    kc = ESM._CGCallCtx(Symbol[], Symbol[], Any[(1, 8), nothing, nothing])
    span, counts = ESM.Internal.counting(() -> ESM._cg_int_span(kc, call(t, arg)))
    @test span == (1, 8)
    @test counts[:cg_call_span] == depth + 1

    # The same target reached with a different span needs a separate proof.
    choice = target(op(:ifelse, cond, call(t, lo), call(t, hi)))
    @test ESM._cg_int_span(kc, call(choice, arg)) == (1, 8)

    # Independent increments produce 16² distinct span pairs at one leaf.
    # Each outer branch fits on its own, so they must share the query budget.
    t = target(op(:min, arg, other))
    for (axis, bits) in ((1, 0:3), (2, 0:2)), bit in bits
        step = ESM._mknode(kind = ESM._NK_LITERAL, literal = Float64(1 << bit))
        changed = axis == 1 ? call(t, op(:+, arg, step), other) : call(t, arg, op(:+, other, step))
        t = target(op(:ifelse, cond, call(t, arg, other), changed))
    end
    idx = op(:ifelse, cond, call(t, lo, lo), call(t, lo, op(:+, lo, hi)))
    span, counts = ESM.Internal.counting(() -> ESM._cg_int_span(kc, idx))
    @test span === nothing
    @test counts[:cg_call_span] <= 256
end

# Build with the codegen tier on (default) or off (the differential reference).
# Returns (f!, u0, p, vmap, stats, counts). `ics` is keyed by the model's local
# names, which the build sees qualified (`M.u[1]`); `const_arrays` names arrays
# the model does not declare, which flattening leaves bare.
function _cgk_build(model, ics; codegen::Bool, const_arrays = Dict(), form = :inplace)
    f!, u0, p, _t, vm, rep = ESM.Internal.build(
        model;
        initial_conditions = Dict("M.$k" => v for (k, v) in ics),
        const_arrays = const_arrays, form = form,
        compiler = codegen ? :native : :interpreter
    )
    return (f!, u0, p, vm, rep.stats, rep.counts)
end

_cgk_fired(tally) = get(tally, :codegen_kernel, 0)

Base.@nospecializeinfer function _cgk_du(@nospecialize(f!), u, @nospecialize(p), t)
    d = fill!(similar(u), 0.0)
    f!(d, u, p, t)
    return d
end

# The derivative of `du` along `seed`: one `Dual` width for every fixture.
Base.@nospecializeinfer _cgk_jvp(@nospecialize(f!), u, @nospecialize(p), t, seed) = Float64[
    ForwardDiff.partials(d, 1) for d in _cgk_du(f!, ForwardDiff.Dual{Nothing}.(u, seed), p, t)
]

# Deterministic "random" probe states (no Random dep): k-th draw over n cells.
_cgk_probe(n, k) =
    Float64[1.4 + 0.9 * sin(1.3i + 0.7k) * cos(0.31i * k) + 0.05i for i in 1:n]

_cgk_bitsame(a, b) = size(a) == size(b) && all(a .=== b)

# The full differential: several (u, t) probes bit-compared at Float64, plus
# the ForwardDiff Jacobian over the state, column by column, bit-compared (the
# Dual axis).
function _cgk_differential(model, ics; const_arrays = Dict(), jacobian::Bool = true, min_kernels = 1)
    fc, u0, p, _, _, tally = _cgk_build(
        model, ics; codegen = true,
        const_arrays = const_arrays
    )
    fr, v0, q, _, _, rtally = _cgk_build(
        model, ics; codegen = false,
        const_arrays = const_arrays
    )
    @test _cgk_fired(tally) >= min_kernels  # includes any held inputs
    @test _cgk_fired(rtally) == 0           # …and the kill switch really kills it
    @test u0 == v0
    for k in 1:5, t in (0.0, 0.7, 3.25)
        u = k == 1 ? copy(u0) : _cgk_probe(length(u0), k)
        @test _cgk_bitsame(_cgk_du(fc, u, p, t), _cgk_du(fr, u, q, t))
    end
    if jacobian
        n = length(u0)
        column(k) = Float64[i == k for i in 1:n]
        @test all(
            k -> _cgk_bitsame(_cgk_jvp(fc, u0, p, 0.4, column(k)), _cgk_jvp(fr, v0, q, 0.4, column(k))), 1:n
        )
    end
    return (fc, u0, p)
end

# ---- fixture models (locally prefixed to avoid clashes under runtests.jl) ----

function _cgk_2d_model(N)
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

function _cgk_makearray_model(N)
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

function _cgk_const_coef_model(N)
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable))
    lap = _op(
        "+", _idx("u", _op("-", _v("i"), _i(1))),
        _op("*", _n(-2.0), _idx("u", _v("i"))),
        _idx("u", _op("+", _v("i"), _i(1)))
    )
    return ESM.Model(
        vars, [
            ESM.Equation(
                _ao1(_Didx("u", _v("i")), "i", 1, N),
                _ao1(_op("*", _idx("K", _v("i")), lap), "i", 1, N)
            ),
        ]
    )
end

# Guarded singularities: the codegen emission must stay LAZY (`ifelse` as a
# ternary), so out-of-domain cells never evaluate log/sqrt off their domains.
function _cgk_guarded_model(N)
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable))
    ui = _idx("u", _v("i"))
    guarded = _op(
        "+",
        _op("ifelse", _op(">", ui, _n(0.0)), _op("log", ui), _n(-1.0)),
        _op(
            "ifelse", _op(">=", ui, _n(0.25)),
            _op("sqrt", _op("-", ui, _n(0.25))), _n(0.0)
        ),
        _op(
            "ifelse", _op("and", _op(">", ui, _n(0.0)), _op("<", ui, _n(10.0))),
            _op("^", ui, _n(0.5)), _n(0.0)
        )
    )
    lap = _op(
        "+", _idx("u", _op("-", _v("i"), _i(1))),
        _op("*", _n(-2.0), ui),
        _idx("u", _op("+", _v("i"), _i(1)))
    )
    return ESM.Model(
        vars, [
            ESM.Equation(
                _ao1(_Didx("u", _v("i")), "i", 1, N),
                _ao1(_op("+", guarded, lap), "i", 1, N)
            ),
        ]
    )
end

function _cgk_param_model(N)
    vars = Dict{String, ESM.ModelVariable}(
        "u" => ESM.ModelVariable(ESM.UnknownVariable),
        "alpha" => ESM.ModelVariable(ESM.ParameterVariable; default = 0.35)
    )
    lap = _op(
        "+", _idx("u", _op("-", _v("i"), _i(1))),
        _op("*", _n(-2.0), _idx("u", _v("i"))),
        _idx("u", _op("+", _v("i"), _i(1)))
    )
    return ESM.Model(
        vars, [
            ESM.Equation(
                _ao1(_Didx("u", _v("i")), "i", 1, N),
                _ao1(_op("*", _v("alpha"), lap), "i", 1, N)
            ),
        ]
    )
end

function _cgk_reduce_model(statevars, ybody, ni, klo, khi; source_size = ni, reduce = "+", filt = nothing)
    vars = Dict(v => ESM.ModelVariable(ESM.UnknownVariable) for v in statevars)
    rhs = ESM.OpExpr(
        "faq", ESM.ASTExpr[]; output_idx = Any["i"], expr_body = ybody,
        ranges = Dict("i" => [1, ni], "k" => [klo, khi]), reduce = reduce, filter = filt
    )
    return ESM.Model(
        vars, [
            ESM.Equation(_ao1(_Didx(statevars[1], _v("i")), "i", 1, ni), rhs),
            _held_1d(statevars[2], source_size),
        ]
    )
end

@testset "codegen tier ≡ pre-codegen runners (differential, B1)" begin

    @testset "1D second-difference stencil" begin
        N = 33
        ics = Dict("u[$k]" => sin(0.3k) + 0.1k for k in 1:N)
        f!, u0, p = _cgk_differential(_stencil_model(N), ics)
        # Julia >= 1.12 only: older versions box across RuntimeGeneratedFunction inner functions and @testset-scope reads.
        if VERSION >= v"1.12"
            du = zero(u0)
            f!(du, u0, p, 0.0)                   # warm up
            @test (@allocated f!(du, u0, p, 0.0)) == 0
        end
    end

    @testset "2D 5-point Laplacian" begin
        N = 5
        ics = Dict("u[$i,$j]" => sin(0.3i) * cos(0.2j) + 0.05i for i in 1:N, j in 1:N)
        _cgk_differential(_cgk_2d_model(N), ics)
    end

    @testset "makearray regions" begin
        N = 8
        ics = Dict("u[$k]" => cos(0.4k) + 0.02k for k in 1:N)
        _cgk_differential(_cgk_makearray_model(N), ics)
    end

    @testset "const-array coefficient (_AccConstBox)" begin
        N = 24
        ics = Dict("u[$k]" => sin(0.5k) for k in 1:N)
        K = [1.0 + 0.1k for k in 1:N]
        _cgk_differential(_cgk_const_coef_model(N), ics; const_arrays = Dict("K" => K))
    end

    @testset "compact periodic const coefficient" begin
        N = 531
        values = [1.0, 2.0, 1.0, -0.0]
        K = [values[mod1(k, length(values))] for k in 1:N]
        @test isequal(ESM._cg_periodic_table(K), values)
        different_sign = copy(K)
        different_sign[400] = 0.0
        @test ESM._cg_periodic_table(different_sign) === different_sign
        block = ones(256)
        block[end] = 2.0
        long_period = repeat(block, 8)
        @test ESM._cg_periodic_table(long_period) == block
        below_threshold = long_period[1:(end - 1)]
        @test ESM._cg_periodic_table(below_threshold) === below_threshold
        almost_periodic = ones(2048)
        almost_periodic[end - 1] = 2.0
        @test ESM._cg_periodic_table(almost_periodic) === almost_periodic
        ics = Dict("u[$k]" => sin(0.5k) for k in 1:N)
        _cgk_differential(
            _cgk_const_coef_model(N), ics; const_arrays = Dict("K" => K), jacobian = false
        )
    end

    @testset "lazy guards over singular ops" begin
        # Half the cells sit OUT of log/sqrt domain — the lazy reference never
        # evaluates the singular op there, and neither may the emitted ternary.
        N = 16
        ics = Dict("u[$k]" => (isodd(k) ? -1.0 : 0.5) + 0.01k for k in 1:N)
        _cgk_differential(_cgk_guarded_model(N), ics)
    end

    @testset "scalar parameter (_NK_PARAM) + AD" begin
        N = 12
        ics = Dict("u[$k]" => 0.3k for k in 1:N)
        _cgk_differential(_cgk_param_model(N), ics)
    end

    @testset "constant-bound contraction: matvec Σ A[i,k]·x[k]" begin
        A = [1.0 2.0 3.0; 4.0 5.0 6.0]
        body = _op("*", _idx("A", _v("i"), _v("k")), _idx("x", _v("k")))
        m = _cgk_reduce_model(["y", "x"], body, 2, 1, 3; source_size = 3)
        ics = Dict(
            "y[1]" => 0.0, "y[2]" => 0.0,
            "x[1]" => 1.0, "x[2]" => 2.0, "x[3]" => 3.0
        )
        _cgk_differential(m, ics; const_arrays = Dict("A" => A), min_kernels = 2)
    end

    @testset "min/max/filtered reductions" begin
        for (red, filt) in (
                ("min", nothing), ("max", nothing),
                ("+", _op("<=", _v("k"), _i(2))),
            )
            body = _op("*", _idx("u", _v("i")), _v("k"))
            m = _cgk_reduce_model(["w", "u"], body, 6, 1, 4; reduce = red, filt = filt)
            ics = Dict{String, Float64}()
            for k in 1:6
                ics["w[$k]"] = 0.0
                ics["u[$k]"] = 0.5k - 1.6
            end
            _cgk_differential(m, ics; min_kernels = 2)
        end
    end

    @testset "template calls: 7³ transport fixture" begin
        FIX = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "bench",
            "transport_3axis_7cubed_fullrank.esm"
        )
        @test isfile(FIX)
        if isfile(FIX)
            flat = ESM.flatten(ESM.load_path(FIX))
            function build(codegen)
                f!, u0, p, _, _, rep = ESM.Internal.build(
                    flat;
                    compiler = codegen ? :native : :interpreter
                )
                return (f!, u0, p, rep.counts)
            end
            fc, u0, p, tally = build(true)
            fr, v0, q, rtally = build(false)
            @test _cgk_fired(tally) >= 1
            @test _cgk_fired(rtally) == 0
            for k in 1:4, t in (0.0, 0.7, 3.25)
                u = k == 1 ? copy(u0) : _cgk_probe(length(u0), k)
                duc = _cgk_du(fc, u, p, t)
                dur = _cgk_du(fr, u, q, t)
                @test _cgk_bitsame(duc, dur)
                # u0 is a uniform field, whose advection derivative is exactly
                # zero — only the non-trivial probes must be non-zero.
                k > 1 && @test sum(abs, duc) > 0
            end
            # Dual axis through the template calls (a single directional
            # derivative keeps the 343-state Jacobian affordable).
            seed = _cgk_probe(length(u0), 7)
            @test _cgk_bitsame(_cgk_jvp(fc, u0, p, 0.4, seed), _cgk_jvp(fr, v0, q, 0.4, seed))
        end
    end

    @testset "per-kernel decline: mixed emit/fallback section" begin
        # Hand-built kernels driven straight through `_make_kernel_section`:
        # kernel 1 (1-D affine box) is emittable; kernel 2 reads a scratch slot
        # that is no CSE tier of its own (`:foreign_scratch` decline) and must
        # silently keep the scalar runner.
        N = 24
        mk1d(lo, hi, dW, dE) = begin
            acc = ESM._AccDesc[
                ESM._AccStateAffine(dW), ESM._AccStateAffine(0),
                ESM._AccStateAffine(dE),
            ]
            sp = ESM._aop(
                :+, ESM._aop(
                    :-, ESM._acc(1),
                    ESM._aop(:*, ESM._alit(2.0), ESM._acc(2))
                ),
                ESM._acc(3)
            )
            ESM._AccKernel(
                ESM._CellSet([1], UnitRange{Int}[lo:hi], 0), sp, acc
            )
        end
        K1 = mk1d(2, N - 1, -1, 1)
        # Rank-4 box over a 2×2×2×3 slab (strides 1/2/4/8 with base -14, so
        # oln = -14 + i + 2j + 4k + 8l covers 1:24 exactly once), reading a
        # foreign scratch slot the interpreter reads and the emitter cannot.
        foreign = ESM._AccScratch(1)
        foreign.f64[1] = 0.5
        acc4 = ESM._AccDesc[ESM._AccStateAffine(0)]
        sp4 = ESM._aop(
            :*, ESM._mknode(kind = ESM._NK_CACHED, idx = 1, payload = foreign),
            ESM._acc(1)
        )
        K2 = ESM._AccKernel(
            ESM._CellSet([1, 2, 4, 8], UnitRange{Int}[1:2, 1:2, 1:2, 1:3], -14),
            sp4, acc4
        )
        kernels = ESM._AccKernel[K1, K2]
        section, tally = ESM.Internal.counting(() -> ESM._make_kernel_section(kernels))
        @test get(tally, :codegen_kernel, 0) == 1
        @test get(tally, :codegen_decline_foreign_scratch, 0) == 1
        @test length(section.kernels) == 1          # K2 kept its scalar runner
        u = _cgk_probe(N, 3)
        du = zeros(N)
        section(du, u, nothing, 0.0, Float64)
        ref = zeros(N)
        ESM._run_acc_kernel!(ref, u, nothing, 0.0, K1)
        ESM._run_acc_kernel!(ref, u, nothing, 0.0, K2)
        @test _cgk_bitsame(du, ref)
    end

    @testset "boxes above rank 3 are emitted" begin
        # A rank-4 box (the slab above) and a rank-5 box, each reading its own
        # state slot, a const on its own grid (the box-addressed read, strides
        # past the third dim), and every loop index: emitted, and bit-identical
        # to the scalar runner (codegen_threaded_test.jl chunks a rank-4 box).
        for (strides, ranges, base) in (
                ([1, 2, 4, 8], UnitRange{Int}[1:2, 1:2, 1:2, 1:3], -14),
                ([1, 2, 6, 12, 24], UnitRange{Int}[1:2, 1:3, 1:2, 1:2, 1:2], -44),
            )
            nd = length(strides)
            ncell = prod(length, ranges)
            cst = [0.25 * k + 0.01 * k^2 for k in 1:ncell]
            acc = ESM._AccDesc[
                ESM._AccStateAffine(0),
                ESM._AccConstBox(
                    cst, [
                        prod(length(ranges[e]) for e in 1:(d - 1); init = 1)
                            for d in 1:nd
                    ], 1
                ),
                (ESM._AccLoopIdx(d) for d in 1:nd)...,
            ]
            terms = ESM._Node[ESM._aop(:*, ESM._acc(1), ESM._acc(2))]
            for d in 1:nd
                push!(terms, ESM._aop(:*, ESM._alit(0.1 * d), ESM._acc(2 + d)))
            end
            sp = ESM._aop(:+, terms...)
            K = ESM._AccKernel(
                ESM._CellSet(strides, ranges, base), sp, acc
            )
            section, tally = ESM.Internal.counting(
                () -> ESM._make_kernel_section(ESM._AccKernel[K])
            )
            @test get(tally, :codegen_kernel, 0) == 1
            u = _cgk_probe(ncell, 3)
            du = zeros(ncell)
            section(du, u, nothing, 0.0, Float64)
            ref = zeros(ncell)
            ESM._run_acc_kernel!(ref, u, nothing, 0.0, K)
            @test _cgk_bitsame(du, ref)
            @test all(!iszero, ref)
        end
    end
end
